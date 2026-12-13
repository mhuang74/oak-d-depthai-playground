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

enum SquatCalState : uint8_t {
    SQUAT_CAL_IDLE = 0,       // no active gold standard
    SQUAT_CAL_COUNTDOWN,      // five seconds before capture
    SQUAT_CAL_RECORDING,      // collecting five completed reps
    SQUAT_CAL_READY           // active gold standard available
};

enum GoldFault : uint8_t {
    GOLD_FAULT_DEPTH = 1,     // rep shallower than the active standard
    GOLD_FAULT_TORSO = 2,     // rep leans more than the active standard
    GOLD_FAULT_ASYM = 4       // rep more asymmetric than the active standard
};

constexpr int kGoldReps = 5;
constexpr uint32_t kGoldCountdownMs = 5000;
constexpr float kGoldToleranceDeg = 10.f;

struct GoldStandard {
    bool valid;
    uint8_t reps;    // always 5 for a completed standard
    float min_knee;  // median of the five calibration reps
    float torso;
    float asym;
};

struct GoldVerdict {
    bool valid;      // a rep has been evaluated since this standard became active
    bool good;
    uint8_t faults;  // GoldFault bits
    float min_knee, torso, asym;  // metrics of the evaluated rep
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
    SquatCalState cal_state;
    uint32_t cal_remaining_ms;  // > 0 only during COUNTDOWN
    uint8_t cal_reps;           // captured reps in the current/loaded standard, 0..5
    GoldStandard gold;
    GoldVerdict verdict;
};

class SquatEngine {
public:
    SquatOutput update(const PoseRecord& rec, uint32_t now_ms);

    void request_calibration(uint32_t now_ms);
    void toggle_calibration(uint32_t now_ms);
    void load_gold(const GoldStandard& gold);
    bool take_gold_change();  // true once, on the update that completes a calibration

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

    SquatCalState cal_state_ = SQUAT_CAL_IDLE;
    uint32_t cal_start_ms_ = 0;
    uint32_t cal_remaining_ms_ = 0;
    bool cal_armed_ = false;
    uint8_t cal_count_ = 0;
    float cal_min_knee_[kGoldReps] = {};
    float cal_torso_[kGoldReps] = {};
    float cal_asym_[kGoldReps] = {};
    GoldStandard gold_ = {};
    GoldVerdict verdict_ = {};
    bool gold_changed_ = false;

    void reset_tracking();
    void append_event(uint32_t t_ms, uint8_t faults, float knee, float torso, float asym);
    void fill_events(SquatOutput* out) const;
    void fill_calibration(SquatOutput* out) const;
    void stop_calibration();
    void advance_calibration(uint32_t now_ms);
    void finish_calibration();
    void evaluate_gold(float min_knee, float torso, float asym);
};
