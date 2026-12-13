idf_component_register(
    SRCS "app_main.cpp" "wifi_link.cpp" "pose_record.cpp"
         "squat_engine.cpp" "squat_state.cpp" "http_status.cpp"
    INCLUDE_DIRS "."
    REQUIRES depthai-spi-api esp_wifi esp_http_server nvs_flash esp_event esp_netif
             esp_system esp_timer heap espressif__cjson espressif__mdns
)

# spi_api.hpp includes nlohmann/json, and the upstream printf format strings
# are 32-bit-unsafe on IDF 6. Keep both as warnings.
target_compile_options(${COMPONENT_LIB} PRIVATE
    -Wno-error=format
    -Wno-error=deprecated-literal-operator
)
