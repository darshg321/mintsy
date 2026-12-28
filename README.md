# boardsim

Runs a KiCad board with its real, unmodified firmware, before the board exists. The firmware picks its pins, the
netlist decides what those pins touch, and a chip only hears a signal that really reaches it. Miswire something and
the firmware sees what it would see on the bench.

First board: Mini-Air, an STM32F405 flight controller running Betaflight.

## Use

Reads KiCad projects of version 7 and later by itself; KiCad does not have to be installed. BOARD is a `board.toml`, any file of a
project, or its folder. A project may have only a schematic or only a board.

    cargo build --release -p boardsim          # cargo is in ~/.cargo/bin
    B=target/release/boardsim

    $B run   boards/mini-air/board.toml        # web page on http://127.0.0.1:8420
    $B test  boards/mini-air/board.toml        # what the firmware finds, as a table
    $B check boards/mini-air/board.toml        # netlist, copper and parts, without running firmware
    $B trace boards/mini-air/board.toml --seconds 2 -o out.vcd     # for PulseView or GTKWave
    $B video boards/mini-air/board.toml --png out.png              # what leaves the video transmitter
    $B parts show bmp280                       # a chip, its rules and its datasheet

`--fault` breaks something first and may be repeated: `"swap U2.13 U2.14"`, `"cut U2.1"`, `"short /SCL GND"`,
`"value R23 10k"`, `"remove R19"`, `"move ESC1.M1 J2.4"`. `--cli FILE` applies Betaflight CLI settings after the first
boot. While `run` is active the firmware's USB port is at tcp and ws `localhost:5761`.

### The page

`boardsim run BOARD` prints its address; `boardsim page` opens it without a board, to load one there by its path, from the last ones, or
by dropping its folder. It also answers in the Tailscale network, on a phone as well.

- Point at a pad or a trace: net, voltage, level. Click it: everything on that net, and recording it. Click a part: its state,
  currents, settings, problems and datasheet.
- Press the buttons of the board with the mouse, a finger, or space and enter; "Hold" beside a button keeps it down while you press
  another one. Click switches and plugs. The plug button in the bar puts the USB cable in or pulls it out.
- `/` goes to the search field, which finds parts, nets, pins, problems, settings and every command. Arrow keys, `+`, `-` and `0` move and
  zoom the board, Escape closes what is open.
- What is open and which nets were recorded is kept per board in the browser. A part or net in the address (`#net=/SCL`) can be sent to somebody.

## What it does not tell you

- Signals only: no noise, heat, soldering, signal integrity or regulator stability. Chips draw almost no supply
  current, so voltage sag under load looks better than it is.
- Firmware runs on the STM32F405 only so far. On boards with another microcontroller the other parts still run, and wiring
  and power are checked.
- Nothing has been compared with a real board yet.
- `boardsim check` lists the parts that are simulated with typical figures only, or not at all.

## Work on it

`DESIGN.md` has the structure, the board file format and how to add a part. Tests:

    cargo test --release --workspace --exclude e2e
    cargo test --release -p e2e -- --test-threads=3      # whole Mini-Air with faults, about 2 minutes
