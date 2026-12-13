#include "pose_record.h"

#include <cstring>

namespace {

alignas(4) uint8_t s_buffer[sizeof(PoseRecord)];
uint32_t s_message_size = 0;
uint32_t s_received = 0;
bool s_overflow = false;

void reset_assembly() {
    s_message_size = 0;
    s_received = 0;
    s_overflow = false;
}

}  // namespace

void pose_record_accumulate(const uint8_t* data, uint32_t chunk_size, uint32_t message_size) {
    if (data == nullptr || chunk_size == 0) {
        return;
    }
    if (s_received == 0) {
        s_message_size = message_size;
        s_overflow = message_size > sizeof(PoseRecord);
    } else if (message_size != s_message_size) {
        // A new message started without a commit or abort: drop it.
        s_overflow = true;
    }
    if (s_overflow) {
        return;
    }

    const uint32_t remaining = s_message_size - s_received;
    const uint32_t take = chunk_size < remaining ? chunk_size : remaining;
    memcpy(s_buffer + s_received, data, take);
    s_received += take;
}

bool pose_record_commit(PoseRecord* out) {
    const bool complete = !s_overflow && s_received != 0 && s_received == s_message_size;
    bool ok = false;
    if (complete) {
        ok = pose_record_parse(s_buffer, s_message_size, out);
    }
    reset_assembly();
    return ok;
}

void pose_record_abort() {
    reset_assembly();
}

bool pose_record_parse(const uint8_t* data, size_t len, PoseRecord* out) {
    if (data == nullptr || out == nullptr || len < sizeof(PoseHeader)) {
        return false;
    }

    PoseHeader header;
    memcpy(&header, data, sizeof(header));
    if (header.magic != kPoseMagic || header.version != kPoseVersion) {
        return false;
    }
    if (header.count != 0 && header.count != 33) {
        return false;
    }
    const size_t expected = sizeof(PoseHeader) + static_cast<size_t>(header.count) * sizeof(PoseLandmark);
    if (len != expected) {
        return false;
    }

    out->header = header;
    if (header.count != 0) {
        memcpy(out->lms, data + sizeof(PoseHeader), header.count * sizeof(PoseLandmark));
    }
    return true;
}
