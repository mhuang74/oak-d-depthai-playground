#include "frame_store.h"

#include "freertos/task.h"
#include "freertos/semphr.h"
#include "esp_heap_caps.h"
#include "esp_system.h"
#include "esp_log.h"

#include <cstring>

static const char* TAG = "frame_store";

static uint8_t* s_slots[2];
static uint32_t s_size[2];
static uint32_t s_id[2];
static int s_refs[2];

static int s_latest = -1;
static int s_writer = -1;

static bool s_in_frame = false;
static bool s_dropping = false;
static uint32_t s_received = 0;
static uint32_t s_total = 0;
static uint32_t s_write_offset = 0;
static uint32_t s_next_id = 1;
static uint32_t s_drop_count = 0;
static int s_last_logged_reason = -1;

static SemaphoreHandle_t s_mutex = nullptr;

enum DropReason {
    DROP_MAGIC = 0,
    DROP_OVERSIZE,
    DROP_BUSY,
    DROP_UNAVAILABLE,
};

static void note_drop(int reason, const char* name, uint32_t total) {
    s_drop_count++;
    const bool first = (s_drop_count == 1);
    const bool changed = (reason != s_last_logged_reason);
    const bool periodic = (s_drop_count % 100 == 0);
    if (first || changed || periodic) {
        s_last_logged_reason = reason;
        ESP_LOGW(TAG, "frame drop: %s (%lu bytes)", name, (unsigned long)total);
    }
}

void frame_store_init() {
    s_mutex = xSemaphoreCreateMutex();
    if (s_mutex == nullptr) {
        ESP_LOGE(TAG, "frame store: mutex creation failed");
    }
    for (int i = 0; i < 2; i++) {
        s_slots[i] = nullptr;
        s_size[i] = 0;
        s_id[i] = 0;
        s_refs[i] = 0;
    }
}

void frame_store_alloc() {
    uint8_t* a = static_cast<uint8_t*>(
        heap_caps_malloc(FRAME_SLOT_BYTES, MALLOC_CAP_8BIT | MALLOC_CAP_INTERNAL));
    uint8_t* b = a ? static_cast<uint8_t*>(
                         heap_caps_malloc(FRAME_SLOT_BYTES, MALLOC_CAP_8BIT | MALLOC_CAP_INTERNAL))
                   : nullptr;

    xSemaphoreTake(s_mutex, portMAX_DELAY);
    if (a == nullptr || b == nullptr) {
        heap_caps_free(a);
        heap_caps_free(b);
        s_slots[0] = nullptr;
        s_slots[1] = nullptr;
        ESP_LOGE(TAG, "frame store: allocation failed");
    } else {
        s_slots[0] = a;
        s_slots[1] = b;
        ESP_LOGI(TAG, "frame store: 2 x %lu bytes, free heap %lu",
                 (unsigned long)FRAME_SLOT_BYTES, (unsigned long)esp_get_free_heap_size());
    }
    xSemaphoreGive(s_mutex);
}

static int pick_slot() {
    for (int i = 0; i < 2; i++) {
        if (s_slots[i] != nullptr && i != s_latest && s_refs[i] == 0) {
            return i;
        }
    }
    return -1;
}

bool frame_store_feed(const uint8_t* data, uint32_t len, uint32_t total, bool* published) {
    *published = false;

    if (s_mutex == nullptr) {
        return false;
    }

    int writer;
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    if (!s_in_frame) {
        s_in_frame = true;
        s_received = 0;
        s_total = total;
        s_write_offset = 0;
        s_writer = -1;
        if (len < 2 || data[0] != 0xFF || data[1] != 0xD8) {
            s_dropping = true;
            note_drop(DROP_MAGIC, "bad-magic", total);
        } else if (total > FRAME_SLOT_BYTES) {
            s_dropping = true;
            note_drop(DROP_OVERSIZE, "oversize", total);
        } else {
            int slot = pick_slot();
            if (slot < 0) {
                s_dropping = true;
                note_drop(s_slots[0] == nullptr ? DROP_UNAVAILABLE : DROP_BUSY,
                          s_slots[0] == nullptr ? "unavailable" : "busy", total);
            } else {
                s_writer = slot;
                s_dropping = false;
            }
        }
    }
    writer = s_writer;
    xSemaphoreGive(s_mutex);

    s_received += len;
    if (!s_dropping && writer >= 0 && s_write_offset < s_total) {
        uint32_t room = s_total - s_write_offset;
        uint32_t n = len < room ? len : room;
        memcpy(s_slots[writer] + s_write_offset, data, n);
        s_write_offset += n;
    }

    if (s_received < s_total) {
        return false;
    }

    xSemaphoreTake(s_mutex, portMAX_DELAY);
    if (!s_dropping && writer >= 0) {
        s_size[writer] = s_total;
        s_id[writer] = s_next_id++;
        s_latest = writer;
        *published = true;
    }
    s_in_frame = false;
    s_dropping = false;
    s_writer = -1;
    s_received = 0;
    s_total = 0;
    s_write_offset = 0;
    xSemaphoreGive(s_mutex);
    return true;
}

bool frame_store_wait(FrameView* out, uint32_t after_id, TickType_t timeout) {
    if (s_mutex == nullptr) {
        return false;
    }
    TickType_t start = xTaskGetTickCount();
    for (;;) {
        xSemaphoreTake(s_mutex, portMAX_DELAY);
        if (s_latest >= 0 && s_id[s_latest] != after_id) {
            int slot = s_latest;
            s_refs[slot]++;
            out->data = s_slots[slot];
            out->size = s_size[slot];
            out->id = s_id[slot];
            out->slot = slot;
            xSemaphoreGive(s_mutex);
            return true;
        }
        xSemaphoreGive(s_mutex);

        if ((xTaskGetTickCount() - start) >= timeout) {
            return false;
        }
        vTaskDelay(pdMS_TO_TICKS(10));
    }
}

void frame_store_release(const FrameView& view) {
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    configASSERT(s_refs[view.slot] > 0);
    s_refs[view.slot]--;
    xSemaphoreGive(s_mutex);
}

void frame_store_abort() {
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    s_writer = -1;
    s_in_frame = false;
    s_dropping = false;
    s_received = 0;
    s_total = 0;
    s_write_offset = 0;
    xSemaphoreGive(s_mutex);
}
