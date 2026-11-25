# The speaker in a browser

`cargo sim` runs the firmware in [esp-emu](https://github.com/espressif/esp-emulator) (1.3 or later,
`~/.local/bin/esp-emu`) and plays the board's parts, so the speaker can be tried without one:

```sh
cargo sim                 # builds, starts esp-emu, serves http://127.0.0.1:8031
cargo sim -- --name Desk  # the name nori lists it as
```

The page shows the round screen and the OLED, and has the knob (scroll or drag to turn, click to
press, hold "press" and turn to skip), BOOT, the sound and the firmware's log. nori on the same
machine finds the speaker over mDNS and casts to it; `python3 check/send.py 127.0.0.1` plays test
tones without nori.

## How it works

- **Firmware:** built with the `sim` feature, which puts the screens on the first core: esp-emu's
  second ESP32-S31 core loses wake-ups. Nothing else differs from the board's build.
- **esp-hal:** `esp-hal.patch` covers what esp-emu does not model on the S31 yet: it never shows an
  interrupt's source in the status registers, so every handler of a level is called (and esp-hal's
  I2C handler must ignore a call for nothing), and a software interrupt never shows as pending. The
  sim copies esp-hal's checkout to `target/sim/esp-hal` and patches it, again only when the patch or
  the revision changes, and builds with its own lockfile there: `Cargo.lock` and normal builds never
  see it.
- **Flash:** the image gets esp-emu's Wi-Fi in NVS, as setting the speaker up would store it (esp-emu
  does not run esp-radio's BLE on the S31, which setup would start).
- **Board:** one co-simulation device (`--cosim-tcp`): the GC9A01 on SPI2 (its chip select is a GPIO,
  so the claim names the clock and data pads), the SSD1306 and the ES8311 on I2C, the speaker on I2S,
  and the knob and BOOT driven at emulated times.

## Known gaps

- Emulated time is not the wall clock: it runs ahead while the chip idles, so sound does not play at
  its speed.
- The I2S output runs out shortly after it starts; BOOT's falling edge does not reach the firmware
  (its level does).
