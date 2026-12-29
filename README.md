# boardsim

Runs a KiCad board with its real, unmodified firmware, without the hardware, and shows whether something is wrong with it. The
firmware chooses its pins, the netlist decides what those pins touch, and a chip only hears a signal that really reaches it. The
board counts as fabricated correctly.

It reads projects of KiCad 7 and later by itself; KiCad does not have to be installed.

## Install

On Pop!_OS, Ubuntu 22.04 and later, Mint and Debian 12 and later, for x86_64: double-click the `.deb`, or

    sudo apt install ./boardsim_0.2.1_amd64.deb      # sudo apt remove boardsim

On every other distribution of that age, without root, into `~/.local`:

    tar xf boardsim-0.2.1-linux-x86_64.tar.xz
    boardsim-0.2.1-linux-x86_64/install.sh           # ~/.local/lib/boardsim/install.sh --uninstall

Nothing else is needed: no KiCad, no compiler, no network. A board to try it with comes along: the app offers it, and it lies in
`/usr/lib/boardsim/examples/demo` or `~/.local/lib/boardsim/examples/demo`. The app is in the menu, `board.toml` files open with it, `.kicad_pro` files can
be opened with it, and `boardsim` works on the command line, with completions and `man boardsim`. A new version is installed over the old
one; projects, settings and parts of your own stay. Removing leaves only those: projects where you put them, the rest in
`~/.config/boardsim`, with notes in `~/.local/state/boardsim` and `~/.cache/boardsim` that can be deleted. The program asks nobody for updates and sends nothing anywhere.

From the sources it is `cargo build --release -p boardsim -p gui`, then `target/release/boardsim parts build`, which compiles the models
of parts.

## Start

    boardsim open ~/coding/ultisense           # the app with this board; `boardsim` alone offers the last ones
    boardsim run ~/coding/ultisense --project ~/sim/ultisense   # the same without a window, with a page for the browser

Every board has a project: a folder that you choose, where everything about its simulation is kept by itself: programs, contents of its
memories, what was set, plugged in and broken, recordings and a note about each run. `--project` is needed the first time only; afterwards
the KiCad project, the folder or its name lead there (`boardsim run ultisense`). `--temporary` keeps nothing. The KiCad project is only read.

BOARD is the folder of a KiCad project, one of its files, or a `board.toml`. A bare project has a cable in its USB socket and a battery at
its battery connector. What else is plugged in, and which programs the chips run, stands in a `board.toml` (see `boards/` and
DESIGN.md) or is given while it runs.

## The app

`boardsim` without arguments opens it. Drop the folder of a KiCad project on the window. The first time it asks where the project of this
board should live: one folder, which you choose, keeps what is plugged in, programs, memories, recordings and how you looked at it. The KiCad files are
only read. After that the board is in the list at the start (`Ctrl+O`). "Just look, save nothing" runs a board without any of that.

The board fills the window and is what you use. Everything else is closed until you want it. Who knows KiCad knows most keys.

- Point at a pad or track: net and voltage. Click it to measure or record it; click again for its part. A right click gives what fits.
- Press buttons with the mouse, or the chosen one with `B`. Shift and a click, or `H`, keeps one down while you press another.
  Switches move where you click. The plug beside a name, and `P` for USB, puts a cable in or pulls it out.
- The wheel zooms to the pointer, any button drags, two fingers move. `Home` shows the whole board, `F` turns it over.
- `` ` `` keeps the net under the mouse bright and dims the rest. `Ctrl+L` shows, dims and hides layers, and gives nets a colour.
- `Ctrl+Shift+M` is the ruler, `Space` measures from the point under the mouse, `Ctrl+U` changes between millimetres and mils.
- `Ctrl+1` is the board, `Ctrl+2` its schematic with the voltages at the nets and the currents at the parts, `Ctrl+3` both side by side. What is
  chosen in one is chosen in the other. The list at the left has the sheets, a double click on a box opens its sheet, `Alt+Backspace` goes back.
- "Review" in the dock below judges the layout and marks its places on the board: what matters here, what of the usual advice does not, and
  whether JLCPCB, PCBWay or another maker can make it.
- The copper of the layout is part of the circuit: edges ring, couple and arrive late, supplies sag. "Is it the layout?" over the problems says
  whether one comes from there. "Edges" at a net shows what each pin on it gets, "Radiation" the noise that the board makes, against the limits.
  "Surroundings" has static electricity and a transmitter beside the board. The menu Board switches to ideal wires and back.
- A board that nothing feeds, that has no program, or whose parts the library lacks says so in a line over it, with the way to change that.
- `Ctrl+F` finds parts, nets and pins, `Ctrl+Shift+P` everything that can be done, with its key.
- `F5` runs and pauses, `F8` goes to the next problem, `Escape` closes. A right click on a problem ignores it for this project.
- `Ctrl+B`, `Ctrl+J` and `Ctrl+Alt+B` open the docks at the left, below and at the right. `F1` opens the menu with all of this.
- `Ctrl+,` opens the settings: theme, sizes, mouse, keys, speed, folders. `boardsim config` has the same.

Closing the window switches the board off. While it is open, the commands below and AI agents use the same board. The other way round as well: a board that a terminal or an
agent has switched on is on the start page, and the window shows it live. That one goes on when the window is closed.

## On a command line

    boardsim check BOARD                       # without programs: missing parts, supplies, wiring, copper against schematic
    boardsim test BOARD --seconds 5            # with programs: runs and judges it; exit code 1 if something is wrong
    boardsim review BOARD --maker pcbway       # the layout: can it be made, what matters, which usual advice does not
    boardsim review BOARD --report board.html  # the same as one page

    boardsim load BOARD                        # runs it in the background, for the commands below
    boardsim projects                          # those that are known; `project` new, rename, move, copy, delete
    boardsim program U1 firmware.bin
    boardsim program U1 bootloader.bin partitions.bin 0x10000=app.bin    # several files become one image; or name the build folder
    boardsim findings                          # what is wrong, worst first
    boardsim serial read --until ready
    boardsim press SW2                         # also hold, release, switch
    boardsim unplug J1                         # and plug: cables, batteries, cards
    boardsim measure +3V3                      # a net, a pin (U1.5), or a part (U1) with its power and temperature
    boardsim consumption                       # which parts take the power, how long the battery lasts
    boardsim capture /SCL /SDA --file i2c.vcd  # for PulseView or GTKWave; also scope, screen, sound
    boardsim fault "swap U2.13 U2.14"          # breaks something; `repair` undoes it
    boardsim recordings                        # what was captured, photographed and heard, and the logs of the serial ports
    boardsim reset --as-new                    # as from the factory: memories, settings and faults forgotten
    boardsim stop

`boardsim help` lists all commands, `boardsim help COMMAND` says what one takes. `--json` prints full results. Times are simulated.

A tool of your own, like a flasher, sees the board and no real device: `boardsim exec -- esptool ...` with the running board, which can be
used meanwhile, or `boardsim exec BOARD -- esptool ...` with one that is switched on just for this.

While a board runs, every program on the computer finds its USB devices as if the real board was plugged in: flashers, serial terminals, the
maker's own tool. With the `.deb` this works for whoever sits at the computer; for the archive, and over ssh, an administrator allows it
once, and `boardsim setup usb` prints the commands. Keyboards, mice, disks and network adapters would do something by themselves, so they
wait for `boardsim usb connect`. `usb disconnect` takes the board out, `boardsim config simulation.usb false` ends all of it. When the
computer goes to sleep the devices leave, as if somebody pulled the cable, and come back when it wakes; a program that has the port open
has to open it again.

## The page

For a phone or another computer. `boardsim run BOARD` prints its address; `boardsim page` opens it without a board, to load one there by its path, from the last ones, or
by dropping its folder. It also answers in the Tailscale network, on a phone as well.

There is no password: whoever is in your Tailscale network can use the page. From another computer or a phone a board can be loaded by
its path, used and measured, but not `exec`, `program`, `usb connect`, dropping a board, or files of the computer (`crates/app/src/callers.rs`).
`--listen 127.0.0.1` keeps the page to this computer.

- Point at a pad or a trace: net, voltage, level. Click it: everything on that net, and recording it. Click a part: its state,
  currents, settings, problems and datasheet.
- Press the buttons of the board with the mouse, a finger, or space and enter; "Hold" beside a button keeps it down while you press
  another one. Click switches and plugs. The plug button in the bar puts the USB cable in or pulls it out.
- `/` goes to the search field, which finds parts, nets, pins, problems, settings and every command. Arrow keys, `+`, `-` and `0` move and
  zoom the board, Escape closes what is open.
- What is open and which nets were recorded is kept per board in the browser. A part or net in the address (`#net=/SCL`) can be sent to somebody.

## In a browser, without installing

    rustup target add wasm32-unknown-unknown   # once; also wasm-bindgen, see the script
    tools/build-online.sh                      # makes target/online, a folder for any web server
    python3 -m http.server -d target/online -b 127.0.0.1

The app itself, computed in the browser of whoever opens it: nothing is sent anywhere. Drop the folder of a KiCad project on it or open an example; `#example=demo` in the address opens that one.
Projects are kept by the browser. Download one from the menu, and `boardsim open` takes it once it is unpacked; dropped on the page, the zip file is a project there again. What it cannot do: give a board's USB
to other programs, run your tools (`exec`), work for AI agents, and use models with code of your own. Which boards come with it stands in `crates/online/examples.toml`.

## For AI agents

The same commands are tools of an MCP server on standard input and output. For Claude Code:

    claude mcp add boardsim -- /path/to/boardsim mcp

or in the configuration of any other client:

    { "mcpServers": { "boardsim": { "command": "/path/to/boardsim", "args": ["mcp"] } } }

Start with `load`. It says what is simulated, what the library lacks, what is wrong, and under `next` what the board still needs. Then
`program`, `run`, `findings`, `measure`, `serial_read`, `press` and so on. Answers are short, `full` gives everything, and errors say
what to do. A finding says that something is wrong with a part or net and shows the evidence; the cause is for the agent to find.

## What it does not tell you

- No noise and no radio; no transistor from the inside. Temperatures are estimates, good to a factor of two.
- What a chip itself takes from its supply is not known for most parts; `consumption` names them.
- Processors so far: STM32F1 and F4 (F103, F401, F405, F407, F411, F427, F429, F446), ESP32-S3, ESP32-C3, RP2040, AVR (ATmega168P, 328, 328P, 1284P, 2560, 32U4, 16U2, 32U2, ATtiny85), and the
  FPGAs iCE40 and ECP5. On other boards everything else is still simulated and checked.
- `boardsim parts missing BOARD` lists what the library does not have, or knows only roughly.
- Not every board keeps real time: two busy processors or a large FPGA design are several times slower. `site/tools/pace.py` measures it, `site/data/pace.json` has the figures.
- Compared with a real board so far: Icey, against the notes in its project. The other boards only against datasheets and firmware.

## Work on it

DESIGN.md has the structure, the board file format and how to add a part.

    tools/package.sh FOLDER                    # the program with its library in a folder that can be moved anywhere
    tools/release.sh FOLDER                    # the .deb and the archive, built in a closed-off Ubuntu 22.04 (bwrap, no root)
    tools/test-release.sh FOLDER               # installs, uses and removes them on five clean systems in virtual machines

The version stands in `Cargo.toml`, what is new in `tools/linux/changelog`. Tests:

    cargo test --workspace --exclude e2e
    cargo test -p e2e --profile fast --test smoke             # one look at every board, a few seconds
    cargo test -p e2e --profile fast -- --test-threads=2      # whole boards, about 6 minutes; needs their projects

Tests of whole boards skip themselves when a project, a firmware build or a tool is not on the computer. With `BOARDSIM_E2E=all` in
the environment that is a failure.

The site is in `site/`: words in `pages/` and `docs/`, the rest is made. `tools/build-site.sh` makes all of it anew into `target/site`, which
any server can serve from any folder; `tools/build-site.sh words` only the pages. `site/tools/record.py` fetches the help of all commands,
terminal output, signals and a review from the program, `site/tools/media.py` takes the pictures and clips with the app itself (`film`, an
example of the crate `gui`), `site/tools/check.py` looks for dead links, commands that do not exist, bad contrast and pages that do not fit, and
starts the live board; `site/tools/look.py FOLDER` takes pictures of the pages. The last two need `.tools/web/chrome-headless-shell-linux64`.
What is shown or held back stands in `site/site.toml`.
