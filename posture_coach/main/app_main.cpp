#include <stdio.h>
#include <stdlib.h>

#include "esp32_spi_impl.h"
#include "spi_api.hpp"

#include "esp_system.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "mdns.h"

#include "http_status.h"
#include "pose_record.h"
#include "squat_state.h"
#include "wifi_link.h"

static const char* POSESTREAM = "pose";

extern "C" {
    void app_main();
}

static void on_chunk(void* packet, uint32_t chunk_size, uint32_t message_size) {
    pose_record_accumulate(static_cast<const uint8_t*>(packet), chunk_size, message_size);
}

static void pose_task(void*) {
    dai::SpiApi spi_api;
    spi_api.set_send_spi_impl(&esp32_send_spi);
    spi_api.set_recv_spi_impl(&esp32_recv_spi);
    spi_api.set_chunk_packet_cb(&on_chunk);

    printf("Waiting for DepthAI pose records on SPI stream '%s'...\n", POSESTREAM);
    uint32_t messages = 0;
    for (;;) {
        if (!spi_api.chunk_message(POSESTREAM)) {
            pose_record_abort();
            vTaskDelay(pdMS_TO_TICKS(1));
            continue;
        }

        spi_api.spi_pop_message(POSESTREAM);
        PoseRecord rec;
        if (pose_record_commit(&rec)) {
            squat_state_update(rec, static_cast<uint32_t>(esp_timer_get_time() / 1000));
            messages++;
            if (messages == 1 || messages % 100 == 0) {
                printf("pose %lu: %u bytes magic=%08lX count=%u lm=%.2f\n",
                       (unsigned long)messages,
                       (unsigned)(sizeof(PoseHeader) + rec.header.count * sizeof(PoseLandmark)),
                       (unsigned long)rec.header.magic, rec.header.count, rec.header.lm_score);
            }
        } else {
            squat_state_note_error();
        }
    }
}

static void mdns_start() {
    if (mdns_init() != ESP_OK) {
        printf("MDNS: init failed\n");
        return;
    }
    (void)mdns_hostname_set("posture");
    (void)mdns_instance_name_set("OAK posture coach");
    (void)mdns_service_add(nullptr, "_http", "_tcp", 80, nullptr, 0);
    printf("MDNS: http://posture.local/\n");
}

void app_main() {
    printf("\nOAK-D-IoT posture coach\n");
    printf("SPI: MOSI=%d MISO=%d SCLK=%d CS=%d HANDSHAKE=%d @16MHz\n",
           GPIO_MOSI, GPIO_MISO, GPIO_SCLK, GPIO_CS, GPIO_HANDSHAKE);
    squat_state_init();
    init_esp32_spi();
    if (xTaskCreate(pose_task, "pose_rx", 4096, nullptr, 5, nullptr) != pdPASS) {
        printf("Failed to create pose receive task\n");
        abort();
    }

    wifi_link_start();
    if (!wifi_link_wait_ready(35000)) {
        printf("WIFI: no network after 35 s; starting server anyway\n");
    }

    http_status_start();
    mdns_start();
    printf("Free heap after web server: %lu bytes\n", (unsigned long)esp_get_free_heap_size());
}
