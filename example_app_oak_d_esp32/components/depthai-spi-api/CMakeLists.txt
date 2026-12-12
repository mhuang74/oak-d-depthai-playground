idf_component_register(
    SRCS
        "spi_api.cpp"
        "depthai-spi-library/spi_protocol.c"
        "depthai-spi-library/spi_messaging.c"
        "common/esp32_spi_impl.c"
        "common/float16.c"
        "common/decode_raw_mobilenet.c"
        "depthai-shared/src/datatype/DatatypeEnum.cpp"
        "depthai-shared/src/utility/Checksum.cpp"
    INCLUDE_DIRS
        "."
        "depthai-shared/include"
        "depthai-spi-library"
        "common"
    REQUIRES
        esp_driver_spi
        esp_driver_gpio
)

# Upstream predates IDF 6. Keep its legacy format strings and the
# nlohmann/json C++23 literal-operator deprecation as warnings, not errors.
target_compile_options(${COMPONENT_LIB} PRIVATE
    -Wno-error=format
    -Wno-error=deprecated-literal-operator
)
