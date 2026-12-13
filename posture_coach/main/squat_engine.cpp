#include "squat_engine.h"

#include <algorithm>
#include <cmath>

namespace {

constexpr float kPi = 3.14159265358979323846f;
constexpr float kRadToDeg = 180.f / kPi;

constexpr float kWorldUpX = 0.f;
constexpr float kWorldUpY = -1.f;  // BlazePose world y points down
constexpr float kWorldUpZ = 0.f;

// Landmark ids (BlazePose / MediaPipe 33-point model).
constexpr int kLeftShoulder = 11;
constexpr int kRightShoulder = 12;
constexpr int kLeftHip = 23;
constexpr int kRightHip = 24;
constexpr int kLeftKnee = 25;
constexpr int kRightKnee = 26;
constexpr int kLeftAnkle = 27;
constexpr int kRightAnkle = 28;

struct Vec3 {
    float x, y, z;
};

Vec3 world(const PoseRecord& rec, int id) {
    const PoseLandmark& lm = rec.lms[id];
    return {lm.wx, lm.wy, lm.wz};
}

// World landmarks with the monocular depth term dropped. BlazePose estimates
// wz poorly: a straight standing leg reads ~145° with depth in play, against
// ~175° from the x/y plane. The knee is therefore measured in that isotropic
// plane, which tracks the image-plane angle without an aspect-ratio constant.
Vec3 world_xy(const PoseRecord& rec, int id) {
    const PoseLandmark& lm = rec.lms[id];
    return {lm.wx, lm.wy, 0.f};
}

Vec3 sub(const Vec3& a, const Vec3& b) {
    return {a.x - b.x, a.y - b.y, a.z - b.z};
}

float dot(const Vec3& a, const Vec3& b) {
    return a.x * b.x + a.y * b.y + a.z * b.z;
}

float length(const Vec3& v) {
    return std::sqrt(dot(v, v));
}

float clamp_cos(float c) {
    if (c > 1.f) return 1.f;
    if (c < -1.f) return -1.f;
    return c;
}

float angle_deg(const Vec3& a, const Vec3& b, const Vec3& c) {
    const Vec3 u = sub(a, b);
    const Vec3 v = sub(c, b);
    const float lu = length(u);
    const float lv = length(v);
    if (lu < 1e-6f || lv < 1e-6f) {
        return 0.f;
    }
    return std::acos(clamp_cos(dot(u, v) / (lu * lv))) * kRadToDeg;
}

float angle_to_up_deg(const Vec3& v) {
    const float lv = length(v);
    if (lv < 1e-6f) {
        return 0.f;
    }
    const float c = dot(v, {kWorldUpX, kWorldUpY, kWorldUpZ}) / lv;
    return std::acos(clamp_cos(c)) * kRadToDeg;
}

float visibility(const PoseRecord& rec, int id) {
    return rec.lms[id].visibility;
}

float min_visibility4(const PoseRecord& rec, int a, int b, int c, int d) {
    float m = visibility(rec, a);
    const int ids[3] = {b, c, d};
    for (int i = 0; i < 3; i++) {
        if (visibility(rec, ids[i]) < m) {
            m = visibility(rec, ids[i]);
        }
    }
    return m;
}

bool side_usable(const PoseRecord& rec, int shoulder, int hip, int knee, int ankle,
                 float min_vis, float min_ankle_vis) {
    return visibility(rec, shoulder) >= min_vis && visibility(rec, hip) >= min_vis &&
           visibility(rec, knee) >= min_vis && visibility(rec, ankle) >= min_ankle_vis;
}

float median5(const float* v) {
    float s[kGoldReps];
    for (int i = 0; i < kGoldReps; i++) {
        s[i] = v[i];
    }
    std::sort(s, s + kGoldReps);
    return s[kGoldReps / 2];
}

}  // namespace

SquatOutput SquatEngine::update(const PoseRecord& rec, uint32_t now_ms) {
    advance_calibration(now_ms);

    SquatOutput out = {};
    out.state = SQUAT_NO_POSE;
    out.reps = reps_;
    out.faults = last_faults_;
    out.min_knee_rep = last_min_knee_;
    fill_calibration(&out);

    if (rec.header.count != 33) {
        reset_tracking();
        fill_events(&out);
        return out;
    }

    const bool left_ok = side_usable(rec, kLeftShoulder, kLeftHip, kLeftKnee, kLeftAnkle,
                                     cfg_.min_visibility, cfg_.min_ankle_visibility);
    const bool right_ok = side_usable(rec, kRightShoulder, kRightHip, kRightKnee, kRightAnkle,
                                      cfg_.min_visibility, cfg_.min_ankle_visibility);
    if (!left_ok && !right_ok) {
        reset_tracking();
        fill_events(&out);
        return out;
    }

    const Vec3 left_hip = world(rec, kLeftHip);
    const Vec3 right_hip = world(rec, kRightHip);

    float knee_raw = 0.f;
    float hip_raw = 0.f;
    float torso_raw = 0.f;
    float asym = 0.f;
    float conf = 0.f;

    const float left_knee_angle = angle_deg(world_xy(rec, kLeftHip), world_xy(rec, kLeftKnee),
                                            world_xy(rec, kLeftAnkle));
    const float right_knee_angle = angle_deg(world_xy(rec, kRightHip), world_xy(rec, kRightKnee),
                                             world_xy(rec, kRightAnkle));

    if (left_ok && right_ok) {
        knee_raw = 0.5f * (left_knee_angle + right_knee_angle);
        hip_raw = 0.5f *
                  (angle_deg(world(rec, kLeftShoulder), left_hip, world(rec, kLeftKnee)) +
                   angle_deg(world(rec, kRightShoulder), right_hip, world(rec, kRightKnee)));
        asym = std::fabs(left_knee_angle - right_knee_angle);

        const Vec3 shoulder_mid = {
            0.5f * (world(rec, kLeftShoulder).x + world(rec, kRightShoulder).x),
            0.5f * (world(rec, kLeftShoulder).y + world(rec, kRightShoulder).y),
            0.5f * (world(rec, kLeftShoulder).z + world(rec, kRightShoulder).z)};
        const Vec3 hip_mid = {0.5f * (left_hip.x + right_hip.x), 0.5f * (left_hip.y + right_hip.y),
                              0.5f * (left_hip.z + right_hip.z)};
        torso_raw = angle_to_up_deg(sub(shoulder_mid, hip_mid));

        conf = min_visibility4(rec, kLeftShoulder, kLeftHip, kLeftKnee, kLeftAnkle);
        const float right_conf =
            min_visibility4(rec, kRightShoulder, kRightHip, kRightKnee, kRightAnkle);
        if (right_conf < conf) {
            conf = right_conf;
        }
    } else {
        const bool use_left = left_ok;
        const int shoulder = use_left ? kLeftShoulder : kRightShoulder;
        const int hip = use_left ? kLeftHip : kRightHip;
        const int knee = use_left ? kLeftKnee : kRightKnee;
        knee_raw = use_left ? left_knee_angle : right_knee_angle;
        hip_raw = angle_deg(world(rec, shoulder), world(rec, hip), world(rec, knee));
        torso_raw = angle_to_up_deg(sub(world(rec, shoulder), world(rec, hip)));

        conf = min_visibility4(rec, shoulder, hip, knee, use_left ? kLeftAnkle : kRightAnkle);
    }

    if (!ema_init_) {
        ema_knee_ = knee_raw;
        ema_hip_ = hip_raw;
        ema_torso_ = torso_raw;
        ema_init_ = true;
    } else {
        ema_knee_ += cfg_.ema_alpha * (knee_raw - ema_knee_);
        ema_hip_ += cfg_.ema_alpha * (hip_raw - ema_hip_);
        ema_torso_ += cfg_.ema_alpha * (torso_raw - ema_torso_);
    }

    const float knee = ema_knee_;

    out.valid = true;
    out.state = SQUAT_STANDING;
    out.knee = ema_knee_;
    out.hip = ema_hip_;
    out.torso = ema_torso_;
    out.asym = asym;
    out.conf = conf;

    if (cal_state_ == SQUAT_CAL_RECORDING && !rep_active_ && knee >= cfg_.stand_knee) {
        cal_armed_ = true;
    }

    if (rep_active_) {
        if (knee < min_knee_) {
            min_knee_ = knee;
        }
        if (ema_torso_ > max_torso_) {
            max_torso_ = ema_torso_;
        }
        if (asym > max_asym_) {
            max_asym_ = asym;
        }
        if (knee <= cfg_.bottom_knee) {
            bottom_reached_ = true;
        }
        if (knee >= cfg_.stand_knee) {
            uint8_t faults = 0;
            if (min_knee_ > cfg_.bottom_knee) {
                faults |= FAULT_SHALLOW;
            }
            if (max_torso_ > cfg_.torso_max) {
                faults |= FAULT_TORSO_LEAN;
            }
            if (max_asym_ > cfg_.asymmetry_max) {
                faults |= FAULT_ASYMMETRY;
            }
            reps_++;
            last_faults_ = faults;
            last_min_knee_ = min_knee_;
            append_event(now_ms, faults, min_knee_, max_torso_, max_asym_);
            if (cal_state_ == SQUAT_CAL_RECORDING && cal_armed_) {
                cal_min_knee_[cal_count_] = min_knee_;
                cal_torso_[cal_count_] = max_torso_;
                cal_asym_[cal_count_] = max_asym_;
                cal_count_++;
                if (cal_count_ >= kGoldReps) {
                    finish_calibration();
                }
            } else if (cal_state_ == SQUAT_CAL_READY) {
                evaluate_gold(min_knee_, max_torso_, max_asym_);
            }
            rep_active_ = false;
        }
    } else if (knee < cfg_.descend_knee) {
        rep_active_ = true;
        bottom_reached_ = false;
        min_knee_ = knee;
        max_torso_ = ema_torso_;
        max_asym_ = asym;
        if (knee <= cfg_.bottom_knee) {
            bottom_reached_ = true;
        }
    }

    if (knee >= cfg_.stand_knee) {
        out.state = SQUAT_STANDING;
    } else if (knee <= cfg_.bottom_knee) {
        out.state = SQUAT_BOTTOM;
    } else if (bottom_reached_) {
        out.state = SQUAT_ASCENDING;
    } else {
        out.state = SQUAT_DESCENDING;
    }

    out.reps = reps_;
    out.faults = last_faults_;
    out.min_knee_rep = last_min_knee_;
    fill_calibration(&out);
    fill_events(&out);
    return out;
}

void SquatEngine::reset_tracking() {
    ema_init_ = false;
    rep_active_ = false;
    bottom_reached_ = false;
    min_knee_ = 0.f;
    max_torso_ = 0.f;
    max_asym_ = 0.f;
    if (cal_state_ == SQUAT_CAL_RECORDING) {
        cal_armed_ = false;
    }
}

void SquatEngine::append_event(uint32_t t_ms, uint8_t faults, float knee, float torso,
                               float asym) {
    events_[event_head_] = {t_ms, faults, knee, torso, asym};
    event_head_ = static_cast<uint8_t>((event_head_ + 1) % kSquatEventRing);
    if (event_count_ < kSquatEventRing) {
        event_count_++;
    }
}

void SquatEngine::fill_events(SquatOutput* out) const {
    out->event_count = event_count_;
    out->event_head = event_head_;
    const uint8_t start =
        static_cast<uint8_t>((event_head_ + kSquatEventRing - event_count_) % kSquatEventRing);
    for (uint8_t i = 0; i < event_count_; i++) {
        out->events[i] = events_[(start + i) % kSquatEventRing];
    }
}

void SquatEngine::fill_calibration(SquatOutput* out) const {
    out->cal_state = cal_state_;
    out->cal_remaining_ms = cal_remaining_ms_;
    out->cal_reps = cal_count_;
    out->gold = gold_;
    out->verdict = verdict_;
}

void SquatEngine::request_calibration(uint32_t now_ms) {
    cal_state_ = SQUAT_CAL_COUNTDOWN;
    cal_start_ms_ = now_ms;
    cal_remaining_ms_ = kGoldCountdownMs;
    cal_armed_ = false;
    cal_count_ = 0;
    verdict_ = {};
}

void SquatEngine::stop_calibration() {
    cal_armed_ = false;
    cal_remaining_ms_ = 0;
    cal_count_ = gold_.valid ? gold_.reps : 0;
    cal_state_ = gold_.valid ? SQUAT_CAL_READY : SQUAT_CAL_IDLE;
    verdict_ = {};
}

void SquatEngine::toggle_calibration(uint32_t now_ms) {
    if (cal_state_ == SQUAT_CAL_COUNTDOWN || cal_state_ == SQUAT_CAL_RECORDING) {
        stop_calibration();
    } else {
        request_calibration(now_ms);
    }
}

void SquatEngine::load_gold(const GoldStandard& gold) {
    cal_armed_ = false;
    cal_remaining_ms_ = 0;
    verdict_ = {};
    if (!gold.valid || gold.reps != kGoldReps) {
        gold_ = {};
        cal_state_ = SQUAT_CAL_IDLE;
        cal_count_ = 0;
        return;
    }
    gold_ = gold;
    cal_state_ = SQUAT_CAL_READY;
    cal_count_ = gold.reps;
}

bool SquatEngine::take_gold_change() {
    const bool changed = gold_changed_;
    gold_changed_ = false;
    return changed;
}

void SquatEngine::advance_calibration(uint32_t now_ms) {
    cal_remaining_ms_ = 0;
    if (cal_state_ != SQUAT_CAL_COUNTDOWN) {
        return;
    }
    const uint32_t elapsed = now_ms - cal_start_ms_;  // wraps safely for 5 s
    if (elapsed < kGoldCountdownMs) {
        cal_remaining_ms_ = kGoldCountdownMs - elapsed;
    } else {
        cal_state_ = SQUAT_CAL_RECORDING;
        cal_armed_ = false;  // require a clean standing frame before capture
    }
}

void SquatEngine::finish_calibration() {
    gold_ = {true, static_cast<uint8_t>(kGoldReps), median5(cal_min_knee_),
             median5(cal_torso_), median5(cal_asym_)};
    cal_count_ = kGoldReps;
    cal_state_ = SQUAT_CAL_READY;
    cal_remaining_ms_ = 0;
    cal_armed_ = false;
    verdict_ = {};
    gold_changed_ = true;
}

void SquatEngine::evaluate_gold(float min_knee, float torso, float asym) {
    uint8_t faults = 0;
    if (min_knee > gold_.min_knee + kGoldToleranceDeg) {
        faults |= GOLD_FAULT_DEPTH;
    }
    if (torso > gold_.torso + kGoldToleranceDeg) {
        faults |= GOLD_FAULT_TORSO;
    }
    if (asym > gold_.asym + kGoldToleranceDeg) {
        faults |= GOLD_FAULT_ASYM;
    }
    verdict_ = {true, faults == 0, faults, min_knee, torso, asym};
}
