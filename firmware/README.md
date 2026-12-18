# Orvo pad firmware

## OrvoM1 — the Orvo M1 (RP2350B main board)

Pico SDK (C). 12 keys, 2 page keys, 2 dials, 2 sliders, 240x320 screen. Each dial's push button has its
own box under the slider bars (boxes 13 and 14, any button action); while a dial is turned, a card covers the two bars
and shows what the turn controls. The serial commands are listed at the top of `OrvoM1/main.c`.

Build (Pico SDK 2.1+, `arm-none-eabi-gcc`):

    cd firmware/OrvoM1 && mkdir build && cd build
    PICO_SDK_PATH=/path/to/pico-sdk cmake -G Ninja .. && ninja

The built `orvo_m1.uf2` ships inside the pad plugin
(`plugins/com.ninedeck.device.sdPlugin/assets/firmware/orvo-m1-fw.uf2`) and is installed from
Orvo Studio with the **Update pad** button. When changing the firmware, bump `FW_VERSION` in
`main.c` and `latestM1Firmware` in the plugin's `main.go`.

`OrvoM1/sim/` runs the firmware's drawing and command code on a PC against a pretend display
(`gcc -include simstubs.h -I. -I.. -I<stub dir> -o sim sim.c -lm && ./sim`, where the stub dir holds empty
`pico/stdlib.h`, `pico/bootrom.h`, `hardware/{adc,flash,pwm,spi,sync}.h` and `tusb.h`), which writes the screens as `.ppm` pictures.

Updating without the app: hold both dials in while plugging the pad in, then copy the `.uf2`
onto the `RP2350` drive.

## NineDeck — the 9-key test jig (Raspberry Pi Pico)

Built with the arduino-pico core (Earle Philhower), board "Raspberry Pi Pico", with
Adafruit GFX + Adafruit ST7789. Its `.uf2` is `assets/firmware/ninedeck-fw.uf2` in the plugin;
bump `FW_VERSION` and `latestJigFirmware` together.
