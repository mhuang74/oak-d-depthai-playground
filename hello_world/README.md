# Hello World Example

Starts a FreeRTOS task to print "Hello World". This project targets the single `esp32` board: an
ESP32-WROOM (4 MB flash, DIO, 40 MHz) behind the CP2102N on `/dev/ttyUSB0`. Board identity and
shared board facts: repo-root `AGENTS.md`.

## Building and flashing

Run every command from `hello_world/`. One process owns the UART at a time, so check
`lsof /dev/ttyUSB0` first.

ESP-IDF 6.1.1 comes from the repo-root `set_env.sh`. That script needs an unset-`u` shell:

```sh
set +u
source ../set_env.sh

idf.py set-target esp32        # applies sdkconfig.defaults: 4 MB, DIO, 40 MHz
idf.py build                   # ends with "Project build complete"
idf.py -p /dev/ttyUSB0 flash   # ends with "Hash of data verified" and
                               # "Hard resetting via RTS pin"
```

`sdkconfig` and `build/` are gitignored. `sdkconfig.defaults` applies only when the target is
set; if the flash size or mode is wrong, delete `sdkconfig` and rerun
`idf.py set-target esp32` rather than hand-editing it.

`hello_world` needs no host-side pipeline and does not touch the OAK-D-IoT-40: it prints
`Hello world!` and the chip information, then restarts every 10 seconds.

## Reading the UART without disturbing the chip

DTR and RTS drive the auto-reset circuit. With pyserial, set `dtr = False` and `rts = False`
**before** `open()`; asserting DTR holds the ESP32 in reset and looks like a dead board. To
watch the boot banner, reset deliberately instead:

```sh
python -m esptool --chip esp32 -p /dev/ttyUSB0 run
```

then read for ~15 s. Expected capture:

```
Hello world!
This is esp32 chip with 2 CPU core(s), ...
Minimum free heap size: ... bytes
Restarting in 10 seconds...
```

GPIO 12 is MISO *and* the ESP32's MTDI strapping pin, which selects VDD_SDIO (3.3 V vs
1.8 V) at reset. A hand-rolled reset — pulling DTR through pyserial while the OAK-D-IoT-40
is driving that line — can latch 1.8 V, after which esptool reports "Flash voltage set by a
strapping pin: 1.8V" and the ROM loops on flash read errors. Reset only through
`esptool run` or `idf.py flash`, and prefer doing it while no SPI pipeline is streaming.
[HARDWARE.md](../HARDWARE.md) records the full failure and recovery.

## Example folder contents

The project **hello_world** contains one source file in C language [hello_world_main.c](main/hello_world_main.c). The file is located in folder [main](main).

ESP-IDF projects are built using CMake. The project build configuration is contained in `CMakeLists.txt` files that provide set of directives and instructions describing the project's source files and targets (executable, library, or both).

Below is short explanation of remaining files in the project folder.

```
├── CMakeLists.txt
├── pytest_hello_world.py      Python script used for automated testing
├── main
│   ├── CMakeLists.txt
│   └── hello_world_main.c
├── sdkconfig.defaults         Board flash settings applied by set-target
└── README.md                  This is the file you are currently reading
```

For more information on structure and contents of ESP-IDF projects, please refer to Section [Build System](https://docs.espressif.com/projects/esp-idf/en/latest/esp32/api-guides/build-system.html) of the ESP-IDF Programming Guide.

## Troubleshooting

* Program upload failure

    * Hardware connection is not correct: check `lsof /dev/ttyUSB0` for a stale owner, then read the UART as described above. `idf.py monitor` toggles DTR/RTS and resets the chip on connect, so pass `--no-reset` while the OAK-D-IoT-40 may be driving GPIO 12.
    * The baud rate for downloading is too high: lower your baud rate in the `menuconfig` menu, and try again.

## Technical support and feedback

Please use the following feedback channels:

* For technical queries, go to the [esp32.com](https://esp32.com/) forum
* For a feature request or bug report, create a [GitHub issue](https://github.com/espressif/esp-idf/issues)

We will get back to you as soon as possible.
