# Plan: what is left

Written Dec 28, 2026, 21:30, when all agents were wrapped up. Nobody works on this project at the moment, and nothing has been published.

**Rule of the owner for all of it:** do not test the same working things again and again. Test what changed, once; one full run at the end, on everything together.

## Where things stand

- **Released to try:** 0.2.0 in `.tools/linux/out` (`.deb` and archive), built from `ddbafeef`. All 149 end-to-end tests passed on `6b9de456`, whose program is the same.
- **Site** for 0.2.0, finished, not published: `.spike/final/round2/site`.
- **Two outside tests:** `.spike/final/round1/REPORT.md` (18 faults, all worked on, on main) and `.spike/final2/REPORT.md` (14 faults; repairs below).
- **Not on main yet:** `app3` (contains `findings2` but for one commit), `findings2` (that one commit), `safe`. All committed, worktrees in `~/coding/boardsim-wt/`.

## Step 1: finish 0.2.1 (one sitting)

1. **Land the app and the findings.** In `boardsim-wt/app3`: `git merge main`, `git merge findings2` (one new commit, `1d8b83eb`), clippy for `control`, `gui`, `boardsim`, `online`, then
   `.spike/land.sh app3 "..."`. This brings:
   - "Is it the layout?" runs until the problems have come again, and gives no all-clear for what did not appear
   - problems leave the list when their cause is gone
   - `serial read` lets go of the port; a flasher gets it even while the console is open
   - USB sockets and four-legged buttons recognised by their pins and nets
   - limits of boardsim are notes, not errors
   - remove button for what was plugged in, every sensor in the list
2. **Land the regulators.** In `boardsim-wt/safe`: `boardsim parts build` first (stm32 is not compiled there), then `cargo test -p control -p review`.
   - `a_missing_capacitor_and_a_chip_that_cannot_start` failed last time, probably only because of the uncompiled model. If it still fails: `Fabric::place_of` and `start_core` in `library/models/stm32/src/machine.rs`.
   - Merge main. Two conflicts with `app3` are known: `crates/board/src/inspect.rs` and `takers.rs`.
   - The new finding about a missing capacitor has to stay open after something is plugged in, and to go when the part is fitted by `value` or `faults`. If it does not stay: `watch(index)` after the report in `look_at_needs`.
   - e2e `nano` failed 1 of 2, from two new, true warnings about its LM1117; the last commit lowers them. Look whether the test or the wording has to change.
   - This brings: 64 library entries that say which capacitors a chip needs, with page and quote; a missing one is an error; the review no longer praises what it did not judge; USB lines without protection; the review knows when a board cannot start.
3. **Look once at three views that nobody has seen:** "N problems until something was changed", "Did not happen in ...", the opened list of limits (`boards/picorom`, tab Problems, then plug in the 5 V supply). If the first is missing: `crates/board/src/over.rs`, `crates/gui/src/tools/problems.rs`.
4. **One full run** on everything together: `.spike/night/strict.sh`. And `tools/test-online.sh` once, with its exit code.
5. **Build 0.2.1:** version and changelog, `tools/release.sh .tools/linux/out`, `tools/test-release.sh` on Ubuntu 24.04 and one system with the archive.
6. **Site, words only** (`tools/build-site.sh words`, the recorded commands anew with `site/tools/record.py`). Claims that were wrong in the second test: the numbers of library entries; "What a regulator asks for stays"; "A USB socket has a cable in it from the start"; "Agent and person can look at the same board" (true after step 1); the example `parts new U3 my-board` (works after step 1); "7.6 MB to load" (only if the server compresses).
7. **The faults of the second test once more**, each once, on 0.2.1, with the shortest ways to repeat them in `.spike/final2/REPORT.md`.

## Step 2: decisions of the owner

- **Licence of boardsim.** None yet; the package says "all rights reserved".
- **His own three boards on the site and in the online version?** Off now (`own_boards` in `site/site.toml`, `crates/online/examples.toml`).
- **The LumenPnP on the site?** Its licence reserves logo and names. Off now.
- **Publish at all, and where?** Before that: the licences of the example programs (`long-clock` contains newlib; the iCEBreaker's `blink_count_shift` states none, so do not pass it on; RAMPS is GPL).

## Step 3: things only he can try

- The app in a real window on his desktop, a real graphics card, the file dialog, sleep and wake with a board plugged in.
- app.betaflight.com with the simulated Mini-Air.
- Firefox, Safari and a phone for the online version. Pop!_OS itself for the package.

## Step 4: later, by worth

**Speed.** Icey with a full design runs at 0.34 of real time, Icepi Zero with HDMI 0.24, designs that use its SDRAM far slower, Corne 0.17, PicoROM while it is read 25 times slower than real. Notes: `.spike/ecp5/tools`, DESIGN.md "How a design in an FPGA is run".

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
- These branches are old and can go: `app2`, `boards`, `coord`, `engine2`, `gui-with-rp2040`, `picorom`, `rp2040`, `zoo-marlin`, `zoo-try`.
- Virtual machines and downloads for the package tests take 8.6 GB in `.tools/linux/{vm,dl}`; they are fetched again when needed.
