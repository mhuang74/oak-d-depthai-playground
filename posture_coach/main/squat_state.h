#pragma once
#include <cstdint>

#include "pose_record.h"
#include "squat_engine.h"

constexpr int kGoldNameLen = 24;
constexpr int kGoldMaxProfiles = 8;

struct GoldCatalog {
    uint8_t count;
    char active[kGoldNameLen];                   // empty when the active standard is unsaved
    char names[kGoldMaxProfiles][kGoldNameLen];  // saved profiles, save order
};

enum GoldOpResult : uint8_t {
    GOLD_OP_OK = 0,
    GOLD_OP_NO_STANDARD,
    GOLD_OP_INVALID_NAME,
    GOLD_OP_NOT_FOUND,
    GOLD_OP_FULL,
    GOLD_OP_BUSY,
    GOLD_OP_IO_ERROR
};

struct SquatSnapshot {
    SquatOutput out;
    float lms[33][3];  // image x, y, visibility
    uint32_t seq, msgs, errors, last_msg_ms;
    GoldCatalog gold_catalog;
};

void squat_state_init();

// Runs the engine and publishes the result. Called only from the SPI task.
void squat_state_update(const PoseRecord& rec, uint32_t now_ms);
void squat_state_note_error();

// Copies the published snapshot. Returns false when the mutex is held for
// longer than 20 ms.
bool squat_state_snapshot(SquatSnapshot* out);

// Starts a calibration, or stops and discards one in progress.
bool squat_state_toggle_calibration();
GoldOpResult squat_state_save_gold(const char* name);
GoldOpResult squat_state_load_gold(const char* name);
