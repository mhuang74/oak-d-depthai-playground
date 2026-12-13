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

    if (g_failures == 0) {
        printf("ok: %d squat checks\n", g_checks);
        return 0;
    }
    printf("%d of %d squat checks failed\n", g_failures, g_checks);
    return 1;
}
