#include "squat_state.h"

#include <cstring>

#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"

namespace {

SemaphoreHandle_t s_mutex = nullptr;
SquatSnapshot s_snapshot;
SquatEngine s_engine;

}  // namespace

void squat_state_init() {
    memset(&s_snapshot, 0, sizeof(s_snapshot));
    s_snapshot.out.state = SQUAT_NO_POSE;
    s_mutex = xSemaphoreCreateMutex();
}

void squat_state_update(const PoseRecord& rec, uint32_t now_ms) {
    const SquatOutput out = s_engine.update(rec, now_ms);

    if (s_mutex == nullptr || xSemaphoreTake(s_mutex, pdMS_TO_TICKS(20)) != pdPASS) {
        return;
    }
    s_snapshot.out = out;
    if (rec.header.count == 33) {
        for (int i = 0; i < 33; i++) {
            s_snapshot.lms[i][0] = rec.lms[i].x;
            s_snapshot.lms[i][1] = rec.lms[i].y;
            s_snapshot.lms[i][2] = rec.lms[i].visibility;
        }
    } else {
        // Detection-only message: drop the skeleton instead of drawing stale
        // landmarks.
        for (int i = 0; i < 33; i++) {
            s_snapshot.lms[i][0] = 0.f;
            s_snapshot.lms[i][1] = 0.f;
            s_snapshot.lms[i][2] = 0.f;
        }
    }
    s_snapshot.seq = rec.header.seq;
    s_snapshot.msgs++;
    s_snapshot.last_msg_ms = now_ms;
    xSemaphoreGive(s_mutex);
}

void squat_state_note_error() {
    if (s_mutex == nullptr || xSemaphoreTake(s_mutex, pdMS_TO_TICKS(20)) != pdPASS) {
        return;
    }
    s_snapshot.errors++;
    xSemaphoreGive(s_mutex);
}

bool squat_state_snapshot(SquatSnapshot* out) {
    if (out == nullptr || s_mutex == nullptr) {
        return false;
    }
    if (xSemaphoreTake(s_mutex, pdMS_TO_TICKS(20)) != pdPASS) {
        return false;
    }
    *out = s_snapshot;
    xSemaphoreGive(s_mutex);
    return true;
}
