# The speaker in a browser

`cargo sim` runs the firmware in [esp-emu](https://github.com/espressif/esp-emulator) (1.5 or later,
on `PATH` or named by `ESP_EMU`) and plays the board's parts, so the speaker can be tried without one.
It needs `espflash` and `ffmpeg` too.

```sh
cargo sim                         # builds, starts esp-emu, serves http://127.0.0.1:8031
cargo sim --web 0.0.0.0:8031      # for other devices on the network
cargo sim --name Desk             # the name nori lists it as
```

The page shows the round screen and the OLED, the knob (scroll or drag to turn, click to press,
hold "press" and turn to skip), the firmware's log, and a nori: a queue to cast from, with play,
pause, skips, seeking and volume. The sound plays in the page once it has been clicked. The queue is
`target/sim/music/queue.json` if there is one, a few tones if not:

```json
[{ "title": "Song", "artist": "Band", "album": "Album", "seconds": 240, "file": "01.mp3", "cover": "01.jpg" }]
```

Its files sit next to it: a stereo MP3 and a 240 px JPEG each. A real nori on the same machine finds
the speaker over mDNS and can cast to it too.

## Scenarios

```sh
cargo sim test                                 # every scenario, several at once
cargo sim test knob-skip pause-resume          # some
cargo sim test knob-skip --watch 127.0.0.1:8031  # one at a time, the board on the page
```

Each scenario in `scenarios/*.scn` runs on a freshly flashed speaker, with a stand-in for nori on the
speaker's port. What it printed and its screenshots go to `target/sim/scenarios/<name>/`. A step a
line, split like a shell's words, `#` for comments:

| Step | Does |
|---|---|
| `expect field=value… [within=s]` | waits until the firmware's `@state` has these fields (`net cast playing paused volume title artist cover`) |
| `assert field=value…` | they are so now |
| `connect [depth=ms]`, `disconnect` | nori starts and ends a cast |
| `song pcm\|flac\|mp3 "title" [artist= cover=rrggbb rate= bits= seconds= hz=]` | nori sends a tone, after the songs before it |
| `send pause\|resume\|flush\|volume <0-1>\|ramp <0-1> <ms>` | nori sends a control frame |
| `turn <detents>` | the knob, clockwise when positive |
| `press knob\|boot [ms]`, `hold knob`, `release knob` | the buttons |
| `heard press playpause\|next\|previous`, `heard volume [v]`, `heard seek [ms]`, `heard flushed` | waits until the speaker has told nori so |
| `sound`, `quiet <s>` | the speaker sounds; it stays silent this long |
| `screen rrggbb`, `shot <name>` | the middle of the round screen is this colour; a screenshot |
| `wait <s>` | |

CI runs them with esp-emu 1.5.0.

## How it works

- **Firmware:** built with the `sim` feature, which puts the screens on the first core (esp-emu's
  second ESP32-S31 core loses wake-ups), prints the `@state` line the scenarios check, and keeps
  the TCP window at 12 KB: esp-emu's network drops most of a burst bigger than its Wi-Fi receive
  queue and resends only on timeouts. Nothing else differs from the board's build.
- **esp-hal:** `esp-hal.patch` covers what esp-emu does differently from the ESP32-S31 (without it
  the firmware still stops after the bootloader on 1.5.0):
  - it never shows an interrupt's source in the status registers, so every handler of a level is
    called (and esp-hal's I2C handler ignores a call for nothing);
  - a software interrupt never shows as pending, so `raise` stops waiting for it;
  - it takes a context switch some instructions late, so a task that puts itself to sleep waits
    for the switch (else it misses the wake-up that resumes it, and the executor stalls);
  - it raises the DMA's total-EOF with every descriptor's EOF, which esp-hal's I2S stream took
    for a failure.

  The sim copies esp-hal's checkout to `target/sim/esp-hal` and patches it, again only when the
  patch or the revision changes, and builds with its own lockfile there: `Cargo.lock` and normal
  builds never see it.
- **Flash:** the image gets esp-emu's Wi-Fi in NVS, as setting the speaker up would store it (esp-emu
  does not run esp-radio's BLE on the S31, which setup would start).
- **Board:** one co-simulation device (`--cosim-tcp`): the GC9A01 on SPI2 (its chip select is a GPIO,
  so the claim names the clock and data pads), the SSD1306 and the ES8311 on I2C, the speaker on I2S,
  and the knob and BOOT driven at emulated times, 50 ms ahead of the last time heard: esp-emu does
  not wait for its parts, and an input meant for a time already passed comes at once.

## Known gaps

- esp-emu runs the chip at about 0.85× real time, slower while the screen animates, so the page's
  screen moves slower than the board's.
