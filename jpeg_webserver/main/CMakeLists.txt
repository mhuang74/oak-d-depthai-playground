idf_component_register(
    SRCS "app_main.cpp"
    INCLUDE_DIRS "."
    REQUIRES depthai-spi-api
)

# spi_api.hpp includes nlohmann/json, and the upstream printf format strings
# are 32-bit-unsafe on IDF 6. Keep both as warnings.
target_compile_options(${COMPONENT_LIB} PRIVATE
    -Wno-error=format
    -Wno-error=deprecated-literal-operator
)
