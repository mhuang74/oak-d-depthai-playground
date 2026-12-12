#include <stdio.h>
#include <stdint.h>

#include "esp32_spi_impl.h"
#include "spi_api.hpp"

static const char* PREVIEWSTREAM = "spipreview";

extern "C" {
    void app_main();
}

static uint32_t frame_bytes = 0;
static uint32_t frame_count = 0;
static bool frame_started = false;

static void on_chunk(void* packet, uint32_t packet_size, uint32_t message_size) {
    const uint8_t* bytes = static_cast<const uint8_t*>(packet);

    if (!frame_started) {
        frame_started = true;
        frame_bytes = 0;
        printf("frame %lu: %lu bytes, magic=%02X%02X\n",
               (unsigned long)(frame_count + 1),
               (unsigned long)message_size,
               bytes[0], bytes[1]);
    }

    frame_bytes += packet_size;
    if (frame_bytes >= message_size) {
        frame_started = false;
        frame_count++;
        printf("frame %lu: complete (%lu bytes)\n",
               (unsigned long)frame_count,
               (unsigned long)frame_bytes);
    }
}

static void run_demo() {
    dai::SpiApi spi_api;
    spi_api.set_send_spi_impl(&esp32_send_spi);
    spi_api.set_recv_spi_impl(&esp32_recv_spi);
    spi_api.set_chunk_packet_cb(&on_chunk);

    printf("Waiting for DepthAI JPEG frames on SPI stream '%s'...\n", PREVIEWSTREAM);
    while (true) {
        if (spi_api.chunk_message(PREVIEWSTREAM)) {
            spi_api.spi_pop_message(PREVIEWSTREAM);
        }
    }
}

void app_main() {
    printf("\nOAK-D-IoT ESP32 SPI JPEG receiver\n");
    printf("SPI: MOSI=%d MISO=%d SCLK=%d CS=%d HANDSHAKE=%d @16MHz\n",
           GPIO_MOSI, GPIO_MISO, GPIO_SCLK, GPIO_CS, GPIO_HANDSHAKE);
    init_esp32_spi();
    run_demo();
}
