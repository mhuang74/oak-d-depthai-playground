#pragma once
#include <cstdint>

#include "pose_record.h"

// Squat analysis on top of one Pose record. Pure C++ (no ESP-IDF headers) so
// the host tests can compile it directly.

enum SquatState : uint8_t {
    SQUAT_NO_POSE = 0,
    SQUAT_STANDING,
    SQUAT_DESCENDING,
    SQUAT_BOTTOM,
    SQUAT_ASCENDING
};

enum SquatFault : uint8_t {
    FAULT_SHALLOW = 1,
    FAULT_TORSO_LEAN = 2,
    FAULT_ASYMMETRY = 4
};

constexpr int kSquatEventRing = 10;

struct SquatConfig {
    float stand_knee = 160.f;
    float descend_knee = 150.f;
    float bottom_knee = 100.f;
    float torso_max = 30.f;
    float asymmetry_max = 15.f;
    float min_visibility = 0.5f;
    float min_ankle_visibility = 0.3f;
    float ema_alpha = 0.3f;
};

struct SquatEvent {
    uint32_t t_ms;
    uint8_t faults;
    float knee, torso, asym;
};

struct SquatOutput {
    bool valid;
    SquatState state;
    uint32_t reps;
    float knee, hip, torso, asym, conf;
    uint8_t faults;          // faults of the last completed rep
    float min_knee_rep;      // lowest knee angle of the last completed rep
    SquatEvent events[kSquatEventRing];  // chronological, events[0] oldest
    uint8_t event_count;     // number of valid entries in events
    uint8_t event_head;      // ring write index
};

class SquatEngine {
public:
    SquatOutput update(const PoseRecord& rec, uint32_t now_ms);

private:
    SquatConfig cfg_;
    bool ema_init_ = false;
    float ema_knee_ = 0.f, ema_hip_ = 0.f, ema_torso_ = 0.f;

    bool rep_active_ = false;
    bool bottom_reached_ = false;
    float min_knee_ = 0.f, max_torso_ = 0.f, max_asym_ = 0.f;

    uint32_t reps_ = 0;
    uint8_t last_faults_ = 0;
    float last_min_knee_ = 0.f;

    SquatEvent events_[kSquatEventRing] = {};
    uint8_t event_count_ = 0;
    uint8_t event_head_ = 0;

    void reset_tracking();
    void append_event(uint32_t t_ms, uint8_t faults, float knee, float torso, float asym);
    void fill_events(SquatOutput* out) const;
};
