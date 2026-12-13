#pragma once
#include <cstddef>
#include <cstdint>

// Wire layout shared by the RVC2 manager script and the ESP32 receiver.
// The RVC2 packs it with struct format '<IHHiffI' plus '<6f' per landmark;
// both sides must agree byte-for-byte.
#pragma pack(push, 1)
struct PoseHeader {
    uint32_t magic;      // kPoseMagic
    uint16_t version;    // kPoseVersion
    uint16_t count;      // 0 or 33
    uint32_t seq;
    float lm_score;
    float pd_score;
    uint32_t flags;      // 0 detection-only, 1 landmarks, 2 landmarks-from-ROI
};
struct PoseLandmark {
    float x, y;          // normalized image coordinates [0,1]
    float visibility;    // 0..1
    float wx, wy, wz;    // hip-centred world landmarks, metres
};
struct PoseRecord {
    PoseHeader header;
    PoseLandmark lms[33];
};
#pragma pack(pop)

static_assert(sizeof(PoseHeader) == 24, "PoseHeader");
static_assert(sizeof(PoseLandmark) == 24, "PoseLandmark");
static_assert(sizeof(PoseRecord) == 816, "PoseRecord");

constexpr uint32_t kPoseMagic = 0x314D4F50u;   // "POM1" little-endian
constexpr uint16_t kPoseVersion = 1;

// Feeds one SPI chunk of the current message into the static assembly buffer.
// message_size is the total byte count announced by the sender and is the same
// for every chunk of one message.
void pose_record_accumulate(const uint8_t* data, uint32_t chunk_size, uint32_t message_size);

// Validates the assembled message and copies it into *out. Resets the buffer
// whether or not the message was valid.
bool pose_record_commit(PoseRecord* out);

// Drops the partially assembled message.
void pose_record_abort();

// Validates a complete message without touching the assembly buffer.
bool pose_record_parse(const uint8_t* data, size_t len, PoseRecord* out);
