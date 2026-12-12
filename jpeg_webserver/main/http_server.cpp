#include "http_server.h"

#include "esp_http_server.h"
#include "esp_log.h"
#include "lwip/sockets.h"

#include <errno.h>
#include <cstdio>
#include <cstring>

#include "frame_store.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#include <cstdlib>

static const char* TAG = "http_server";

static const char kIndexHtml[] =
    "<!doctype html>\n"
    "<html lang=\"en\">\n"
    "<head>\n"
    "<meta charset=\"utf-8\">\n"
    "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n"
    "<title>OAK-D-IoT-40 JPEG</title>\n"
    "<style>\n"
    "body{font-family:system-ui,sans-serif;margin:2rem;background:#111;color:#eee}\n"
    "img{max-width:100%;height:auto;border:1px solid #555}\n"
    "button{font-size:1rem;margin:.25rem;padding:.4rem .8rem}\n"
    "</style>\n"
    "</head>\n"
    "<body>\n"
    "<h1>OAK-D-IoT-40</h1>\n"
    "<p><img id=\"view\" src=\"/shot.jpg\" alt=\"latest snapshot\" width=\"640\" height=\"360\"></p>\n"
    "<p>\n"
    "<button onclick=\"document.getElementById('view').src='/shot.jpg?t='+Date.now()\">Single shot</button>\n"
    "<button onclick=\"document.getElementById('view').src='/live.mjpg'\">Live</button>\n"
    "<button onclick=\"document.getElementById('view').src=''\">Stop</button>\n"
    "</p>\n"
    "</body>\n"
    "</html>\n";

static esp_err_t index_get(httpd_req_t* req) {
    httpd_resp_set_type(req, "text/html");
    return httpd_resp_send(req, kIndexHtml, HTTPD_RESP_USE_STRLEN);
}

static esp_err_t shot_get(httpd_req_t* req) {
    FrameView view;
    if (!frame_store_wait(&view, 0, pdMS_TO_TICKS(2000))) {
        httpd_resp_set_status(req, "503 Service Unavailable");
        httpd_resp_set_type(req, "text/plain");
        return httpd_resp_send(req, "no frame yet\n", HTTPD_RESP_USE_STRLEN);
    }
    httpd_resp_set_type(req, "image/jpeg");
    httpd_resp_set_hdr(req, "Cache-Control", "no-store");
    esp_err_t err = httpd_resp_send(req, reinterpret_cast<const char*>(view.data), view.size);
    frame_store_release(view);
    return err;
}

struct LiveStream {
    httpd_req_t* req;
    int fd;
};

// The httpd server is a single task: an endless handler would starve every
// other request. The live feed therefore owns an async request and its own
// task; the httpd task returns as soon as the stream is handed over.
static void live_stream_task(void* arg) {
    LiveStream* stream = static_cast<LiveStream*>(arg);
    httpd_req_t* req = stream->req;
    const int fd = stream->fd;
    free(stream);

    ESP_LOGI(TAG, "HTTP: live client connected");

    uint32_t last_id = 0;
    for (;;) {
        FrameView view;
        if (!frame_store_wait(&view, last_id, pdMS_TO_TICKS(1000))) {
            char dummy;
            int r = recv(fd, &dummy, 1, MSG_PEEK | MSG_DONTWAIT);
            if (r == 0) {
                break;
            }
            if (r < 0 && errno != EAGAIN && errno != EWOULDBLOCK) {
                break;
            }
            continue;
        }

        char header[128];
        int header_len = snprintf(header, sizeof(header),
                                  "--frame\r\nContent-Type: image/jpeg\r\n"
                                  "Content-Length: %lu\r\n\r\n",
                                  (unsigned long)view.size);
        esp_err_t err = httpd_resp_send_chunk(req, header, header_len);
        if (err == ESP_OK) {
            err = httpd_resp_send_chunk(req, reinterpret_cast<const char*>(view.data),
                                        view.size);
        }
        if (err == ESP_OK) {
            err = httpd_resp_send_chunk(req, "\r\n", 2);
        }
        last_id = view.id;
        frame_store_release(view);
        if (err != ESP_OK) {
            break;
        }
    }

    httpd_resp_send_chunk(req, nullptr, 0);
    ESP_LOGI(TAG, "HTTP: live client disconnected");
    httpd_req_async_handler_complete(req);
    vTaskDelete(nullptr);
}

static esp_err_t live_get(httpd_req_t* req) {
    httpd_req_t* async = nullptr;
    if (httpd_req_async_handler_begin(req, &async) != ESP_OK) {
        httpd_resp_send_err(req, HTTPD_500_INTERNAL_SERVER_ERROR, "no memory");
        return ESP_FAIL;
    }

    httpd_resp_set_type(async, "multipart/x-mixed-replace;boundary=frame");
    httpd_resp_set_hdr(async, "Cache-Control", "no-store");

    LiveStream* stream = static_cast<LiveStream*>(malloc(sizeof(LiveStream)));
    if (stream == nullptr) {
        httpd_req_async_handler_complete(async);
        return ESP_ERR_NO_MEM;
    }
    stream->req = async;
    stream->fd = httpd_req_to_sockfd(req);
    if (xTaskCreate(live_stream_task, "live_mjpg", 4096, stream, 5, nullptr) != pdPASS) {
        free(stream);
        httpd_req_async_handler_complete(async);
        return ESP_FAIL;
    }
    return ESP_OK;
}

void http_server_start() {
    httpd_config_t config = HTTPD_DEFAULT_CONFIG();
    config.max_open_sockets = 7;
    config.lru_purge_enable = true;
    config.send_wait_timeout = 5;

    httpd_handle_t server = nullptr;
    ESP_ERROR_CHECK(httpd_start(&server, &config));

    httpd_uri_t index_uri = {"/", HTTP_GET, index_get, nullptr};
    httpd_uri_t shot_uri = {"/shot.jpg", HTTP_GET, shot_get, nullptr};
    httpd_uri_t live_uri = {"/live.mjpg", HTTP_GET, live_get, nullptr};
    ESP_ERROR_CHECK(httpd_register_uri_handler(server, &index_uri));
    ESP_ERROR_CHECK(httpd_register_uri_handler(server, &shot_uri));
    ESP_ERROR_CHECK(httpd_register_uri_handler(server, &live_uri));

    ESP_LOGI(TAG, "HTTP: server on port 80");
}
