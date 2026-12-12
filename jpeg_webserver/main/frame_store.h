#pragma once

#include <stdint.h>
#include "freertos/FreeRTOS.h"

// Two fixed slots: one being filled from SPI, one being served to HTTP.
// A frame larger than this is dropped, never truncated.
static constexpr uint32_t FRAME_SLOT_BYTES = 48 * 1024;

struct FrameView {
    const uint8_t* data;
    uint32_t size;
    uint32_t id;
    int slot;
};

void frame_store_init();
void frame_store_alloc();
bool frame_store_feed(const uint8_t* data, uint32_t len, uint32_t total, bool* published);
bool frame_store_wait(FrameView* out, uint32_t after_id, TickType_t timeout);
void frame_store_release(const FrameView& view);
void frame_store_abort();
