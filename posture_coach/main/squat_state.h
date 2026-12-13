#pragma once
#include <cstdint>

#include "pose_record.h"
#include "squat_engine.h"

struct SquatSnapshot {
    SquatOutput out;
    float lms[33][3];  // image x, y, visibility
    uint32_t seq, msgs, errors, last_msg_ms;
};

void squat_state_init();

// Runs the engine and publishes the result. Called only from the SPI task.
void squat_state_update(const PoseRecord& rec, uint32_t now_ms);
void squat_state_note_error();

// Copies the published snapshot. Returns false when the mutex is held for
// longer than 20 ms.
bool squat_state_snapshot(SquatSnapshot* out);
