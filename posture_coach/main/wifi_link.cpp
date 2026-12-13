#include "wifi_link.h"

#include "nvs_flash.h"
#include "esp_wifi.h"
#include "esp_wifi_default.h"
#include "esp_netif.h"
#include "esp_event.h"
#include "esp_system.h"
#include "esp_log.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#include <atomic>
#include <cstring>

static const char* TAG = "wifi_link";

static std::atomic<bool> s_sta_has_ip{false};
static std::atomic<bool> s_ap_started{false};
static esp_netif_t* s_ap_netif = nullptr;
static esp_netif_t* s_sta_netif = nullptr;
static wifi_config_t s_ap_cfg;
static uint32_t s_outage_s = 0;

static void log_ap_ip() {
    esp_netif_ip_info_t info;
    if (s_ap_netif != nullptr && esp_netif_get_ip_info(s_ap_netif, &info) == ESP_OK) {
        char ip[16];
        esp_ip4addr_ntoa(&info.ip, ip, sizeof(ip));
        ESP_LOGI(TAG, "WIFI: SoftAP '%s' at %s", CONFIG_POSTURE_AP_SSID, ip);
    }
}

static void wifi_event_handler(void* arg, esp_event_base_t base, int32_t id, void* data) {
    (void)arg;
    if (base == WIFI_EVENT) {
        if (id == WIFI_EVENT_STA_DISCONNECTED) {
            s_sta_has_ip = false;
            auto* event = static_cast<wifi_event_sta_disconnected_t*>(data);
            ESP_LOGW(TAG, "WIFI: station disconnected, reason=%d", event->reason);
        } else if (id == WIFI_EVENT_AP_START) {
            s_ap_started = true;
            log_ap_ip();
            ESP_LOGI(TAG, "WIFI: free heap after SoftAP: %lu",
                     (unsigned long)esp_get_free_heap_size());
        }
    } else if (base == IP_EVENT && id == IP_EVENT_STA_GOT_IP) {
        auto* event = static_cast<ip_event_got_ip_t*>(data);
        char ip[16];
        esp_ip4addr_ntoa(&event->ip_info.ip, ip, sizeof(ip));
        s_sta_has_ip = true;
        ESP_LOGI(TAG, "WIFI: got IP %s", ip);
        ESP_LOGI(TAG, "WIFI: free heap after IP: %lu",
                 (unsigned long)esp_get_free_heap_size());
    }
}

static void wifi_monitor_task(void* arg) {
    (void)arg;
    for (;;) {
        if (s_sta_has_ip) {
            s_outage_s = 0;
        } else {
            s_outage_s++;
            if (s_outage_s % 5 == 1) {
                (void)esp_wifi_connect();
            }
            if (s_outage_s >= 30 && !s_ap_started) {
                ESP_LOGW(TAG, "WIFI: no station IP for 30 s, starting SoftAP '%s'",
                         CONFIG_POSTURE_AP_SSID);
                ESP_ERROR_CHECK(esp_wifi_stop());
                ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_APSTA));
                ESP_ERROR_CHECK(esp_wifi_set_config(WIFI_IF_AP, &s_ap_cfg));
                ESP_ERROR_CHECK(esp_wifi_start());
                s_ap_started = true;
            }
        }
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
}

static void build_ap_config() {
    memset(&s_ap_cfg, 0, sizeof(s_ap_cfg));
    strlcpy(reinterpret_cast<char*>(s_ap_cfg.ap.ssid), CONFIG_POSTURE_AP_SSID,
            sizeof(s_ap_cfg.ap.ssid));
    s_ap_cfg.ap.ssid_len = strlen(reinterpret_cast<char*>(s_ap_cfg.ap.ssid));
    strlcpy(reinterpret_cast<char*>(s_ap_cfg.ap.password), CONFIG_POSTURE_AP_PASSWORD,
            sizeof(s_ap_cfg.ap.password));

    size_t password_len = strlen(CONFIG_POSTURE_AP_PASSWORD);
    if (password_len >= 8) {
        s_ap_cfg.ap.authmode = WIFI_AUTH_WPA2_PSK;
    } else {
        s_ap_cfg.ap.authmode = WIFI_AUTH_OPEN;
        if (password_len > 0) {
            ESP_LOGW(TAG, "WIFI: SoftAP password shorter than 8 characters; starting an open network");
        }
    }
    s_ap_cfg.ap.channel = 1;
    s_ap_cfg.ap.max_connection = 4;
}

void wifi_link_start() {
    const bool has_station = strlen(CONFIG_POSTURE_WIFI_SSID) > 0;

    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        ESP_ERROR_CHECK(nvs_flash_init());
    } else {
        ESP_ERROR_CHECK(err);
    }

    ESP_ERROR_CHECK(esp_netif_init());
    ESP_ERROR_CHECK(esp_event_loop_create_default());

    s_ap_netif = esp_netif_create_default_wifi_ap();
    if (has_station) {
        s_sta_netif = esp_netif_create_default_wifi_sta();
    }

    wifi_init_config_t init_cfg = WIFI_INIT_CONFIG_DEFAULT();
    ESP_ERROR_CHECK(esp_wifi_init(&init_cfg));
    ESP_ERROR_CHECK(esp_event_handler_instance_register(WIFI_EVENT, ESP_EVENT_ANY_ID,
                                                        &wifi_event_handler, nullptr, nullptr));
    ESP_ERROR_CHECK(esp_event_handler_instance_register(IP_EVENT, IP_EVENT_STA_GOT_IP,
                                                        &wifi_event_handler, nullptr, nullptr));

    build_ap_config();

    if (!has_station) {
        ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_AP));
        ESP_ERROR_CHECK(esp_wifi_set_config(WIFI_IF_AP, &s_ap_cfg));
        ESP_ERROR_CHECK(esp_wifi_start());
        (void)esp_wifi_set_ps(WIFI_PS_NONE);
        s_ap_started = true;
        ESP_LOGI(TAG, "WIFI: SoftAP '%s'", CONFIG_POSTURE_AP_SSID);
        log_ap_ip();
        ESP_LOGI(TAG, "WIFI: free heap after WiFi: %lu",
                 (unsigned long)esp_get_free_heap_size());
        return;
    }

    wifi_config_t sta_cfg;
    memset(&sta_cfg, 0, sizeof(sta_cfg));
    strlcpy(reinterpret_cast<char*>(sta_cfg.sta.ssid), CONFIG_POSTURE_WIFI_SSID,
            sizeof(sta_cfg.sta.ssid));
    strlcpy(reinterpret_cast<char*>(sta_cfg.sta.password), CONFIG_POSTURE_WIFI_PASSWORD,
            sizeof(sta_cfg.sta.password));
    sta_cfg.sta.threshold.authmode = WIFI_AUTH_OPEN;
    sta_cfg.sta.pmf_cfg.capable = true;
    sta_cfg.sta.pmf_cfg.required = false;

    ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_STA));
    ESP_ERROR_CHECK(esp_wifi_set_config(WIFI_IF_STA, &sta_cfg));
    ESP_ERROR_CHECK(esp_wifi_start());
    (void)esp_wifi_set_ps(WIFI_PS_NONE);
    ESP_LOGI(TAG, "WIFI: station joining '%s'", CONFIG_POSTURE_WIFI_SSID);
    ESP_LOGI(TAG, "WIFI: free heap after WiFi: %lu", (unsigned long)esp_get_free_heap_size());

    if (xTaskCreate(wifi_monitor_task, "wifi_mon", 4096, nullptr, 5, nullptr) != pdPASS) {
        ESP_LOGE(TAG, "WIFI: failed to create monitor task");
    }
}

bool wifi_link_wait_ready(uint32_t timeout_ms) {
    for (uint32_t waited = 0; waited < timeout_ms; waited += 100) {
        if (s_sta_has_ip || s_ap_started) {
            return true;
        }
        vTaskDelay(pdMS_TO_TICKS(100));
    }
    return s_sta_has_ip || s_ap_started;
}
