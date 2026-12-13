#pragma once

#include <stdint.h>

void wifi_link_start();

// Blocks until the station has an IP or the SoftAP is up, or the timeout
// expires. Returns true when either network is ready.
bool wifi_link_wait_ready(uint32_t timeout_ms);
