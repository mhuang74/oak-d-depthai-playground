#include <cmath>
#include <cstdio>
#include <cstring>

#include "pose_record.h"
#include "squat_engine.h"

namespace {

int g_failures = 0;
int g_checks = 0;

void check(bool ok, const char* what, int line) {
    g_checks++;
    if (!ok) {
        g_failures++;
        printf("FAIL line %d: %s\n", line, what);
    }
}

#define CHECK(cond) check((cond), #cond, __LINE__)

constexpr float kDegToRad = 3.14159265358979f / 180.f;

void set_world(PoseRecord& rec, int id, float x, float y, float z) {
    rec.lms[id].wx = x;
    rec.lms[id].wy = y;
    rec.lms[id].wz = z;
}

void place_leg(PoseRecord& rec, int knee_id, int ankle_id, float x, float knee_deg) {
    const float knee_y = 0.4f;
    const float phi = (180.f - knee_deg) * kDegToRad;
    set_world(rec, knee_id, x, knee_y, 0.f);
    set_world(rec, ankle_id, x + std::sin(phi) * 0.4f, knee_y + std::cos(phi) * 0.4f, 0.f);
}

// Hip at y=0, knee 0.4 m below, ankle bent by knee_deg; torso leaned by
// torso_deg away from world up (0,-1,0).
void build_pose(PoseRecord& rec, float knee_left, float knee_right, float torso_deg) {
    memset(&rec, 0, sizeof(rec));
    rec.header.magic = kPoseMagic;
    rec.header.version = kPoseVersion;
    rec.header.count = 33;
    for (int i = 0; i < 33; i++) {
        rec.lms[i].x = 0.5f;
        rec.lms[i].y = 0.5f;
        rec.lms[i].visibility = 1.f;
    }

    set_world(rec, 23, -0.1f, 0.f, 0.f);
    set_world(rec, 24, 0.1f, 0.f, 0.f);

    const float lean = torso_deg * kDegToRad;
    const float sx = std::sin(lean) * 0.5f;
    const float sy = -std::cos(lean) * 0.5f;
    set_world(rec, 11, -0.1f + sx, sy, 0.f);
    set_world(rec, 12, 0.1f + sx, sy, 0.f);

    place_leg(rec, 25, 27, -0.1f, knee_left);
    place_leg(rec, 26, 28, 0.1f, knee_right);
}

SquatOutput run(SquatEngine& engine, const PoseRecord& rec, uint32_t& t_ms, int frames) {
    SquatOutput out = {};
    for (int i = 0; i < frames; i++) {
        out = engine.update(rec, t_ms);
        t_ms += 50;
    }
    return out;
}

void test_full_squat() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    build_pose(rec, 175.f, 175.f, 0.f);
    run(engine, rec, t, 5);

    build_pose(rec, 140.f, 140.f, 0.f);
    const SquatOutput descending = run(engine, rec, t, 6);
    CHECK(descending.valid);
    CHECK(descending.state == SQUAT_DESCENDING);

    build_pose(rec, 90.f, 90.f, 0.f);
    const SquatOutput bottom = run(engine, rec, t, 10);
    CHECK(bottom.state == SQUAT_BOTTOM);
    CHECK(bottom.reps == 0);

    build_pose(rec, 140.f, 140.f, 0.f);
    const SquatOutput ascending = run(engine, rec, t, 8);
    CHECK(ascending.state == SQUAT_ASCENDING);

    build_pose(rec, 175.f, 175.f, 0.f);
    const SquatOutput standing = run(engine, rec, t, 8);
    CHECK(standing.state == SQUAT_STANDING);
    CHECK(standing.reps == 1);
    CHECK(standing.faults == 0);
    CHECK(standing.event_count == 1);
    CHECK(standing.events[0].faults == 0);
    CHECK(standing.min_knee_rep < 100.f);
}

void test_shallow_rep() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    build_pose(rec, 175.f, 175.f, 0.f);
    run(engine, rec, t, 4);
    build_pose(rec, 140.f, 140.f, 0.f);
    run(engine, rec, t, 6);
    build_pose(rec, 120.f, 120.f, 0.f);
    run(engine, rec, t, 10);
    build_pose(rec, 140.f, 140.f, 0.f);
    run(engine, rec, t, 8);
    build_pose(rec, 175.f, 175.f, 0.f);
    const SquatOutput out = run(engine, rec, t, 8);

    CHECK(out.reps == 1);
    CHECK((out.faults & FAULT_SHALLOW) != 0);
    CHECK((out.faults & FAULT_TORSO_LEAN) == 0);
    CHECK(out.min_knee_rep > 100.f);
}

void test_torso_lean() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    build_pose(rec, 175.f, 175.f, 40.f);
    run(engine, rec, t, 6);
    build_pose(rec, 140.f, 140.f, 40.f);
    run(engine, rec, t, 8);
    build_pose(rec, 90.f, 90.f, 40.f);
    run(engine, rec, t, 12);
    build_pose(rec, 140.f, 140.f, 40.f);
    run(engine, rec, t, 8);
    build_pose(rec, 175.f, 175.f, 40.f);
    const SquatOutput out = run(engine, rec, t, 10);

    CHECK(out.reps == 1);
    CHECK((out.faults & FAULT_TORSO_LEAN) != 0);
    CHECK((out.faults & FAULT_SHALLOW) == 0);
}

void test_asymmetry() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    build_pose(rec, 175.f, 175.f, 0.f);
    run(engine, rec, t, 4);
    build_pose(rec, 140.f, 140.f, 0.f);
    run(engine, rec, t, 6);
    build_pose(rec, 85.f, 105.f, 0.f);
    run(engine, rec, t, 12);
    build_pose(rec, 140.f, 140.f, 0.f);
    run(engine, rec, t, 8);
    build_pose(rec, 175.f, 175.f, 0.f);
    const SquatOutput out = run(engine, rec, t, 8);

    CHECK(out.reps == 1);
    CHECK((out.faults & FAULT_ASYMMETRY) != 0);
    CHECK((out.faults & FAULT_SHALLOW) == 0);
}

void test_no_pose() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    build_pose(rec, 175.f, 175.f, 0.f);
    run(engine, rec, t, 4);
    build_pose(rec, 90.f, 90.f, 0.f);
    run(engine, rec, t, 10);
    build_pose(rec, 175.f, 175.f, 0.f);
    run(engine, rec, t, 10);

    memset(&rec, 0, sizeof(rec));
    rec.header.magic = kPoseMagic;
    rec.header.version = kPoseVersion;
    rec.header.count = 0;
    const SquatOutput out = engine.update(rec, t);

    CHECK(!out.valid);
    CHECK(out.state == SQUAT_NO_POSE);
    CHECK(out.conf == 0.f);
}

void test_low_visibility() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;
    build_pose(rec, 175.f, 175.f, 0.f);
    for (int i = 0; i < 33; i++) {
        rec.lms[i].visibility = 0.1f;
    }
    const SquatOutput out = engine.update(rec, t);
    CHECK(!out.valid);
    CHECK(out.state == SQUAT_NO_POSE);
}

void test_ankle_gate() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;
    build_pose(rec, 175.f, 175.f, 0.f);
    rec.lms[27].visibility = 0.3f;
    rec.lms[28].visibility = 0.3f;
    SquatOutput out = engine.update(rec, t);
    CHECK(out.valid);
    CHECK(out.state == SQUAT_STANDING);

    rec.lms[27].visibility = 0.29f;
    rec.lms[28].visibility = 0.29f;
    out = engine.update(rec, t);
    CHECK(!out.valid);
    CHECK(out.state == SQUAT_NO_POSE);
}

// A depth offset on the ankles bends the 3D knee to 150° while the x/y
// projection stays at 175°. The engine must report the projected angle: with
// monocular depth in the angle, a straight standing leg falls under stand_knee.
void test_knee_projection() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;
    build_pose(rec, 175.f, 175.f, 0.f);
    const float dx = 0.0349f, dy = 0.3985f, dz = 0.2275f;
    set_world(rec, 27, -0.1f + dx, 0.4f + dy, dz);
    set_world(rec, 28, 0.1f + dx, 0.4f + dy, dz);
    const SquatOutput out = engine.update(rec, t);
    CHECK(out.valid);
    CHECK(out.state == SQUAT_STANDING);
    CHECK(std::fabs(out.knee - 175.f) < 0.5f);
}

void test_event_ring() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    for (int rep = 0; rep < 12; rep++) {
        build_pose(rec, 175.f, 175.f, 0.f);
        run(engine, rec, t, 6);
        build_pose(rec, 140.f, 140.f, 0.f);
        run(engine, rec, t, 6);
        build_pose(rec, 90.f, 90.f, 0.f);
        run(engine, rec, t, 12);
        build_pose(rec, 175.f, 175.f, 0.f);
        run(engine, rec, t, 10);
    }

    build_pose(rec, 175.f, 175.f, 0.f);
    const SquatOutput out = engine.update(rec, t);
    CHECK(out.reps == 12);
    CHECK(out.event_count == 10);
    CHECK(out.events[9].t_ms > out.events[0].t_ms);
}

SquatOutput do_rep(SquatEngine& engine, PoseRecord& rec, uint32_t& t_ms, float knee_deg,
                   float torso_deg = 0.f) {
    build_pose(rec, 175.f, 175.f, torso_deg);
    run(engine, rec, t_ms, 4);
    build_pose(rec, 140.f, 140.f, torso_deg);
    run(engine, rec, t_ms, 6);
    build_pose(rec, knee_deg, knee_deg, torso_deg);
    run(engine, rec, t_ms, 10);
    build_pose(rec, 140.f, 140.f, torso_deg);
    run(engine, rec, t_ms, 8);
    build_pose(rec, 175.f, 175.f, torso_deg);
    return run(engine, rec, t_ms, 8);
}

SquatOutput calibrate_five(SquatEngine& engine, PoseRecord& rec, uint32_t& t_ms,
                           float knee_deg) {
    build_pose(rec, 175.f, 175.f, 0.f);
    run(engine, rec, t_ms, 3);
    engine.toggle_calibration(t_ms);
    run(engine, rec, t_ms, 102);  // past the five-second countdown
    SquatOutput out = {};
    for (int i = 0; i < kGoldReps; i++) {
        out = do_rep(engine, rec, t_ms, knee_deg);
    }
    return out;
}

void test_gold_countdown_ignores_reps() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    build_pose(rec, 175.f, 175.f, 0.f);
    run(engine, rec, t, 3);
    engine.request_calibration(t);
    SquatOutput out = engine.update(rec, t);
    CHECK(out.cal_state == SQUAT_CAL_COUNTDOWN);
    CHECK(out.cal_remaining_ms > 0);
    CHECK(out.cal_remaining_ms <= kGoldCountdownMs);

    out = do_rep(engine, rec, t, 100.f);
    CHECK(out.reps == 1);
    CHECK(out.cal_state == SQUAT_CAL_COUNTDOWN);
    CHECK(out.cal_reps == 0);

    out = run(engine, rec, t, 70);
    CHECK(out.cal_state == SQUAT_CAL_RECORDING);
    CHECK(out.cal_remaining_ms == 0);
    CHECK(out.cal_reps == 0);
}

void test_gold_records_five_and_medians() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    build_pose(rec, 175.f, 175.f, 0.f);
    run(engine, rec, t, 3);
    engine.request_calibration(t);
    SquatOutput out = run(engine, rec, t, 102);
    CHECK(out.cal_state == SQUAT_CAL_RECORDING);

    const float knees[kGoldReps] = {90.f, 95.f, 100.f, 105.f, 110.f};
    for (int i = 0; i < kGoldReps; i++) {
        out = do_rep(engine, rec, t, knees[i]);
        if (i < kGoldReps - 1) {
            CHECK(out.cal_reps == i + 1);
            CHECK(out.cal_state == SQUAT_CAL_RECORDING);
        }
    }

    CHECK(out.cal_state == SQUAT_CAL_READY);
    CHECK(out.cal_reps == 5);
    CHECK(out.gold.valid);
    CHECK(out.gold.reps == 5);
    CHECK(std::fabs(out.gold.min_knee - 100.f) < 3.f);
    CHECK(out.gold.torso < 1.f);
    CHECK(out.gold.asym < 1.f);
    CHECK(engine.take_gold_change());
    CHECK(!engine.take_gold_change());

    build_pose(rec, 175.f, 175.f, 0.f);
    out = engine.update(rec, t);
    t += 50;
    CHECK(out.cal_state == SQUAT_CAL_READY);
    CHECK(!engine.take_gold_change());
}

void test_gold_toggle_stop_discards_partial() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    build_pose(rec, 175.f, 175.f, 0.f);
    run(engine, rec, t, 3);
    engine.toggle_calibration(t);
    run(engine, rec, t, 102);
    SquatOutput out = do_rep(engine, rec, t, 100.f);
    CHECK(out.cal_state == SQUAT_CAL_RECORDING);
    CHECK(out.cal_reps == 1);
    engine.toggle_calibration(t);
    build_pose(rec, 175.f, 175.f, 0.f);
    out = engine.update(rec, t);
    t += 50;
    CHECK(out.cal_state == SQUAT_CAL_IDLE);
    CHECK(!out.gold.valid);
    CHECK(out.cal_reps == 0);

    out = calibrate_five(engine, rec, t, 100.f);
    CHECK(out.gold.valid);
    const GoldStandard before = out.gold;

    engine.toggle_calibration(t);
    out = run(engine, rec, t, 102);
    CHECK(out.cal_state == SQUAT_CAL_RECORDING);
    do_rep(engine, rec, t, 130.f);
    out = do_rep(engine, rec, t, 130.f);
    CHECK(out.cal_reps == 2);
    engine.toggle_calibration(t);
    out = run(engine, rec, t, 2);
    CHECK(out.cal_state == SQUAT_CAL_READY);
    CHECK(out.cal_reps == 5);
    CHECK(out.gold.valid);
    CHECK(out.gold.min_knee == before.min_knee);
    CHECK(out.gold.torso == before.torso);
    CHECK(out.gold.asym == before.asym);
    CHECK(!out.verdict.valid);

    engine.toggle_calibration(t);
    out = run(engine, rec, t, 1);
    CHECK(out.cal_state == SQUAT_CAL_COUNTDOWN);
    engine.toggle_calibration(t);
    out = run(engine, rec, t, 2);
    CHECK(out.cal_state == SQUAT_CAL_READY);
    CHECK(out.gold.min_knee == before.min_knee);
    CHECK(out.gold.torso == before.torso);
    CHECK(out.gold.asym == before.asym);
}

void test_gold_verdict_relative() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    SquatOutput out = calibrate_five(engine, rec, t, 100.f);
    CHECK(out.gold.valid);

    out = do_rep(engine, rec, t, 100.f);
    CHECK(out.verdict.valid);
    CHECK(out.verdict.good);
    CHECK(out.verdict.faults == 0);

    out = do_rep(engine, rec, t, 80.f);
    CHECK(out.verdict.valid);
    CHECK(out.verdict.good);

    out = do_rep(engine, rec, t, 115.f);
    CHECK(out.verdict.valid);
    CHECK(!out.verdict.good);
    CHECK((out.verdict.faults & GOLD_FAULT_DEPTH) != 0);
    CHECK((out.verdict.faults & GOLD_FAULT_TORSO) == 0);
    CHECK((out.verdict.faults & GOLD_FAULT_ASYM) == 0);

    out = do_rep(engine, rec, t, 95.f, 20.f);
    CHECK(out.verdict.valid);
    CHECK((out.verdict.faults & GOLD_FAULT_TORSO) != 0);

    build_pose(rec, 175.f, 175.f, 0.f);
    run(engine, rec, t, 4);
    build_pose(rec, 140.f, 140.f, 0.f);
    run(engine, rec, t, 6);
    build_pose(rec, 80.f, 105.f, 0.f);
    run(engine, rec, t, 10);
    build_pose(rec, 140.f, 140.f, 0.f);
    run(engine, rec, t, 8);
    build_pose(rec, 175.f, 175.f, 0.f);
    out = run(engine, rec, t, 8);
    CHECK(out.verdict.valid);
    CHECK((out.verdict.faults & GOLD_FAULT_ASYM) != 0);
}

void test_gold_loaded() {
    SquatEngine engine;
    uint32_t t = 0;
    PoseRecord rec;

    engine.load_gold({true, 5, 100.f, 5.f, 3.f});
    build_pose(rec, 175.f, 175.f, 0.f);
    SquatOutput out = engine.update(rec, t);
    t += 50;
    CHECK(out.cal_state == SQUAT_CAL_READY);
    CHECK(out.cal_reps == 5);
    CHECK(out.gold.valid);
    CHECK(out.gold.reps == 5);
    CHECK(out.gold.min_knee == 100.f);
    CHECK(out.gold.torso == 5.f);
    CHECK(out.gold.asym == 3.f);

    out = do_rep(engine, rec, t, 100.f);
    CHECK(out.verdict.valid);
    CHECK(out.verdict.good);
}

}  // namespace

int main() {
    test_full_squat();
    test_shallow_rep();
    test_torso_lean();
    test_asymmetry();
    test_no_pose();
    test_low_visibility();
    test_ankle_gate();
    test_knee_projection();
    test_event_ring();
    test_gold_countdown_ignores_reps();
    test_gold_records_five_and_medians();
    test_gold_toggle_stop_discards_partial();
    test_gold_verdict_relative();
    test_gold_loaded();

    if (g_failures == 0) {
        printf("ok: %d squat checks\n", g_checks);
        return 0;
    }
    printf("%d of %d squat checks failed\n", g_failures, g_checks);
    return 1;
}
