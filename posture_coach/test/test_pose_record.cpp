#include <cstddef>
#include <cstdio>
#include <cstring>

#include "pose_record.h"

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

void fill(PoseRecord& rec, uint16_t count) {
    memset(&rec, 0, sizeof(rec));
    rec.header.magic = kPoseMagic;
    rec.header.version = kPoseVersion;
    rec.header.count = count;
    rec.header.seq = 4242;
    rec.header.lm_score = 0.87f;
    rec.header.pd_score = 0.91f;
    rec.header.flags = 2;
    for (int i = 0; i < 33; i++) {
        rec.lms[i].x = 0.1f * static_cast<float>(i);
        rec.lms[i].y = 0.2f;
        rec.lms[i].visibility = 0.75f;
        rec.lms[i].wx = -0.01f * static_cast<float>(i);
        rec.lms[i].wy = 0.03f;
        rec.lms[i].wz = 0.5f;
    }
}

bool same_record(const PoseRecord& a, const PoseRecord& b) {
    return memcmp(&a, &b, sizeof(PoseRecord)) == 0;
}

void test_layout() {
    CHECK(sizeof(PoseHeader) == 24);
    CHECK(sizeof(PoseLandmark) == 24);
    CHECK(sizeof(PoseRecord) == 816);
    CHECK(offsetof(PoseHeader, magic) == 0);
    CHECK(offsetof(PoseHeader, version) == 4);
    CHECK(offsetof(PoseHeader, count) == 6);
    CHECK(offsetof(PoseHeader, seq) == 8);
    CHECK(offsetof(PoseHeader, lm_score) == 12);
    CHECK(offsetof(PoseHeader, pd_score) == 16);
    CHECK(offsetof(PoseHeader, flags) == 20);
    CHECK(offsetof(PoseRecord, lms) == 24);
}

void test_round_trip() {
    PoseRecord in;
    fill(in, 33);

    pose_record_abort();
    pose_record_accumulate(reinterpret_cast<const uint8_t*>(&in), sizeof(in), sizeof(in));
    PoseRecord out;
    CHECK(pose_record_commit(&out));
    CHECK(same_record(in, out));

    // The commit consumed the message: another commit without new chunks fails.
    CHECK(!pose_record_commit(&out));
}

void test_chunked() {
    PoseRecord in;
    fill(in, 33);
    const uint8_t* bytes = reinterpret_cast<const uint8_t*>(&in);

    pose_record_abort();
    for (size_t offset = 0; offset < sizeof(in); offset += 100) {
        const size_t chunk = sizeof(in) - offset < 100 ? sizeof(in) - offset : 100;
        pose_record_accumulate(bytes + offset, static_cast<uint32_t>(chunk), sizeof(in));
    }
    PoseRecord out;
    CHECK(pose_record_commit(&out));
    CHECK(same_record(in, out));
}

void test_detection_only() {
    PoseRecord in;
    fill(in, 0);
    const size_t len = sizeof(PoseHeader);

    PoseRecord out;
    CHECK(pose_record_parse(reinterpret_cast<const uint8_t*>(&in), len, &out));
    CHECK(out.header.count == 0);
    CHECK(out.header.magic == kPoseMagic);

    // A detection-only header with landmark payload bytes is a size mismatch.
    CHECK(!pose_record_parse(reinterpret_cast<const uint8_t*>(&in), sizeof(PoseRecord), &out));
}

void test_rejects() {
    PoseRecord in;
    fill(in, 33);
    PoseRecord out;

    CHECK(pose_record_parse(reinterpret_cast<const uint8_t*>(&in), sizeof(in), &out));

    PoseRecord bad = in;
    bad.header.magic = 0xDEADBEEFu;
    CHECK(!pose_record_parse(reinterpret_cast<const uint8_t*>(&bad), sizeof(bad), &out));

    bad = in;
    bad.header.version = 2;
    CHECK(!pose_record_parse(reinterpret_cast<const uint8_t*>(&bad), sizeof(bad), &out));

    bad = in;
    bad.header.count = 17;
    CHECK(!pose_record_parse(reinterpret_cast<const uint8_t*>(&bad), sizeof(bad), &out));

    CHECK(!pose_record_parse(reinterpret_cast<const uint8_t*>(&in), sizeof(in) - 1, &out));

    pose_record_abort();
    pose_record_accumulate(reinterpret_cast<const uint8_t*>(&in), sizeof(in), 900);
    CHECK(!pose_record_commit(&out));
}

}  // namespace

int main() {
    test_layout();
    test_round_trip();
    test_chunked();
    test_detection_only();
    test_rejects();

    if (g_failures == 0) {
        printf("ok: %d pose record checks\n", g_checks);
        return 0;
    }
    printf("%d of %d pose record checks failed\n", g_failures, g_checks);
    return 1;
}
