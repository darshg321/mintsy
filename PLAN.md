# Plan: what is left

Written Dec 28, 2026, brought up to date Dec 29, when 0.2.1 was finished. Nothing has been published.

**Rule of the owner for all of it:** do not test the same working things again and again. Test what changed, once; one full run at the end, on everything together.

## Where things stand

- **0.3.0** is on main: the program is called Mintsy now, until Dec 29 it was boardsim (older logs, notes and branches still say so). It is in a private repo, github.com/darshg321/mintsy; push only when he asks. In 0.2.3 the web page of the installed program is gone at his wish (the app and the online version stay). Before it 0.2.2: 0.2.1 (all 14 faults of the second outside test gone) and the review of the whole code base of Dec 29 by eight agents. Packages in
  `.tools/linux/out`; what is new: `tools/linux/changelog`.
- **How the review was checked:** 17 boards do exactly the same as before (`.spike/review3/baseline.txt`, `measure.sh`, `compare.sh`); only one finding of `ramps`
  names its pin now. Everything about it: `.spike/review3` (brief, handoffs, lists of copies).

## Step 2: decisions of the owner

- **Licence of Mintsy.** None yet; the package says "all rights reserved".
- **His own three boards on the site and in the online version?** Off now (`own_boards` in `site/site.toml`, `crates/online/examples.toml`).
- **The LumenPnP on the site?** Its licence reserves logo and names. Off now.
- **Publish at all, and where?** Before that: the licences of the example programs (`long-clock` contains newlib; the iCEBreaker's `blink_count_shift` states none, so do not pass it on; RAMPS is GPL).

## Step 3: things only he can try

- The app in a real window on his desktop, a real graphics card, the file dialog, sleep and wake with a board plugged in.
- app.betaflight.com with the simulated Mini-Air.
- Firefox, Safari and a phone for the online version. Pop!_OS itself for the package.

## Step 4: later, by worth

**Speed.** `site/data/pace.json` has what each board reached with 0.2.0 at full clock; measure anew (`site/tools/pace.py`) when the laptop is not held at 2.1 GHz. **Measure
with the real program** (`.spike/review3/wall.py`, `prof.sh`, `named.sh`): `board_speed` has no computer at the USB socket and hid that a third of Corne's time went into
the look ahead at its supply. What the review found and left, by effect:
- Corne and other boards with two processors: turns of 1 us cost half of it. With 10 us it is twice as fast, but does something else in detail. To stay exact the busy
  one would have to run alone while the other sleeps (`.spike/review3/handoff-r-last.md`, trial in `r-last-sleep.patch`).
- Designs of the Icepi Zero that use its SDRAM (0.01 of real time), PicoROM while it is read (40 to 60 times slower than real).
- Review of a layout: factorising the supply networks is most of it (`physics/src/sparse.rs`: blocks of columns, one ordering for both networks).
- MCP does not answer several requests in one message, which the protocol it names asks for.

**Not simulated yet**
- Strength of radio signals (the physics for it is there: `Lines::radios`, `radio::range`), Wi-Fi and Bluetooth traffic
- USB data lines, I2S and switching regulators in the radiation; inrush at power-on; oscillation of a regulator without its capacitor (only the finding says it)
- STM32 F0, G0, G4, L4; ESP32-C6; Leonardo's keyboard; picotool
- Drivers over SPI (TMC2130, TMC5160), CoreXY, two motors on one axis; StallGuard is an estimate
- Transformers, IGBTs, JFETs, diode bridges, transistors with built-in resistors

**Missing in the library:** the converter, fan controller and mining chip of the Bitaxe, TCA5405, 93C46B, some protection diodes, 1.8 V flash memories.

**Figures that are estimates:** edge times of ESP32-S3, RP2040 and iCE40; capacitance on the die; load steps of several regulators; what JLCPCB does when rings, holes or slots are a little beyond the limit; the field strength (about 10 dB either way).

**Small**
- The picture of a Corne display lies on its side (it can be turned by hand).
- In the browser, two KiCad projects with the same name from different folders share one place.
- After a project is opened again, flashing the same file reads "written by another program".
- With the archive, `exec` does not work on a stock Ubuntu 24.04; with the `.deb` it does.

## Findings on his own boards (nothing was changed on them)

- **Ultisense, do not order:** via of SCL 0.01 mm from the SDA pad of U11, copper at the board edge; charging is off because ILIM is open; direct current through both speakers; charger lights D1 and D2 never light; NFC coil tuned to 15.3 MHz instead of 13.56.
- **Mini-Air, do not order:** C11 is rated 6.3 V and sees 8 V; the clock of the gyro may radiate above the limit (estimate); BOOT does not reach the USB boot loader; a straight ESC cable shorts the battery.
- **Icey:** data lines of the flash are crossed, so it cannot start from flash; 129 open vias in pads; the big capacitors of its AMS1117 regulators are 30 and 53 mm away.

## How to go on

- Rules for whoever works here: `.spike/BRIEF.md`; the contract: `DESIGN.md`; what happened: `.spike/night/notes.md`; hand-over notes: `.spike/{avr,esp32c3,motors}/NEXT.md`, `.spike/{site,online}/README`.
- `main` changes only through `.spike/land.sh BRANCH "what"`. Builds stop by themselves while the laptop is on battery.
- These branches are on main and can go with their worktrees: `app3`, `findings2`, `safe`, `review-base`, `review-all` and all `r-*`. These are old and can go: `app2`, `boards`, `coord`, `engine2`, `gui-with-rp2040`, `picorom`, `rp2040`, `zoo-marlin`, `zoo-try`.
- Virtual machines and downloads for the package tests take 8.6 GB in `.tools/linux/{vm,dl}`; they are fetched again when needed.
