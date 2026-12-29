# BoardSim design

Simulates a KiCad board running its real, unmodified firmware. Signals only: DC voltages, logic levels,
buses. No inductance, no transients, no EMI.

```
KiCad project --(kicad)--> BoardSpec --(board + parts)--> Fabric: nets, pins, voltages, buses, findings
                                                              ^ pins
firmware .hex --------------(stm32)----> Soc: peripherals
                                                              ^ Bus trait
                                         (cortexm)--> Cpu: ARMv7-M or ARMv6-M interpreter
browser, Betaflight app <--(app)--> CLI, web UI, video, USB over TCP/WebSocket
```

One process, one thread for the simulation. Rust only, no C or Python dependencies at run time, and no KiCad.

## Rules

- **Wiring is never assumed.** No code may say "the gyro is on SPI1". The firmware chooses pins through
  MODER/AFR, the netlist decides what those pins touch, and the fabric decides who hears a byte.
- **Strict Rust.** `unsafe` is denied (but for the crate `linux`, see "Computers"), clippy `all` is denied, no `unwrap` outside tests, no panics on bad
  firmware behaviour or bad boards: report a `Finding` or return an error.
- **Speed.** Target: Betaflight at 0.5x real time or better in release. No allocation, hashing or string work
  per instruction, per bus byte or per pin edge. Precompute at start, index with ids.
- **Models come from datasheets**, cross-checked against the Betaflight driver that talks to them. Do not copy
  ArduPilot code (GPL); reading it to learn behaviour is fine. Mini-Air datasheets are in
  `~/coding/mini-air/PCB/datasheets/`.
- Comments say why, and cite the datasheet section for magic numbers. Keep files under ~800 lines.
- Virtual time only. Results must be deterministic: no wall clock, no hash iteration order, seeded noise.

## Crates and owners

| Crate | Contents |
|---|---|
| `board` | `BoardSpec`, `Fabric`, `Part`/`SpiTarget`/`I2cTarget` traits, solver, signal paths, trace, findings |
| `parts` | chip models, passives, power parts, plug-in modules; `pub fn model(&PartSpec) -> Option<Box<dyn Part>>` |
| `library` | the parts library: format, checks and search of the entries in `library/`, model table |
| `kicad` | netlist import, part identification by the library, harness, fault injection |
| `cortexm` | CPU, NVIC, SysTick, SCB, DWT, FPU; in `library/cores`, for every chip with such a core |
| `stm32` | a module, `library/models/stm32`: peripherals of all STM32 families, `Chip` (the description in the library entry), `Soc` (implements `Bus`), `Stm32` (implements `Processor`), firmware loader |
| `review` | judges the layout: limits of makers (`library/makers`), rules by area, common advice |
| `physics` | what the copper does: resistance, heat, impedance, coupling, supplies over frequency and time, radiation; numbers with range, source and limits, no advice |
| `host` | files, time and threads of the computer, or what a browser has instead |
| `online` | the app as a page: the simulation in a worker, storage, examples |
| `msp` | MSP and CLI client for Betaflight over a byte stream |
| `app` | the `boardsim` binary |
| `gui` | the desktop app `boardsim-gui` |

## cortexm

```rust
impl Memory {            // regions; index lookups must be cheap (no search on the hot path)
    pub fn new(regions: Vec<Region>) -> Self;
    pub fn set_alias(&mut self, target: u32);              // what appears at 0x0000_0000 (boot mode)
    pub fn read(&self, address: u32, out: &mut [u8]) -> Result<(), BusError>;
    pub fn write(&mut self, address: u32, data: &[u8]) -> Result<(), BusError>;  // ignores `writable`; drops stale decoded code
    pub fn read_u32 / read_u16 / read_u8 / write_u32 / write_u16 / write_u8;     // same rules, fast
}
pub enum Stop { Deadline, ResetRequested, Lockup { pc: u32, reason: String }, Breakpoint { pc: u32 } }
impl Cpu {
    pub fn new() -> Self;
    pub fn reset(&mut self, mem: &Memory);                 // SP and PC from address 0 (through the alias); keeps cycle count
    pub fn run<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, until: Cycles) -> Stop;
    pub fn cycles(&self) -> Cycles;
    pub fn pc(&self) -> u32;  pub fn reg(&self, n: usize) -> u32;
    pub fn instructions(&self) -> u64;
    pub fn set_breakpoint(&mut self, pc: u32, on: bool);   // debugging; free when unused
}
```

`run` calls `bus.tick` at `bus.deadline()`, takes interrupts, and jumps time forward on WFI/WFE.
Private peripherals (0xE000_0000..0xE010_0000) are handled inside the crate and never reach `Bus`.

Programs wait most of the time. A loop that comes back to the same registers and memory without having changed anything is watched
(`cortexm/src/idle.rs`), and its further rounds are added up without being executed, up to the next event. The bus takes part: it says which registers
only an event changes (`Bus::steady`) and whether anything happened during the round (`Bus::came_round`); `Memory` counts what others than the CPU
write. When in doubt the round is executed. The result is the same to the cycle, which the tests compare.

## stm32

```rust
impl Chip { pub fn new(params: &Map<String, Value>) -> Result<Self, String>; }        // [params.chip] of the library entry
impl<A: Arch> Stm32<A> {                                                              // implements board::Processor
    pub fn new(chip: Chip, board: &mut Box<Fabric>, part: PartId, firmware: Option<&Firmware>) -> Result<Self, String>;
    pub fn cpu(&self) -> &Cpu<A>;
}
impl Firmware { pub fn load(path: &Path) -> Result<Self, String>; }                   // .hex, .bin, .elf, .bbf
```

**A chip is data.** Its entry, `library/mcu/stm32*/part.toml`, one for each die, says which unit lies at which address with which clock gate,
interrupts and DMA requests, what every pad can carry, the memories, the pads of every package, and the limits of the datasheet. The code
holds what a family has in common. A unit whose kind of registers has no model is named in a finding when the firmware uses it.

- `tools/stm32/describe.py` writes `[params.chip]` and the packages from the chip files of `stm32-data-generated` (Embassy, MIT or Apache-2.0) and
  ST's CMSIS header. Above the line it writes stands what a person has looked up. `tests/description.rs` and `tests/f1.rs` compare the result with tables
  typed from the manuals.
- **A new chip of a known family** needs no code: run the program, write the head of the entry, run a real firmware (`cargo run --profile fast -p e2e
  --example chip -- ENTRY FIRMWARE [LINE...]` puts it on a bare chip and talks to it over USB).
- **A new family** needs its clock tree (`rcc`), its flash, and whatever register layouts no other family has; the kinds in `chip::unit` lead there.
  F4 is the plain case. The F1 has other pads (`pads_f1`: no function numbers, `AFIO_MAPR` instead), DMA channels (`channels`, on top of the engine of the
  streams), flash pages, a seconds counter, and a USB controller with packet memory (`usb_device`).
- An image linked behind a bootloader that is not there starts at its own vector table, with a note. Raw images say where they belong by their handlers.

- `Soc` holds the `Fabric` while the chip has its turn. GPIO is the only thing that drives MCU pins; peripherals ask GPIO which pad
  carries e.g. SPI1_SCK right now and pass that `PinId` (or `None`) to the fabric.
- VDD out of range or NRST low holds the CPU in reset. BOOT0 and PB2 (BOOT1) are sampled at reset and pick
  flash, system ROM or SRAM at address 0. Booting anything but flash is reported as a finding and stops the CPU.
- HSE runs only if `fabric.crystal_hz(PH0)` finds a crystal. A crystal different from what the firmware
  assumes gives wrong clocks, as in reality.
- Backup registers and RCC_CSR reset flags survive a software reset (Betaflight reboots forever otherwise).
- DMA streams choose requests by CHSEL using the reference manual tables, not per-board wiring.
- Timer-paced DMA to GPIO BSRR (bitbang DShot) is one `Wave`, not one event per edge; timer-paced DMA from
  GPIO IDR (telemetry capture) uses `fabric.sample`.

### The RP2040: two cores and state machines that never rest

Programs for this chip keep both cores and the PIO busy all the time, most of it with waiting. What changes nothing is not executed; the result is the
same to the nanosecond, which `chip_tests.rs` and `pio_tests.rs` compare with a chip that has no shortcuts.

- **A state machine** whose loop comes back to the same registers without an effect is `Parked`: it has no events until pins, flags, its FIFOs, a pin
  that it writes to or a register changes. Then `Pio::rouse` brings it to where it would be. A counter in such a loop only counts on.
- **A core** in a loop of up to some hundred instructions is watched (`cortexm/src/idle.rs`). A round may use the bus if `Bus::came_round` says that it left it as it
  was: a lock taken and given back, a division, the same word into a FIFO that a state machine takes out again, a flash asked whether it is still busy (`rounds.rs`).
  The flash itself says that its answer stays (`SpiTarget::is_same_again`). Questions that were left out are not on the wires, so the spectrum misses them; while
  somebody records or follows the clock, none is left out.
- **Two busy cores** keep the order of time on the bus, and only there. The core on the bench runs on in its memory until it needs the bus
  (`Bus::held_from`, `Stop::Held`), at most 100 cycles ahead, or the cores would take turns with every access.
- An event belongs into the calendar (`Soc::set_due`) only if somebody hears it: a PWM whose pads show the average has none.

### Crate `otg` (USB owner)

The USB controller of Synopsys that the STM32F405 (`OTG_FS`) and the ESP32-S3 (USB OTG) share: registers (`device.rs`) and bus (`wire.rs`);
`otg::Chip` says how it was built into each. There is no computer in it: the chip shows its port (`Port`, which the controllers of other makers
use too) as a `UsbFunction`, and whoever is the
computer (`usb::Computer`, `exec`, the kernel) enumerates what the firmware describes. The wire does what none of them can say:
it resets the bus, asks for the size of endpoint 0, resets again and sets the address, as Linux and Windows do, when the first question
comes. A packet moves when the computer looks and the endpoint is ready, as long as the bus had time for it (19 full packets a frame).
The chip around it decides whether D+ and D- reach a computer (`set_cable`) and does what `pulls_up` says to the pad.

```rust
impl Otg {
    pub fn new(chip: &'static Chip) -> Self;
    pub fn reset(&mut self);
    pub fn read(&mut self, offset: u32, now: Ns) -> u32;       // word access
    pub fn write(&mut self, offset: u32, value: u32, now: Ns);
    pub fn next_event(&self) -> Option<Ns>;
    pub fn tick(&mut self, now: Ns);
    pub fn irq(&self) -> bool;                                 // level of the interrupt
    pub fn set_cable(&mut self, connected: bool);              // D+/D- reach a UsbHost
    pub fn at(&mut self, now: Ns) -> &mut dyn UsbFunction;     // the port for a computer that looks at this time
    pub fn is_configured(&self) -> bool;
}
```

## board additions the other crates rely on

```rust
fabric.crystal_hz(pin) -> Option<f64>      // also ctx.crystal_hz(pin)
fabric.set_trace(on: bool); fabric.take_trace() -> Vec<TraceEvent>
enum TraceEvent {                          // names are ids; resolve with fabric.net_name / part_name
    Level { ns, net: NetId, level }, Spi { ns, part: PartId, mosi: u8, miso: u8 },
    I2c { ns, part: Option<PartId>, kind, byte }, Serial { ns, net: NetId, byte: SerialByte }, Wave { ns, net: NetId, wave: Rc<Wave> },
    Clock { ns, net: NetId, clock: Option<Clock> },
}
```

## Models, pins and params

Pin role names are the contract between `kicad` (assigns them) and `parts` (looks them up). Several pads may
share a name.

| Model | Pins | Params |
|---|---|---|
| `STM32` | `PA0`..`PK15`, `VREF+`, `BOOT0`, `NRST`, `VBAT`, `VDD`, `VDDA`, `VSS`, `VSSA`, `VCAP_1`, `VCAP_2` | |
| `ESP32S3` | module: `3V3` `GND` `EN` `GPIO0`..`GPIO48` (`TXD0` is `GPIO43`, `RXD0` `GPIO44`); bare chip: `VDD3P3` `VDD3P3_RTC` `VDD3P3_CPU` `VDDA` `VDD_SPI` `XTAL_P` `XTAL_N` `LNA_IN` too | `flash_mb`, `psram_mb`, `psram_lines` (4 or 8), `mac`, `seed` |
| `ESP32C3` | module: `3V3` `GND` `EN` `GPIO0`..`GPIO21` (`TXD0` is `GPIO21`, `RXD0` `GPIO20`); bare chip: `VDD3P3` `VDD3P3_RTC` `VDD3P3_CPU` `VDDA` `VDD_SPI` `XTAL_P` `XTAL_N` | as `ESP32S3`, without PSRAM |
| `RP2040` | `GPIO0`..`GPIO29`, `QSPI_SS` `QSPI_SCLK` `QSPI_SD0`..`QSPI_SD3`, `USB_DP` `USB_DM`, `XIN` `XOUT`, `RUN` `TESTEN` `SWCLK` `SWDIO`, `IOVDD` `DVDD` `USB_VDD` `ADC_AVDD` `VREG_VIN` `VREG_VOUT` `GND` | `flash_kb` for a module with its flash inside, `run_ma`, `sleep_ma`, `dormant_ma`, `seed` |
| `Ws2812` | `VDD` `GND` `DIN` `DOUT` | `count` LEDs in the part, `supply`, `high_ns`, `reset_us`, `high_share` |
| `Tft` | `VDD` `GND` `SCK` `SDI` `SDO` `CS` `DC` `RES`, `LEDA` `LEDK` (the LEDs behind the glass) or `BL` (a module's switch) | `memory` and `glass` ([columns, rows]), `offset` of the glass in the memory, `normally_dark` (IPS: right colours only with the inversion), `blue_first`, `frame_hz`, `identity`, `light_volts` `light_ohms` `light_amps` |
| `SpiNand` | `VDD` `GND` `SCK` `SDI` `SDO` `CS` `WP` `HOLD` | `page_bytes` `spare_bytes` `pages_per_block` `blocks`, `id`, times in `_us`, `programs_per_page`; `image` and the setting `save` as with a card |
| `AnalogSwitch` | `VCC` `GND`, any of `COM` `COM1`..`COM4`, `Y0`..`Y15`, `1Y0`..`4Y0`, `S0`..`S3`, `EN` `EN1`..`EN4` | `groups` = [{ common, channels, selects (lowest bit first), enable }], `ohms`, `supply`, `input_levels`, `enabled_high` |
| `ICE40` | `VCC` `VCCIO_0`..`VCCIO_3` `SPI_VCC` `VCCPLL0` `VCCPLL1` `VPP_2V5` `VPP_FAST` `GND` `GNDPLL0` `GNDPLL1` `CDONE` `CRESET` `NC`; I/O pads are called after the pad number, as in a `.pcf` file | `die` and `package` as in the chip database, `hfosc_hz`, `lfosc_hz`, figures of the entry |
| `ICM42688P` | `VDD` `VDDIO` `GND` `CS` `SCLK` `SDI` `SDO` `INT1` `INT2` `RESV` | |
| `BMP280` | `VDD` `VDDIO` `GND` `CSB` `SCK` `SDI` `SDO` | |
| `W25Q128` | `VCC` `GND` `CS` `CLK` `DI` `DO` `WP` `HOLD` | |
| `AT7456E` | `DVDD` `AVDD` `PVDD` `DGND` `AGND` `PGND` `CS` `SCLK` `SDIN` `SDOUT` `RESET` `VIN` `VOUT` `SAG` `LOS` `VSYNC` `HSYNC` `SYNC_IN` `CLKIN` `XFB` `CLKOUT` `EP` `NC` | |
| `MAX3421E` | `VCC` `VL` `GND` `SS` `SCLK` `MOSI` `MISO` `INT` `RES` `DP` `DM` `VBCOMP` `XI` `XO` `GPIN0`.. `GPOUT0`.. `GPX` | |
| `UsbSerial` (UART bridges, CP2102, CH340..) | `VCC` `VCCIO` `VREGIN` `VREGOUT` `V3` `VBUS` `GND` `DP` `DM` `OSCI` `OSCO` `RESET` `TXD_A` `RXD_A` `RTS_A` `CTS_A` `DTR_A` .. `_B` | `rails`, `usb_id`, `product`, `regulator_input`, `regulator_volts`, `crystal_hz`, `pin_volts_max`, `pull_up_ohms`, `buffers`, `vbus_volts` (at `VBUS`, from which it takes itself for plugged in) |
| `Ftdi` (real USB side: UART, bit-bang, MPSSE) | supplies as `UsbSerial` and `VCORE` `VPHY` `VPLL` `REF` `PWREN` `SUSPEND`; channels by bus: `ADBUS0`..`7` `ACBUS0`..`7` `BDBUS0` .. `DDBUS7`, or `DBUS0`..`7` `CBUS0`..`4` | as `UsbSerial` and `buses`, `release`, `packet`, `fifo_bytes`, `mpsse_channels`, `control_bus`, `drive_zero` |
| `Ldo` | `IN` `OUT` `EN` `GND` `PG` `FB` `NC` | `volts` (the highest output, if `vref` at `FB` sets it), `dropout` at `dropout_amps` (less current needs less, in proportion; without a current it counts at any) or `dropout_points` ([[A, V], ...], for bipolar ones), `vin_min`, `vin_max`, `vin_abs` and `en_abs` (volts that destroy the pin), `amps_max`, `enable_volts` / `disable_volts` (on for sure from, off for sure up to), `en_float` (state of an open enable pin), `discharge_ohms`, `quiescent_ua` |
| `Buck` | `VIN` `VOUT` `SW` `FB` `EN` `GND` `DNC` | `vref`, `vin_min` (starts there), `uvlo_hysteresis`, `vin_rated` (asked for), `vin_max`, `vin_abs`, `en_abs`, `fb_abs`, `ratio_min` (Vin/Vout), `duty_max`, `efficiency`, `quiescent_ua`, enable as the `Ldo`, `en_low` |
| `Resistor` / `Capacitor` | `1` `2` | `ohms` / `farads`, `volts_max`. From 1 nF on (`board::CHARGES_FROM`) a capacitor from a signal wire to ground or a supply keeps its voltage and moves it with R x C of what is on the wire (`crates/board/src/charge.rs`): reset pins rise slowly, a wire that is let go stays. It never jumps and never leaves the circuit; a supply without a source is not lifted by it. A driver below 100 ohms takes it along at once; wires that a regulator feeds are left alone |
| `Ferrite` | `1` `2` | `ohms` (treat as a small resistor) |
| `Diode` / `Led` | `A` `K` | `vf`, `amps_max` / `vf`, `color` |
| `PMosfet` / `NMosfet` | `G` `S` `D` | `vgs_th`, `rds_on`, `vgs_max` |
| `Switch` | `1` `2` (pads of one pole share a name) | `closed` |
| `Crystal` | `OSC1` `OSC2` `GND` | `hz` |
| `Oscillator` (clock module) | `VDD` `GND` `OUT` `OE` `NC` | `hz`, `start_ms`, `vin_min`, `vin_max` |
| `ResistorPack` | `1.1` `1.2` `2.1` `2.2` ..: the ends of each resistor; `COM` for a common end | `ohms` |
| `UsbConnector` | `VBUS` `DP` `DM` `CC1` `CC2` `GND` `SBU1` `SBU2` `SHIELD` | |
| `Connector` / `TestPoint` | pad numbers | |
| `Logic` | names of its function tables: `1A`, `QH`, `SRCLK`; `VCC` or `VCCA` `VCCB`, `GND` | from entry and family: `cells`, `supply`, `levels`, `ohms` |
| `BuckSw` (buck without an output pin) | `VIN` `SW` `FB` `EN` `GND` `BST` `NC` | as `Buck` |
| `LoadSwitch` | `IN` `OUT` `EN` `GND` `FAULT` `NC` | `rds_on`, `amps_max`, `volts_min` (lockout), `volts_max`, `volts_abs` (destroys it), `enable_volts`, `active_low`, `discharge` |
| `Supervisor` | `VDD` `GND` `RESET` `MR` `NC` | `volts`, `hysteresis`, `delay_ms`, `volts_abs`, `active_high`, `open_drain` |
| `OpAmp` / `Comparator` | `V+` `V-` `1IN+` `1IN-` `1OUT` .. `4OUT` | `volts_min`, `volts_max`, `drop_high`, `drop_low`, `headroom` / `open_drain`, `ohms` |
| `Npn` / `Pnp` | `B` `C` `E` | `gain`, `vbe`, `ohms_on`, `amps_max` |
| `DiodeArray` (pairs, clamps, RGB LEDs) | `A` `K` `COM` `A1` `K2` `R` `G` `B` `IO1` .. | `junctions`, or `volts` / `standoff` / `zener` |
| `Thermistor` / `Potentiometer` | `1` `2` / `1` `W` `3` | `ohms`, `beta`, `temperature_c` / `ohms`, `position` |
| `Selector` (change-over switch) | `COM` `T1` .. `T12` | `position`, 0 = none |
| `Encoder` (rotary encoder) | `A` `B` `C` | setting `position`, clicks to the right |
| `Relay` | `COIL1` `COIL2` `COM` `NO` `NC` | `coil` (volts), `watts`, `pull_in`, `drop_out` |
| `Unmodelled` | pad numbers | |

Plug-ins (`external: true`), wired by the harness file:

| Model | Pins | Params |
|---|---|---|
| `Battery` | `POS` `NEG` | `volts`, `ohms` |
| `Supply` (adapter, bench supply) | `POS` `NEG` | `[volts]`, `[amps_max]`: above it the supply switches off and tries again; `[connected]` |
| `UsbHost` | `VBUS` `DP` `DM` `CC` `GND` | `volts` |
| `Esc4in1` | `VBAT` `GND` `M1`..`M4` `CURR` | `pole_pairs`, `kv`, `amps_scale` |
| `CrsfReceiver` | `VCC` `GND` `TX` `RX` | |
| `GpsUblox` | `VCC` `GND` `TX` `RX` | `lat`, `lon`, `sats` |
| `Qmc5883l` | `VCC` `GND` `SCL` `SDA` | |
| `AnalogCamera` | `VCC` `GND` `VIDEO` `OSD` | `pal` |
| `VtxTramp` | `VCC` `GND` `VIDEO` `DATA` | |

Farad, ohm and hertz params are plain numbers in base units.

Supplies, sound, cards and USB devices. *Plug* marks a plug-in module, `[key]` a setting that can be changed while running:

| Model | Pins | Params |
|---|---|---|
| `Boost` | `VIN` `SW` `VOUT` `FB` `EN` `GND` `NC`; without `VOUT` the diode at `SW` leads to the output | `vref` or `volts`, `vin_min`, `vin_stop`, `vin_max`, `vin_abs`, `out_max`, `out_abs`, `switch_amps`, `short_amps`, `pass_through`, `pass_ohms`, `efficiency` |
| `PowerPathCharger` | `IN` `OUT` `BAT` `GND` `TS` `CE` `EN1` `EN2` `ILIM` `ISET` `ITERM` `TMR` `TD` `SYSOFF` `PGOOD` `CHG` | figures of the BQ2407x entry |
| `SdCard` (plug) | `VDD` `GND` `CLK` `CMD` `DAT0`..`DAT3`; SPI mode: `CMD` is DI, `DAT0` DO, `DAT3` CS | `folder` or `image`, `size_mb`, `sdsc`, `serial`, `start_us`, `read_us`, `write_us`, `[connected]`, `[save]` (image file to write) |
| `UsbKeyboard` / `UsbMouse` / `UsbStick` (plugs) | `VBUS` `GND` `DP` `DM` `CC` | `low_speed`; `[type]` `[keys]` / `[move]` `[wheel]` `[buttons]` / `folder` or `image`, `size_mb`, `[save]`; `[connected]` |
| `LinearCharger` | `VCC` `BAT` `GND` `PROG` `CE` `TEMP` `CHRG` `STDBY` | figures of the TP4056 entry; `three_state` for one status pin that also drives high |
| `PtcFuse` | `1` `2` | `hold_amps`, `trip_amps`, `ohms_range`, `test_amps`, `test_seconds`, `volts_max`, `tripped_watts` |
| `LiPo` (plug) | `POS` `NEG` `NTC` | `[level]` in percent, `[capacity_mah]`, `[speed]` (hours of battery life per hour), `[temperature_c]`, `[connected]`, `ohms`, `amps_max`, `protected` |
| `I2sDac` | `AVDD` `DVDD` `CPVDD` `AGND` `DGND` `CPGND` `BCK` `LRCK` `DIN` `SCK` `FMT` `FLT` `DEMP` `XSMT` `OUTL` `OUTR` `LDOO` `VNEG` `CAPP` `CAPM` | figures of the PCM510xA entry |
| `I2sAmp` | `VDD` `GND` `BCLK` `LRCLK` `DIN` `SD_MODE` `GAIN_SLOT` `OUTP` `OUTN` `NC` `EP` | figures of the MAX98357 entry, `left_justified` |
| `SpeakerAmp` | `VDD` `PVDD` `GND` `PGND` `1IN+` `1IN-` `1OUT+` `1OUT-` `2IN+` .. `2OUT-` `SHDN` `MUTE` `VREF` | `gain` (volts per volt, both outputs together), `input_ohms`, `rest_share`, `rds_on`, `enable_pull_up`, `start_us` |
| `PdmMic` / `I2sMic` | `VDD` `GND` `CLK` `DATA` `LR` / `VDD` `GND` `SCK` `WS` `SD` `LR` | `[sound_db]` (dB SPL, 0 = silence), `[tone_hz]`, `[sound_file]` (a WAV file instead of the tone), `[noise]` |
| `Speaker` | `1` `2` | `ohms`, `watts`, `[connected]` |
| `VgaMonitor` (plug) | `RED` `GREEN` `BLUE` `HSYNC` `VSYNC` `GND` | `line_khz`, `frame_hz`: ranges it takes, `[low, high]`; the picture is its `screen`, what it measures is in `describe` |

Sensors, displays, expanders and memories on I2C and SPI (`crates/parts/src/bus_chips`, `crates/library/src/bus_chips.rs`).
`SCL` and `SDA` are also the clock and data input of SPI on chips that have both. Their figures are those of the entries:

| Model | Pins |
|---|---|
| `SHT4x` | `VDD` `GND` `SCL` `SDA` `EP` |
| `SGP4x` | `VDD` `VDDH` `GND` `SCL` `SDA` `NC` |
| `QMC6309` | `VDD` `GND` `SCL` `SDA` |
| `TCS34xx` | `VDD` `GND` `SCL` `SDA` `INT` `NC` |
| `TMP117` | `VDD` `GND` `SCL` `SDA` `ALERT` `ADD0` `EP` |
| `ST25DVxxKC` | `VDD` `GND` `SCL` `SDA` `GPO` `V_EH` `AC0` `AC1` `EP` |
| `ICM456xx` | `VDD` `VDDIO` `GND` `CS` `SCL` `SDA` `SDO` `INT1` `INT2` `RESV` |
| `MCP23xxx` | `VDD` `GND` `SCL` `SDA` `SDO` `CS` `A0`..`A2` `RESET` `INTA` `INTB` `GPA0`..`GPB7`; the small ones have `GPA` and `INTA` |
| `SSD1306` | `VDD` `GND` `SCL` `SDA` `CS` `DC` `RES` `BS0`..`BS2`, `VPANEL` (the pin VCC) `VBAT` `VCOMH` `IREF` `C1P`..; param `height` 64 or 32 |

Motors, heat and what else sits on their boards (`library/models/stepper_driver`, `stepper_motor`, `heaters`, `rs485`, `i2c_switch`, `buzzer`). *Plug* and `[key]` as above:

| Model | Pins | Params |
|---|---|---|
| `TMC22xx` | `VS` `VCC_IO` `GND` `STEP` `DIR` `ENN` `MS1` `MS2` `PDN_UART` `SPREAD` `STDBY` `VREF` `DIAG` `INDEX` `CLK` `5VOUT` `CPO` `CPI` `VCP` `OA1` `OA2` `OB1` `OB2` `BRA` `BRB` | figures of the entry; `microsteps` by MS2 and MS1, `version`, `ioin` (pins by bit of that register), `stallguard`, `addressed` |
| `StepDriver` (A4988, DRV8825) | `VM` `VDD` `GND` `STEP` `DIR` `ENABLE` `MS1`..`MS3` `RESET` `SLEEP` `VREF` `VREF2` `SENSE1` `SENSE2` `OUT1A` `OUT1B` `OUT2A` `OUT2B` `FAULT` `HOME` | figures of the entry; `microsteps` by MS3, MS2 and MS1, `reference_gain`: amperes are the voltage at `VREF` divided by this and by the sense resistor |
| `StepperMotor` (plug) | `A1` `A2` `B1` `B2`; with an axis `MIN1` `MIN2` `MAX1` `MAX2`, the contacts of its end switches | `amps`, `ohms`, `henry`, `holding_nm`, `rotor_gcm2`, `step_degrees`, `friction_nm`; the axis: `mm_per_turn`, `length_mm`, `at_mm`, `load_kg`, `reversed`, `switch_opens`; `[blocked]`, `[load_n]` or `[load_nm]`, `[position_mm]` |
| `HotEnd`, `HeatedBed` (plugs) | `HEAT1` `HEAT2` `SENSE1` `SENSE2`, `FAN+` `FAN-` | `watts` at `volts`, `joules_per_k`, `watts_per_k`, `fan_watts_per_k`, `lag_s`, `celsius_max`, `sensor_table` or `sensor_ohms` and `sensor_beta`; `[temperature_c]`, `[air_c]`, `[heater_connected]`, `[sensor_connected]` |
| `Rs485` | `VCC` `GND` `DI` `DE` `RO` `RE` `A` `B`, full duplex `Y` `Z` | `supply`, `threshold`, `driver_ohms`, `input_ohms` |
| `I2cSwitch` | `VCC` `GND` `SCL` `SDA` `A0`..`A2` `RESET` `INT`, for each channel `SC0` `SD0` `INT0` | `address`, `ohms`, `pass_share` |
| `Buzzer` | `PLUS` `MINUS` | `volts`, `ohms`, `active` with a tone of its own at `hz` |
| `Fan` (plug) | `PLUS` `MINUS` `TACHO` | `volts`, `amps`, `rpm`; `[blocked]` |

A driver knows nothing of the motor and the motor nothing of the driver: one pushes a current, as an average over the switching, the other is two branches
that push back with resistance, magnet and inductance. So a coil that is open, turned round, swapped or shorted needs no case of its own. Steps come at tens of
kilohertz and only count up a number; the currents follow when the field has turned by a 32nd of its circle, at most every 0.1 ms, and the motor looks at them as often.
A pin of an electrical part that only its level matters for says so with `ctx.logic_only`, so that a fast signal does not wake `settle`.

A chip there is a `Device` in `shell.rs`: it says what its registers or commands do, and the shell handles supplies, levels,
start-up time, address pins and both buses.

**Settings of sensors** have the same names on every chip: `temperature_c`, `humidity_rh`, `pressure_pa`, `altitude_m`,
`light_lux` with `light_color` (`[red, green, blue]` shares) and `ir_uw_cm2`, `field_ut` (`[x, y, z]`) or `heading` (degrees),
`accel_g`, `gyro_dps`, `voc_ppb`, `nox_ppb`, and `noise` (`true` or a factor on the datasheet's figure; off by default). An NFC tag
has `phone` (`true` while one lies on the antenna), `phone_writes` (a web address), `phone_sends` (bytes for the mailbox) and
`phone_receives`; its `describe` shows the records under `ndef`, and under `phone` what that phone sees.

## Parts library

Everything known about a part is one folder, `library/<category>/<id>/`, with a `part.toml`: how to recognise it, its pads, its
datasheet and the figures taken from it, how far to trust it, and which model simulates it. Tests and notes lie beside it. Entries
are read from disk when a board is loaded, from these folders, where a later one adds parts or replaces the entry of the same name:

1. `library/` of the program: beside the program or above it, in `share/boardsim/`, or in `$BOARDSIM_HOME`,
2. `~/.config/boardsim/library`, for a user's own parts,
3. every folder in `$BOARDSIM_LIBRARY`,
4. `library/` next to the `board.toml` or the project.

All entries together would take most of the time that loading takes. So what is needed to list them and to recognise a part (`Head`)
is kept in an index, `.index.json` in the library folder, and only the entries that a board needs are read in full. The index is
made anew for every file whose size, time or content has changed; it is never needed, and never written beside a board. An entry with
a mistake does not keep the board from loading: its part does nothing, and a finding names file, line and field. A library that is
not there at all is an error. `library/models/` has the models with code, `library/datasheets/` the documents.
`boardsim parts list` lists the entries, `boardsim parts show BMP280` shows one.

**Modules made of parts.** An entry with the model `Module` lists under `[[inside]]` what is on it (`ref`, `value`, `symbol`, `wires` to its pads or to
nets of its own, `at` and `size` in millimetres seen from above with pad 1 at the top left). When a board is loaded these parts take their place
beside it, as "U5/U1", and are parts like all others: found in the library, measured, pressed, broken, drawn on the board. Where only one of
them can be meant the name of the module does (`press U5`, `program U5`, `[program.U5]`). A cut pad cuts the module off as on a bench. A variant with fewer pads has only the parts that these lead to: one entry for DIP switches of
every length.
Two transistors in one case are such a module too. Files of a project write "U5~U1", because "/" would be a folder.

**Compiled models.** `library/models/<crate>` compiles to `library/.built/<fingerprint>/<crate>-<number>.so`. The fingerprint stands for the
compiler and the `board` crate, the number for all sources of the crate and of the path crates it uses, so a file that does not fit is
never loaded. Loading a board never compiles: a model without its file does nothing there, and one finding names all such parts.
`boardsim parts build [MODEL..]` compiles what is missing or changed, all in one call of cargo; `boardsim run` and the app do that by
themselves and show how far they are. What the compiler leaves behind for crates of a user lies in `~/.cache/boardsim/compiler/<fingerprint>`, once for all his libraries;
of other versions only the last one is kept. A program that runs for long, like the app and the MCP server, sees new entries and models with
the next `load`. A crate asks for link-time optimisation with `lto = "fat"` in `[package.metadata.boardsim]`; that pays for processors
only, and cargo leaves it out silently for a crate that is built as a Rust library at the same time, so `loader::build` compiles these alone.
A crate in a user's `models/` is written exactly like those of the library (`board.workspace = true`) and needs no workspace of its own.

`tools/package.sh FOLDER` packs an installed program: `boardsim`, `library/` with its compiled models and index, and the sources that
somebody needs who writes a model. It starts without a compiler and never writes outside the caches in `library/`.

```toml
name = "AMS1117"
description = "1 A LDO, SOT-223"
manufacturer = "Advanced Monolithic Systems"
parts = ["AMS1117-3.3", "AMS1117-5.0"]     # for people and for the tests; [[match]] decides
lcsc = ["C6186"]
status = "tested"                          # verified | tested | assumed
leaves_out = "noise, transients, heat"     # what the simulation does not do
model = "Ldo"                              # from the table above

[[datasheet]]                              # one per document
title = "DS1117"
revision = ""
url = "http://www.advanced-monolithic.com/pdf/ds1117.pdf"
sha256 = "189a26..."                       # of the PDF, which is library/datasheets/<title>.pdf and stays out of git

[rules]                                    # figures, each with the place where it stands; the model reads them as params
dropout = { value = 1.1, page = 3, source = "electrical characteristics, at 0.8 A", quote = "1%, IOUT = 0.8A (Note 4) 1.1 1.3" }
vin_max = { value = 15.0, page = 2, source = "absolute maximum ratings", quote = "Input Voltage 15V" }

[[package]]                                # datasheet pinout; it beats the schematic symbol, and a difference is reported
footprint = ["*SOT-223*"]
page = 1
source = "pin connections"
quote = ["1- Ground/Adjust", "2- VOUT", "3- VIN"]
pads = { 1 = "GND", 2 = "OUT", 3 = "IN", 4 = "OUT" }

[[match]]                                  # one or more ways to recognise it
when = [{ id = ["AMS1117-{volts}*"] }]     # value, symbol name or any field; {volts} becomes a param; {volts<3.3} only below
```

- **status**: `verified` = tested against its datasheet and with a real driver talking to it (the Mini-Air chips under
  Betaflight), `tested` = against its datasheet only, `assumed` = typical figures. Only entries with a datasheet may claim
  more than `assumed`.
- **`when`** holds any of `id`, `logic`, `symbol`, `footprint`, `description`, `refs`, `pins`, `named` (pins the symbol must have, one pattern
  each), `bridged` (pads that the copper of the footprint joins); all that are given must fit,
  and any one of the list is enough. `*` is any text.
- **A `[[match]]` may override** every field from `model` down (`model`, `package`, `functions`, `rules`, `params`...), for
  variants with another voltage or pinout.
- **`functions`** gives other names symbols use for a role: `EN = ["CE", "SHDN"]`. `by_pad = true` ignores the symbol's
  names. `params` are settings of the model that are no figures of a datasheet.
- **`generic = true`** marks an entry that catches parts by symbol or reference letter ("*:R"). `rank` puts it after the
  real parts, which have rank 0. User entries go first within a rank.
- **Logic chips** need no code: `[[cell]]` holds the function table as printed, inputs `L H X ^ v D`, outputs
  `L H Z = ! D d` (see `library::logic::Row`), and `when = [{ logic = ["595"] }]` recognises the function in every family.
  Levels and drive of a family are entries of their own in `library/logic/families/`.
- Mistakes are refused with file, line and field: `library/x/part.toml:18: package[0].pads.3: model Ldo has no pin VOUT`.

- **Capacitors that a part needs** stand under `[[capacitor]]`, one for each: `at` the pin (`coil` is the output of a converter behind the coil at `SW`), `to` the pin at the other end if that is not the
  ground, `uf` the smallest that will do (0: the data sheet says that none is needed), `left_uf` what has to be left under voltage, `uf_max`, `ohms` the range of the series resistance, `mm` how near, or `close` with
  the page that asks for it to be close, `smaller = true` if smaller ones may do, and `without`: `"oscillates"` or `"fails"` by the words of the data sheet, nothing if it only recommends it. `board::needs` compares
  them with the netlist: one that is required and missing is an error in `check` and on the running board, less than half of it a warning, one that is only advised a note. The review counts what the voltage leaves and the way along the copper, and says nothing good about a
  supply whose regulator lacks one or is not known. A part that stands in for an unknown one lends it nothing of this. The voltage of the simulated supply stays quiet: how strongly a real one would swing nobody can say.

- **Where something stands**: `page` counts from the first page of the PDF file, `source` is the table or section, `quote` the few words and
  numbers as printed there; `...` leaves something out. `datasheet = "title"` names another document than the first, and
  `derived = "0.17 V / 4 mA"` says how a value follows from its quote. `checked = "2026-12-28, by ..."` says who has compared the entry with
  its documents, other than its author.

**Which entry a part gets.** Its texts are tried in this order: the value, the order numbers in its fields, the name of its symbol. A text that goes on from the value
("AMS1117-3.3" for "AMS1117") counts before it. When they name different parts, a finding says so. A value that the library does not know is not made into a known
part by its symbol, except for diodes, gates, regulators and the like, which do the same whoever makes them; the report says "roughly" then.

**Which pinout.** Of the `[[package]]`s whose pattern fits the footprint, the one with the same pads. When no pattern fits, the one with the pins of the symbol. The names
in the symbol are then held against it (`crates/kicad/src/pinout.rs`): a name that the library has on another pad is a contradiction, and one finding of severity error says that one
of the two has the pinout of another part or package. `pinout_tests.rs` does the same for all symbols of KiCad's libraries, which are only needed for that test.

**Which end of a diode.** In this order: the names of the pins, letters as numbers of the pads, the drawing of the symbol (the triangle points to the
bar), what is marked at the footprint (the same drawing, or an A or K beside a pad), and last KiCad's custom that pad 1 is the cathode
(`crates/kicad/src/arrow.rs`, `identify.rs`). A footprint of KiCad's library counts as a data sheet does. A symbol and marks that disagree are a warning;
where only the custom is left and neither symbol nor footprint are KiCad's own, a note says that nothing tells it.

How to add a part, by hand or by an agent. Every step is a command, on the command line, in MCP and in the app:

1. `parts new U3 BOARD` makes the entry from the symbol of U3: pads, names, maker's number, link of the datasheet. What only the datasheet knows
   is a `?`. `--model Ldo` names what simulates it (`parts models` lists them) and with it the figures that are needed. A name that nobody
   has makes a crate in `models/<name>/`: a small example that works, with a test. It goes into `~/.config/boardsim/library`, or `--into FOLDER`.
2. `parts fetch NAME` gets the datasheet and writes down its hash. If the maker no longer gives the document of an entry, the Internet Archive is
   asked for it; another hash is refused.
3. Fill in the figures and the pinout, each with page and quote, and turn the example into the chip. A model reads all its numbers from the entry.
4. `parts check NAME` says what is wrong and what is missing: every open place with its line, whether the crate compiles, its tests, whether the
   part runs and answers alone on a bench (`parts::trial`), and what `parts verify` finds. Repeat until it is good.
5. `load` the board: entries and models are found by themselves, also by a program that has been running all the time.
6. To keep it for everybody, move the folders into `library/<category>/` and `library/models/`. Nothing in them has to change for that.

`crates/testbench` is what tests of a model stand on: a board around one chip, with a master on its SPI and I2C pins.
`crates/e2e/tests/new_part.rs` goes this way with an invented thermometer and an ESP32-S3 whose program reads it.


## Harness and faults (`boards/<name>/board.toml`)

```toml
[board]
schematic = "~/coding/mini-air/PCB/Mini-Air-FC.kicad_sch"   # or pcb = "x.kicad_pcb" for a board without one
# variant = "Cheap"                                         # a design variant, KiCad 10 and later
firmware = "~/coding/mini-air/firmware/build/betaflight_2026.12.2_STM32F405_MINIAIR.hex"

[parts.X3]               # override what the library guessed
params = { hz = 8e6 }

[plugs.ESC1]             # a plug-in module and how its wires are soldered
model = "Esc4in1"
wires = { GND = "J2.1", VBAT = "J2.2", M1 = "J2.3" }

[set.U11]                # as the command `set` does, right after the board was switched on
temperature_c = 31.5
```

`[board]` may also have `extends = "other/board.toml"` (or a bare project) to start from, `faults = ["cut U2.1"]`, and
`plugged = { USB1 = false }` for plugs that are not in at first. The board file of a project (see "Projects") has the same form, with
`[project]` for where it comes from; what was set, plugged and broken is in its `state.toml`.

A plug may also be a base part on two wires, as a hand holds it to a header: a `Switch`, `Led`, `Resistor` or `Capacitor`. And `model` may be any
part of the library by the name of its entry or a part number, like `oled-module` or `OLED-128x32`, with the wires that it has, called as they are
printed on it (`crates/kicad/src/plugin.rs`). What runs a program, and boards with parts of their own, are only simulated where they are soldered on.

**Where a supply goes in** (`crates/kicad/src/fits/inlet.rs`): a jack or terminal with one contact on ground and one on a net that feeds parts and that
nothing on the board makes. It is offered as `SUPPLY-J1`, a `Supply` with the voltage that the name of the net or of the part says ("/5V", "24V"), else one that
all parts behind it take. The names of the nets behind a fuse count too, and two terminals with one contact each are one place. A jack for a known voltage is in from the start, like a battery and a USB cable; everything else waits for `plug`.

A wire end is `REF.PAD` or a net name. Faults, on the command line or in the UI, as text:

`swap U2.13 U2.14` | `cut U2.1` | `short /SCL GND` | `value R23 10k` | `remove R19` | `move ESC1.M1 J2.4`

`[program.U1]` may have `build = "..."`, the command that makes its file. When the file is missing the board runs without that program, and a
finding says so with this command. Without a `board.toml` every connector has what fits it (`crates/kicad/src/fits.rs`): the cable of a computer
and a battery are in from the start; a card, a monitor or a keyboard is offered and has to be plugged in. With a `board.toml` only what it names
is in.

## Findings

The kinds and what they mean are in "Third stage". In code (`crates/board/src/finding.rs`):

```rust
ctx.report(Severity::Warning, Kind::Limits, &[&name, &net], || {
    Story::new(format!("{net} is outside of what {label} survives")).volts(&net, volts).shows("rated for", "-0.3 V to 3.6 V")
});
```

- `refs` are parts, nets or pin labels. One finding is kept per kind and refs; repeats are counted, and a worse one replaces the
  sentence. So use the same refs for the same trouble, and do not put numbers into them.
- Two troubles of the same kind at the same place hide each other, unless each has a word of its own: a further ref that is no part, net or
  pin, like `&[&name, &net, "voltage"]`. It goes into the key and into `Finding::about`, and is not part of the sentence. Whoever compares
  findings asks `Finding::is_same`, never the parts and nets alone.
- One plain sentence for someone holding the board: that something is wrong and with what. What was measured goes into the
  evidence, not the exact mistake or its repair. A plain `String` is a story without evidence.
- A supply that leaves parts without power is reported by the board itself (`inspect.rs`), once per net, and every finding about
  parts behind it gets it as its `cause`. Parts that do not say what they need, processors and those without a model, are named too
  (`PartSpec::takes`, `takers.rs`). When nothing feeds the net at all it says so, with the plug that would; a net that no source, no connector and no unknown
  part leads to is an error.
- **Good boards take their time.** Capacitors on enable pins, gates and resets are simulated, so these voltages rise slowly, and gates float until the firmware has set up its pins. A state
  that every start passes through is judged only after it has lasted (half a second for supplies and enable pins, a second for gates and inputs).
- A supply that a working chip keeps switched off is a note, not a warning: `Part::held_off_by` names the gate or enable pin that holds a part off, and `Fabric::inspect` follows it, over
  resistors and further transistors, to a processor or an output. A supply that is off because of the wiring stays a warning.
- Tests ask for the kind at the right part or net: `finding.brief() == "silent U3"`.
- When a master starts to talk on an I2C bus, the engine looks at what lets its lines go high (`pulls.rs`): resistors on the board, of a plugged-in module, or only
  the weak ones inside a chip. The last is a finding when the rise time that follows from them and the capacitance of the wire is longer than UM10204 allows.
- A light whose place keeps it dark for good, whatever the pins around it do, is said before anything runs (`kicad/src/checks/backwards.rs`). Other
  diodes sit backwards on purpose; one that keeps the voltage away from a dead supply is named in the evidence there.
- **A finding has a state** (`board/src/over.rs`): it is so now, or it was until `over_ns`. Nothing ends by itself. After a change by hand (a plug, something set at a
  plug, a supply that comes back, a program that a computer has written) it has to show itself again: voltages, currents and heat are asked at once and after the
  change, a supply that is there again ends its finding at the next look, a chip that starts anew gets twice the time that the finding took before, and what comes
  with traffic four times its longest pause. What does not come back was true until then. So a model reports every time, without a flag of its own for "said
  already" (the engine counts), or clears that flag when its chip starts; `Fabric::settled` ends one at once. Processors call `Fabric::loads` while a computer writes
  their program. Lists show what is so now, then `over`; `check`, counters and the app count only the first.
- What boardsim cannot do is of the kind `library` with the severity `info` (`Finding::is_limit`): shown as "limit", never as a fault, and never counted.
- The same at many pins of one part is one line with the pins in it (`control/src/alike.rs`). Give the label of a pin as one of the `refs`.
- What an unknown part might do is no mistake of the board. A finding about a supply that such a part may make, or a pin that it may hold,
  gets the note "not in the library" as its `cause`, and only that note is shown (`board/src/unknown.rs`). It goes by the pin types of the
  symbol (`PartSpec::gives`), and only if the part has an input that is alive.
- Copper of a footprint that joins its own pads (closed solder jumpers, net ties, shunts) belongs to the part. It is a short where the part
  is something else, like a resistor (`kicad/src/bridges.rs`).

## Processors, programs and computers (second stage)

The simulator started with one STM32F405 that owned the board. It now has to serve any board: with an FPGA, an ESP32-S3, an
STM32, several of them, or none. The traits are in `crates/board/src/{processor,part,media}.rs`; this is how they fit.

| Crate | Contents |
|---|---|
| `machine` | `Machine`: owns the `Fabric` and the `Processor`s of a board, loads their programs, runs them; what `app` and `e2e` use |
| `stm32` | module `library/models/stm32`; implements `Processor` |
| `otg` | in `library/cores`: the USB controller of the STM32F405 and the ESP32-S3 as a device |
| `fpga` | in `library/cores`: what all FPGAs have in common: supplies, early events and findings of the chip (`pins`, `reports`), and running the circuit: optimiser, two evaluators, clock edges, clocks and PLLs. Memories and multipliers are a trait (`fpga::model::Model`) that the crate of a chip implements |
| `ice40` | module `library/models/ice40`: iCE40 FPGAs: bitstream to netlist, configuration logic, `Processor` |
| `ecp5` | module `library/models/ecp5`: Lattice ECP5 FPGAs, the same: bit database of Project Trellis, routing, cells, configuration from a flash, over JTAG and as SPI slave |
| `corekit` | in `library/cores`: what CPU cores share: `Memory` with its mappings, the `Bus` to the rest of a chip, loops that wait for a peripheral, the trait `Core`; and for the chips of all families the calendar of events (`Events`) and the reading of ELF, Intel HEX and UF2 (`program`) |
| `xtensa` | in `library/cores`: Xtensa LX7 CPU core of the ESP32-S3. Knows no peripherals, like `cortexm` |
| `riscv` | in `library/cores`: RISC-V core, RV32 with the extensions and habits that a `Config` names; machine and user mode, PMP, triggers |
| `esp` | in `library/cores`: the ESP32-S3 generation around any core: boot ROM, flash cache, peripherals, pins, `Processor`. A `Chip` describes one of them |
| `esp32s3` `esp32c3` | modules in `library/models`: the cores of the chip, put into `esp` |
| `avr` | in `library/cores`: the 8-bit AVR core (AVRe, AVRe+), checked against simavr instruction by instruction |
| `avr8` | module `library/models/avr8`: Microchip's AVR chips; what is in each says a file made from Microchip's device descriptions (`chips/*.json`), so a chip with the same units is a file and a library entry |
| `usb` | what the computer does: drivers for serial chips, FTDI MPSSE programming, serving USB devices to real programs |
| `linux` | the few system calls that `exec` needs; the only crate with `unsafe` |

**Processors.** `BoardSpec::processors` lists the references of the parts that have one: those whose model has
`processor: true` in the library's model table. `machine::chips::start` maps a model to its crate.

```rust
fabric.part("U2") -> Option<PartId>;  fabric.pin_of(part, "PA5") -> Option<PinId>;  fabric.pins_of(part, "VDD");  fabric.pins(part)
fabric.limit_volts(pin, min, max)              // ratings, for every pin, before the chip first runs
fabric.advance_to(now)                         // the chip's time, before it does anything to the board
fabric.drive(pin, volts, ohms); release(pin); send_serial(pin, byte); send_wave(pin, wave); spi_transfer(..); i2c_start(..)
fabric.together(|fabric| ..)                   // several pins at the same moment, like the bits of a colour: solved once, no voltages in between
fabric.next_event()                            // run no further without calling advance_to
fabric.swap_events(part, &mut buffer)          // PinEvent::{Level, Serial, Clock}, each with the time `at` it happened
```

With one processor `Machine` hands it the board for whole slices; with several they take turns of 1 us. The board clock never
goes back, so a processor may find it up to a turn ahead; what it does is still stamped with the time it gave to
`advance_to`, which keeps the distance between edges, and `PinEvent::at` passes that on. An event from a processor that had
its turn earlier may lie up to 1 us in the future (handle it when the chip gets there), one from a processor that has its
turn later is up to 1 us old. A processor whose program is missing leaves its pins as an erased chip does. `Err` from
`run_until` means the program cannot go on; the board and the other processors do, and a new supply or a reset may help.

**One family, several chips** (`library/cores/esp`). The peripherals have the registers, signals and interrupt sources of the ESP32-S3. A relative
has the same peripherals with other numbers, so it is a table: `chips/c3.rs` says what it has and where its signals and interrupts belong,
`chips/c3_registers.rs` where its registers and fields are in the ESP32-S3, and `layout.rs` translates at the bus. No peripheral asks which chip it is in,
except where the hardware really differs (a field of `Chip`). The tables are made from the register headers of ESP-IDF, in which both chips have
the same names for the same things.

**Programs.** `firmware = "x.hex"` in `[board]` is short for a board with one processor. The long form:

```toml
[program.U2]                     # which processor
file = "~/x/top.bin"
into = "U4"                      # put it into this memory chip before power-on ...
offset = 0
# or
over = "U6"                      # ... or load it through this USB chip after power-on, as a programming tool does
pins = { cs = "ADBUS3", creset = "ADBUS4", cdone = "ADBUS5" }   # what that tool drives; default: iceprog's
```

Without `into` and `over` a program goes into the chip's own flash (STM32, ESP32 modules). `kicad::Loaded::programs` holds
them all. `Machine` fills the memories (`Part::contents`) and leaves the `over` ones to whoever plays the programming tool:
`usb::load_programs`. Faults may remove a processor or a memory; its program then becomes a finding, not an error.

**Bytes and edges.** Hardware peripherals send whole bytes (`spi_transfer`, `send_serial`, `i2c_*`), FPGAs, logic chips
and bit-banging firmware move single pins. The fabric translates both ways, so that nobody has to care:

- Edges on a chip's clock pin that no `spi_transfer` made are collected into bytes for its `SpiTarget`, and `next_out` is put
  on its data output bit by bit at the right clock edge, for one, two or four lines (`lanes`). The same for `I2cTarget` (start,
  start again, stop, ACK) and for UART: a pin that `listen`s hears characters from edges.
- A byte transfer, a character or a burst turns into edges at the right times on wires where a pin asked for them with
  `want_edges` (everything) or `want_bits` (only SPI and I2C bytes): a processor's plain input pin, an FPGA, a logic chip.
  A shift register that says so (`Part::takes_bits`) gets a byte of an SPI master in one piece through `on_bits`, also behind another one, unless somebody else on its wires has to hear the edges.
  Boards without such pins pay one comparison.
- Bytes and characters are handed over when they end, so their edges come one byte late, at the pace of the bus, and what the
  same chip does next (raise a chip select) comes behind them. `PinEvent::at` may therefore lie ahead, by a byte or, when a
  master hands over many at once, more. **Keep such events and take them in the order of `at`**, not of their arrival.
  `board::Ahead` hands them out in that order.
  `Fabric::spi_by_edges` tells a master that its bytes should come one by one, and `i2c_rate` takes the speed of an I2C bus.
- A chip that answers has to know its next byte before the present one is complete: `SpiTarget::next_out` must return what
  the next `exchange` will, and change nothing. `crates/parts/tests/chips_by_edges.rs` runs the tests of all SPI and I2C chips a
  second time with a master that moves single pins; add new ones there.
- What cannot work: a hardware SPI port has its answer when the byte ends, so another *processor* on the other end of the bus
  (an FPGA as SPI slave) hears it but cannot answer in time. Chips and logic can.

**Free-running clocks** (an oscillator module, a clock output, an FTDI chip that clocks forever) are one announcement, not
60 million edges per second: `ctx.send_clock(pin, Clock { start, rising, hertz, divider })`, or `fabric.send_clock` for a
processor. It lasts until the pin is driven, released or gets another clock. Listeners hear `on_clock` / `McuEvent::Clock`
(`None` when it ends), which is all a PLL needs: `Clock::edge(n)`, `edges_until(t)`, `level_at(t)` and `next_edge(t)` give the
phase exactly, without drift. A pin that needs every edge calls `ctx.want_edges(pin, true)` or `fabric.want_edges` and gets
level changes while the clock runs; everybody else pays nothing. `level` of a clocked wire is its resting level unless
somebody wants edges; `sample(pin, time)` is always right.

**How a design in an FPGA is run** (`library/cores/fpga`). `waves` computes a block of up to 255 clock steps at once: the value of a wire is a word
of 256 bits, one for each step. What is slow about that is not the logic but looking after it, so there are two ways through a block: keeping
track of what has to be computed again when little moves, and `waves::dense`, which computes everything without asking, when much does.
`waves::plan` lays the second one out: gates are taken apart into those of three inputs, of which each kind has a loop of its own (`kernels`);
flip-flops that depend on themselves are solved for the whole block; larger loops are cut at a few wires, assumed, and computed again until
the assumption holds. Every change of a cut wire that was not foreseen costs a round, so where a loop is cut decides about its speed: at the
gate that sets a counter back (which reaches all its bits through the reset of a unit) one round is the rule, at a bit of the counter it takes one
for each step. A flip-flop that is cut still keeps what it has by itself, and registers that hold a copy of others are cut as well. Small loops have
a table of their states (`loops`), which is left alone while nothing moves or only one flip-flop does. Only what cannot be cut open, such as a
processor, is tried step by step. An input that moves in the middle of a block changes the rest of it: what hangs on that input is computed again,
the rest stays (`Waves::turn`), and other parts of the circuit are only disturbed if something that they take has changed. If that is more
work than it saves, the rest of the block is forgotten; `Runner` has the event evaluator (`engine`) for inputs that never rest then. A circuit with several clocks comes apart where one part only looks at another at its own clock
(`split`, `fleet`): the parts run ahead separately, so a slow one is not computed in the steps of a fast one. All ways give the same to the bit:
`tests/equal.rs` compares them with a plain evaluator on random circuits (`EQUAL_ROUNDS=20000` for a long run), and the chips' tests with
the original Verilog.

**Bits of a fast link** (the lanes of HDMI or DVI) come in pieces of a few hundred: `fabric.send_stream(pin, Stream { clock, first, count, words })`
to pins that asked for them with `ctx.take_stream`, which hear `on_stream`. Bit `n` lasts from edge `n` of the clock to the next, so lanes with
the same clock fit together. `fabric.takes_stream(pin)` tells the sender whether anybody does, and nobody else on the wire wants edges;
otherwise it sends them. Streams, and clocks for such pins, cross coupling capacitors. An FPGA finds out by itself which of its pads
are such lanes, and announces a pad that does what a clock does as a clock (`ecp5::user`, `fpga::streams`).

**A part as SPI master** (an FTDI chip) sends whole bytes too: `ctx.send_spi(wires, value, hz, mode)` when the last clock of
the byte is due; the answer comes back in `on_spi`.

**Settings.** `Part::settings` lists what a page can offer to change: a switch, a number with its range and unit, a vector, a
colour or a text, each a `key` of `Part::set` whose present value `describe` shows under the same name.

A buffer or gate in one data line of an SPI chip makes that chip hear the bytes bit by bit, a gate passes a clock on while it is
open, and where two clocks meet in a gate every edge counts. Nobody has to declare any of this.

**Measurements.** `fabric.meter()` is the board at one moment, and `meter.read("U3")` gives volts and amps at every pin of a part, its power and
an estimate of its temperature with the range it can be in (`crates/board/src/measure.rs`), worked out when asked; `fabric.measure("U3")` is
the short form for one part. The currents of every net add up to within a few microamperes, at any moment. While the board runs, changes below
about 0.4 mA wait: they come with every edge of a signal, and would make each cost as much as solving the power supply. The meter works them
in on a copy, and every 10 ms the board does so too; until then a regulator can take up to 1 mA more or less than it gives.
`fabric.inspect()`, called by `Machine` every 100 ms of board time, reports supplies that leave parts without power for half a second and parts
that get far too hot. `fabric.probe(net, true)` and `take_samples()` are an oscilloscope: every voltage with its time, in steps.

**Supply currents** are figures of an entry, in microamperes. A chip that always takes about the same needs no code: `supply_ua` is taken at its
first rail, `supply_dvdd_ua` at its pin `DVDD`. A model that has modes names them, and `kit::electrical::Appetite` looks up the figure: `sleep_ua`,
`measure_ua`. Regulators have `quiescent_ua`. What a mode without a figure takes counts as nothing.

**Outputs.** A logic output is a resistor, up to the point where it fights another one: then both follow the square law of a MOS
transistor, so the stronger one wins as it does on a bench. The figures for that are an estimate, see `SATURATES` in `solver.rs`.
What a chip drives high comes out of its supply, so a dead chip holds nothing up and the current of an LED at an output is part of the current of
its rail (`feeds.rs`). A chip whose rails are on several nets says which of them feeds its pins (`ctx.feed_rest`, `ctx.feed`), and processors
call `fabric.feed`. A PWM too fast to be made of edges is on the wire as its average; LEDs account for that.

**AVR chips.** `chip` in the entry names a file of `library/models/avr8/chips`, which `from_atdf.py` there makes from Microchip's device files: addresses
of the registers, their fields, interrupts, which signals can be on which pin. Units are found by the names of their registers. Another chip of the family is that file and
an entry; what differs in its converter or clock fuses is in `adc.rs` and `power.rs`. A `.hex` file says nothing about the fuses: they come from
`[parts.U1] params = { fuses = "FF DE FD" }` (low, high, extended), from the ELF file, or are assumed to be what fits the crystal and the boot loader, and a note says so.
`Processor::flash` is an ELF file with flash, EEPROM and fuses. The tests in `src/tests/reference.rs` compare whole programs with another simulator edge by edge
and show what a firmware sends; `poll.rs` of the core skips rounds of loops that change nothing, so a register whose value depends on the time of the read needs
its answer in `Bus::steady_until`.

**ESP32 chips.** `esp` is written after the ESP32-S3. A `Chip` (`chips/s3.rs`, `chips/c3.rs`) says what another one has: address map, boot ROM, pads, number of
units, clock and reset bits, interrupt sources, and where registers that both have lie elsewhere (`layout.rs`; `chips/c3_registers.rs` is made from the headers of
ESP-IDF). What the manuals describe alike is one model, so what is repaired for one chip is repaired for both. `boot` (`cargo run -p esp --example boot -- flash.bin`)
runs a flash image on a bare chip and prints UART0. No cache lines are modelled: a core that wants something from a cache that the
other core has frozen waits, whatever it is, and one that wants something from a cache that is off gets the error that the chip gives. Checked for the ESP32-C3: sketches of Arduino, the releases of MicroPython and Tasmota, and esptool with its stub.

**Loops that wait** (`corekit::Poll`) are skipped by whole rounds, in both cores of these chips, when a round leaves registers and memory as they were. A loop that only reads needs
`Bus::steady`. One that gives a command in every round, such as asking a flash chip whether it is still erasing, needs a bus that knows whether that was the same command
with the same result, and until when it will be: `Bus::again`, and `Bus::pass` for what is still under way. Nothing else may differ after that, neither time nor instructions.

**Capacitors.** One between a supply and ground is only counted. One between two signals passes edges on and charges with the time constant that
the wires around it give (`parts/src/coupling.rs`): the reset pulse of an Arduino comes from there. Capacitors from a signal to ground do nothing yet.

**Sound.** A processor hands its I2S controller's frames to `fabric.i2s_frames` in runs of a few milliseconds when they are
over, and gets what the chips on the bus sent meanwhile; `fabric.pdm_bits` does the same for one-bit microphones. Behind a
converter sound is a row of voltages, `ctx.send_sound` and `on_sound`: it follows wires, series resistors up to 220k and
coupling capacitors, and `Sound::ohms` says what resistance it met. Voltages at rest are the solver's business, so an amplifier
input without its coupling capacitor puts direct current on the speaker. Nobody plays I2S or PDM edge by edge yet. **Displays** offer
`Part::screen`, and so does a chip that writes into a video picture: what somebody sees who has a screen behind it. **Voltages** that matter as such (a VGA DAC) are watched with `ctx.watch_volts`.

The world outside reaches parts by reference: `fabric.set`, `usb`, `serial`, `screen`, `take_sound`, `contents`.
`Machine::ports` lists every serial port of the board, `Machine::serial` and `usb` use those of processors and parts alike.

**Computers.** `UsbHost` is the computer; a chip is attached when D+ and D- reach it through the netlist. `usb` holds what
that computer does:

- `Computer` notices devices, asks them what they are, and drives those that are serial ports (`ftdi_sio`, `cdc_acm`), one
  `Port` each. Chips whose USB side is not simulated (CH340, CP2102) are ports all the same. It also carries out the
  transfers of programs that talk to a device themselves.
- `load_programs` plays the programming tool for the programs with `over`: an iCE40 through the MPSSE of an FTDI chip. What
  goes wrong is the finding `program-not-loaded`.
- `exec` is `boardsim exec BOARD -- program args`: a real, unmodified program runs on this computer and finds the simulated
  board plugged in (pyftdi, iceprog, pyserial, esptool, a terminal program, a shell with all of them).

**How `exec` works.** Three things that Linux gives every user, so there is no root, no kernel module, and nothing that
other programs notice:

1. The program gets a user and a mount namespace with a `/dev` and a `/sys` of ours (`exec/files.rs`). They are a list of what
   is allowed (`null`, `random`, terminals, shared memory) plus the simulated devices, so real USB devices, serial ports and
   disks do not exist for it. Without namespaces `exec` refuses to start rather than run without this.
2. A seccomp filter hands us the system calls that files cannot answer: the USB requests of `/dev/bus/usb` (`exec/usbfs.rs`),
   and speed, modem lines, breaks and draining of serial ports (`exec/tty.rs`). A serial port is a pseudo terminal, a USB
   device a pipe that polls as ready when a transfer is over. The program gets this pipe with its first request, or when it gives the file
   to `epoll`, which refuses what cannot be waited for (nusb and everything on tokio or libuv does so). Everything else goes to the kernel as always.
3. Sleeping comes to us as well, and lasts until that much time has passed on the board.

The other way would have been a libusb of our own, loaded into the program. It would serve only programs that load libusb at
run time; those with their own copy (esptool and other packed tools, static ones, Rust's nusb) would pass it by, and it would
need a preloaded library for the modem lines too, `unsafe` across some sixty functions of a C interface, and a second file next to the
binary. The interface between libusb and the kernel is smaller, and the real libusb stays part of what is tested.

**Whose board.** `exec BOARD` has one of its own that ends with the program. Without BOARD the program gets the board of the running
session (`control::guest`): `usb::exec::Guest` does its work in steps, between which the session carries out commands, so that somebody can
press the button the program waits for. The program has the USB devices for itself until it ends; the serial ports of the session are
silent meanwhile. On a command line it gets the terminal it was started from, and Ctrl-C.

**Time in `exec`.** The board never runs faster than the clock on the wall, except while the program sleeps or has just asked
for a USB transfer, when there is nothing to lose (`--speed 1x` turns that off). When the simulation is slower than the real
board, sleeping and transfers take longer; what a program measures itself (`select` with a timeout, `time.time()`) is wall
time, so a short timeout may run out too early on a slow board.

**The virtual USB port** (`usb::vhci`, `usb::usbip`). The kernel's `vhci-hcd` gets one end of a socket pair for each USB device of
the board, and plays the host controller: it sends its transfers as USB/IP messages, and the simulated chip answers them
when it has something (a NAK is a transfer that waits). Enumeration, drivers and `/dev` names are then the kernel's own. What to
know when changing it:

- A device is plugged in as long as `UsbFunction::attached` is true, which every chip decides by the levels on D+ and D-. When that
  ends the socket closes and the kernel sees the device leave; a program that holds the port gets an error, as with a real cable.
- Devices come one after the other, and only on a port whose last device has gone from `/sys`. The driver calls a port free a moment
  before the kernel has cleared it up, and would take the new device for the old one.
- The board has to run in steps of `usb::FRAME` while there is traffic. The programs' timeouts run on the clock on the wall.
- A test that needs the port skips itself without the setup, takes the lock `boardsim-vhci.lock` in the temporary folder, and touches only
  devices below `vhci_hcd.0`: a real board may be plugged in. `tools/check-usb.sh` checks a whole board with real programs.
- Whoever opens a port of the board has to be another process than the one that runs the board. A call to the driver may wait until the
  device leaves, the device leaves when its line closes, and the line closes when the process ends, which waits for the call.
- The kernel keeps bus resets, SET_ADDRESS and the sleep of a bus to itself. A chip that needs the first two makes them itself, when the
  first question comes (`otg::wire`).
- The driver refuses to let the computer sleep while a device is plugged in. So the devices leave when logind announces a sleep, and come
  back afterwards (`usb::sleep`; needs `gdbus` and `systemd-inhibit`).
- A simulated keyboard types into whatever window has the focus, and a simulated disk may be mounted, as real ones would. Tests keep
  such devices to themselves (`crates/e2e/tests/tinyusb.rs`, `mini_air/storage.rs`) and never show them to the kernel.
- A port is free again as soon as the process of the board has ended, whoever has the device open (tested with SIGKILL, SIGSTOP, a paused and
  a hanging board). If one is stuck all the same, `echo PORT > /sys/devices/platform/vhci_hcd.0/detach` frees it; the setup lets the user do that.
- Not there yet: transfers at a fixed rate (sound, cameras) and low speed.
- ST's bootloader (DFU) is a program in the chip's ROM, which is not simulated: a firmware that starts it, or a BOOT0 pin that is held, stops the
  chip with a finding, and the device leaves. Programs that wait for a DFU device wait in vain.

**What `exec` leaves out:** isochronous transfers, messages about devices that come and go while a program waits for them
(looking again finds them), 32-bit programs (they find no device that answers). It keeps programs from finding real hardware, not from breaking
out on purpose. System calls need `unsafe`; all of it is in the crate `linux`, a few hundred lines, each call behind a safe function and
with its reason. That crate has lints of its own; every other crate denies `unsafe` as before.

## Third stage: a small base, a library, one set of commands

What the owner asked for on Dec 27, and how it is built. Where older sections disagree, this one holds.

**Purpose.** Load any PCB, run it as if it were on the bench, and see whether something is wrong. The design is taken as
fabricated correctly: ordering, assembly and soldering mistakes are out of scope, except as faults the user adds.

### Findings are general

The simulator says THAT something is wrong with a part or net and shows the evidence. It does not work out the exact mistake or
propose the fix. So there is a short, fixed list of kinds, each true for every PCB:

| Kind | Meaning |
|---|---|
| `library` | a part is not in the library, or only roughly known |
| `power` | a supply is missing, out of the part's range, overloaded, or fed through a signal pin |
| `limits` | a voltage, current, power or clock beyond the rating of a pin or part |
| `level` | an input floats or sits between low and high where it matters |
| `conflict` | outputs drive against each other |
| `silent` | a part is addressed and does not answer, or is never usable: no supply, held in reset, not configured |
| `signal` | what arrives is not what was sent, or cannot be understood: timing, mode, baud rate, malformed data |
| `program` | a program is missing, cannot run, crashed, hangs or resets again and again |

A finding holds: kind, severity, parts and nets, one plain sentence, and measured values as evidence. No new kind without need, and
no check that exists for one circuit, one chip pair or one file format. If a problem shows in a measurement (an LED stays
dark, a phone reads a strange address), showing the measurement is enough. A test of a known problem asks only: is there a
finding of the right kind at the right part or net?

### Base and library

The base knows nets, voltages, currents, buses, time, KiCad import, faults, measurements and commands. It names no IC. What a board
needs is loaded from the library when the board is loaded, nothing else.

- An entry is a folder, `library/<category>/<id>/`: `part.toml` (identity, pads, datasheet, figures) and its tests. Entries are read
  from disk, not built into the program.
- Behaviour comes from a model named by the entry. Models without code of their own (resistor, LDO, logic table, LED...) are in the base.
  Every other model, processors included, is a crate of its own in `library/models/<name>/`, compiled to a loadable module. Many
  entries may share one model.
- A module only sees the `board` crate. Its interface is a list of constructors and a fingerprint of compiler and `board` version; a
  module with another fingerprint is rebuilt or refused, never loaded. The loader is the one more place where `unsafe` is allowed.
- Processors are modules like any other: `machine` asks the loader for the model of each part that runs a program, and the base has no list of
  them and none of their data. What several of them share (CPU cores, a USB controller) is a crate in `library/cores/`, linked into each.
- A bug in a model costs that part and nothing else: a panic ends in a finding of kind `program`, the part lets go of its pins, and the board
  goes on (`board::guard`, `board::chip_guard`). A processor borrows the board through `board::lend`, which brings it back in that case too.
- What a processor module costs: nothing while running. Whole boards need as many instructions as with the chips linked in and optimised
  with them (thin LTO): Mini-Air 6 % fewer, ESP32-S3 2 to 3 % fewer, Icey 0 to 2 % more, results the same to the bit. Chips with a core in a
  crate of its own ask for `lto = "fat"` (`[package.metadata.boardsim]`): that is 9 % for the STM32F405 and 2 % for the ESP32-S3, for 25 to 50 s of
  compiling with 0.3 GB. `crates/machine/examples/board_speed.rs` measures it, on any board, loaded or `--linked`.
- After loading, the first thing shown is: which parts are simulated, which only roughly, and which are not in the library yet.
  The board still runs with the others.
- Adding a part takes no change and no build of the base: `parts new` makes the folder from the schematic symbol, `parts check`
  tests it against its own figures.
- Speed is a requirement: loading must cost no speed while running, and starting a board must stay well below a second.

### Projects

The owner, Dec 28: "each board should be a project and have its own dir with its files for the simulation and everything saved".

Every board is a project: one folder that holds all that belongs to its simulation. Where it is, the user decides ("dont pick a home directory by default, when
dragging in kicad files or opening them also prompt for a dir the user picks"). There is no default place and none is made up.

```
<the folder the user chose>/
  board.toml        what it is: the KiCad project it comes from, programs, plugs, parts with other values. Made by the program, readable, may be edited
  programs/         firmware and bitstreams loaded into it, with where each came from and when
  library/          every part it uses that did not come with the program, copied from the user's library or put there for this board only
  memory/           contents of its flash chips, EEPROMs, processors and cards, as after the last run
  state.toml        switches, jumpers, plugs in or out, sensors' surroundings, faults, speed
  recordings/       logic and scope captures, screens, sound, serial logs, by date
  runs/             one short file per run: when, how long, programs, findings, what the board drew
  view.toml         what was open in the app, chosen nets, zoom
```

- Opening or dropping a KiCad folder or file for the first time asks for the folder of the project, before anything is written. The dialog starts where the user
  last chose one, the first time beside the KiCad project; it shows the exact path that will be made. An empty or new folder becomes the project; in a folder with other things
  a new one named after the board is made in it, and that is said. Cancel leaves nothing behind.
- The command line and MCP have nobody to ask in a window: `load` of a KiCad project without a project ends with what is missing and how to say it
  (`--project DIR`); an agent then asks its user or uses what it was told. `--temporary` runs a board without saving anything, and says so. `check` needs no project.
- Opening the same KiCad project again, from anywhere, finds its project: the program keeps a list of the known project folders in `~/.config/boardsim`, paths only. A
  project that was moved is asked for once; opening a project folder itself always works. `projects` lists them, `project new/rename/move/copy/delete` handle them; a deleted one goes to the trash.
- Saving happens by itself, there is no save button. What a real board would remember after losing power is remembered, no more and no less: memories and the
  positions of switches, not the RAM. `reset --as-new` gives a board as it comes from the factory.
- The KiCad project itself is only read, never written, and stays where it is. It is read again when it changes. If it is gone, the project says so and
  opens with the copy of its last netlist and drawing that it keeps in `source/`.
- Writing is safe: whole files, renamed into place; a crash or a full disk costs at most the last seconds and never the project. One running session per
  project; a second one attaches to it. Old runs and recordings are never deleted unasked; their size is shown.
- A project folder is complete: copied to another computer or put into git (with a `.gitignore` for the large files) it works there.
- **Own parts** are made in the user's library (`~/.config/boardsim/library`), where every board finds them. Whatever a board uses of it is copied into `library/` of its project when it is switched on, entries and
  crates, with the modules that are built already. `library/copies.toml` says where each copy came from and what it was then: as long as nobody has changed the copy, it follows the original. What was changed or put there
  by hand belongs to the project, and in a project its own library counts most (`project/src/parts.rs`).
- What the drawing does not say is told once, with `value PART 12MHz` (`--figures`, `--fitted`, `--as-drawn`), or by a click on the value in the app. It stands in `board.toml` under `[parts.Y1]`; the KiCad files stay as they are.
- Tests and examples of this repository (`boards/`) are read-only templates: running one of them makes no files in the repository.

How it is made: the crate `project` knows what lies where (`Known`: the list, plan, make, find, move; `Project`: one folder; `disk`: everything that
is asked of the operating system, the only file that a version for the browser has to replace). `control::keeper` keeps a running board in it: the
state after every command and once per second, memories every four seconds if a sum over their bytes has changed, all of it at the end, on a thread of its
own. A program may come in several files (boot loader, partition table, application): `control/src/pieces.rs` finds the address of each, from what was said (`0x8000=FILE`), a
list beside it (`flasher_args.json`, `manifest.json`), its name or what it holds, and makes one image of them; `program --plan` only says where each would go.
A processor's flash comes from `Processor::flash` and goes back as its program (`memory/U1.bin`); a memory chip through `Part::contents`; a card has
the setting `save` and the parameter `image`. A program is flashed once, when it is given to the board, and copied into `programs/`; a file that was
built anew since then is a note, not a new program. The lock `.running` tells a second program which session has the project.

**Tests stay away from the user.** `host/src/own.rs` is the only place that knows where settings, caches, notes and the trash of a user are. A program that cargo has built as a test or an
example gets others there by itself: a folder of its own in `/tmp`, and for what takes long to make `target/debug/tests`. A program that a test starts needs `BOARDSIM_APART=FOLDER` and
stops without it (`common::boardsim` in `crates/app/tests`). Neither plugs its boards into the USB of this computer unless a test says `usb connect`. `online/tests/sources.rs`, which every landing runs
first, finds whoever goes another way. Programs that are packed for others know nothing of this.

Names of files in commands are meant from the folder in which they are typed: arguments of the kinds `File` and `NameOrFile` are written out by `args::place_files` before a command goes to the program that runs the board.

### Installing on Linux

The owner, Dec 28: "once its done also make it easy to install on linux". The last step, when the rest stands; until then nothing may be built that stands in its way.

- **One download, one step, no compiler, no Rust, no KiCad.** A `.deb` for Pop!_OS, Ubuntu and Debian (double click or `apt install ./boardsim.deb`), and for every
  other distribution one archive with an install script that needs no root and puts everything under `~/.local`. Both can be removed without a trace, apart from
  the projects, which the user has put where they are.
- **What is in it:** `boardsim`, `boardsim-gui`, the library with all modules ready built, the menu entry with icon and file type, shell completions, licences of
  everything used. The datasheets are not in it (size, copyright): `parts fetch` gets the one that is asked for.
- **Virtual USB** works with the `.deb` for whoever sits at the computer, see "Other programs see a real board"; the archive prints the setup, as today.
- **Own parts with code** need Rust; the sources of the interface come along, and `parts build` says what is missing.
- **Old systems:** built against an old enough glibc (the one of Ubuntu 22.04), graphics through what the system has, X11 and Wayland.
- **Updates:** a new version keeps projects and own parts; formats carry a version and are converted, with the old file kept.
- Checked in clean virtual machines of five distributions: install, run a board, the app with Wayland and X11, USB, sleep, a newer version, remove.
- How: `tools/release.sh` builds both in a closed-off Ubuntu 22.04 (`tools/build-root.sh`, `bwrap`, no root, no network), the same bytes for the same commit and programs of examples;
  `tools/linux/` has what belongs to a desktop, `tools/linux/make.sh` puts it together, `tools/test-release.sh` tries it in `qemu`. The version stands in `Cargo.toml` only.
  KiCad keeps its files: boardsim offers itself for `.kicad_pro`, but in an entry of its own (`run-in-boardsim.desktop`) that comes after KiCad's.
- Nothing is uploaded or published without the owner's word.

### Datasheets

Every part must be checkable against its datasheet, by a person, an agent and a machine.

- The library holds the document itself, in `library/datasheets/`, once even if several parts use it, under a readable name. The entry has its
  title, revision, link and sha256. The files are part of the library on disk but not of the git history (size, and they are the makers' own).
  `parts fetch` gets missing ones from their links, or by the same hash from the Internet Archive, and refuses a file with another hash.
- Links die. `tools/check-links.py` asks all of them, slowly, and lists the dead ones. Such a link gets the address of the same document at the maker
  or a distributor, or `gone = "2026-12-28"`: then `parts show`, MCP and app say that it is dead and that the saved copy counts, and open that of the
  Internet Archive.
- Every figure in `[rules]`, every pinout and every other fact taken from a document says where: `page` (of the PDF file), `source` (table
  or section) and `quote` (the few words or numbers as printed there). Models with code cite the same way at their constants.
- `parts verify [PART]` checks this without judgement: document there, hash right, quote found on that page, value in agreement with the quote.
  What it cannot read (a scanned table, a figure read off a curve) is listed as "to be checked by eye", never as passed.
- Trust is separate from that: `assumed` has no document, `tested` agrees with its document by `parts verify` and its tests, `verified` also ran
  with a real driver. Somebody other than the author has compared the entry with the document: `checked = "date, by whom"`.
- `parts show`, MCP and page give for every figure the link and open the document at its page. Parts without a document are listed as such.

### KiCad files

boardsim reads the files themselves: `.kicad_pro`, `.kicad_sch` with its sheets, `.kicad_pcb`, of KiCad 7 and every later version. KiCad does not
have to be installed, and nothing of the program or its normal tests calls it. The `crates/kicad` reader builds the nets from the drawing
as KiCad does, and draws the board for the page. `kicad::draw_schematic` draws the sheets: paths and texts with
what each of them is, for its colour, and what it belongs to (part and pad, net, sheet), with free places for voltages and currents. Letters are our own, as wide as
KiCad's (`font.rs`). `tests/files/look` has one of everything beside what KiCad plots of it. A file newer than the versions known is read as far as possible, with a note, never
refused for its number alone. A project may lack the schematic or the board file; what is there is used. `kicad-cli` is only a reference
while developing: its netlist of the same project must equal ours.

### One set of commands

Every feature is a command in one registry (crate `control`): name, one-line description, typed arguments and result as JSON. The command
line, the MCP server (`boardsim mcp`, stdio) and the page are thin and generated or driven from it. A feature that is missing in one of
them is a bug, and a test compares them.

A running board is a session. `boardsim run` starts one; other `boardsim` calls and agents attach to it and see the same
board as the page. Results are short by default, complete on request, and errors say what to do next, so that an AI agent can load
a board, see what is missing, add parts, program, run, measure and judge it without a person.

**Serial ports of this computer** are shared as far as that is possible: `serial read` and `serial write` have a closed port only while they run, and the process that
holds a port for the console lets go of it as soon as another program opens the device, says which one, and comes back two seconds after it has closed it (`control/src/line.rs`).
**The name of a program** is that of its file until another program on the computer writes something else into the memory (`control/src/contents.rs` compares the
sectors that changed with what the file had put there); then it is "written by another program at 12:03", also after a restart.

### Hands on the board

Whatever a hand can do to the real board can be done to this one, on its picture, with the same effect on the circuit, the firmware and other programs.

- **Buttons** are pressed by pressing them on the board: closed while the mouse button, finger or key is down, open when it is let go. A second way holds one
  down (to hold BOOT while pressing RESET). **Switches** toggle or move to the position clicked, and stay. Jumpers open and close, potentiometers turn.
  The part's entry says what it is (`momentary`, `latching`, positions); an unknown button counts as momentary. Contacts bounce as real
  ones do, repeatable from the seed, and can be told not to.
- **Cables**: every connector has what fits it, plugged in or not. A click on it, or the one plug button that is always in sight, puts the USB cable in or
  pulls it out; the same for batteries, cards and modules. Pulling USB takes the supply and the data away: the board loses power if nothing else
  feeds it, and the device disappears from the computer. Connectors work without a `board.toml`: a USB socket gets a cable, a battery connector a battery.
- What can be touched looks touchable and shows its state (pressed, position, plugged in) at the place where it is. The keyboard works too.
- Commands, for the command line, MCP and page alike: `press PART [--ms N]`, `hold PART`, `release PART`, `switch PART POSITION`, `plug PART`,
  `unplug PART`. They act at once in a running session and answer with what changed.

### What a bench would show

Voltage of any net, current through any part and out of any supply, power and estimated temperature of parts, battery life, scope and
logic captures of any net, bus traffic, serial consoles, screens, LEDs with brightness, sound, what USB hosts and phones see, buttons,
plugs, sensors' surroundings, and the state of programs. Datasheet supply currents by mode belong to an entry's figures. What cannot be
known (radio, noise, transients, signal integrity) is said once, plainly, and never guessed silently.

**Displays** show what their registers say: the chip's remap commands are obeyed as the usual module has its glass (`Part::mount`). What hangs upside down on the board is turned for that
(`control/src/mounted.rs`): seen from the body that the footprint draws beside the pins, or from the order of the pins on a header that is drawn on the back. Where the drawing does
not say from which side a module comes, nothing is guessed, and somebody turns the picture: `set DS1 turned 180`, kept with the project.

### Other programs see a real board

While a board runs, its USB devices exist for the whole computer: they appear in `lsusb`, get their normal drivers and `/dev` names, and every
program can use them, a browser included. The kernel's own virtual USB port (`vhci-hcd`, USB/IP) does this. It needs one setup by the
owner as root, which the program prints and never runs itself; afterwards it works as a normal user. `exec` stays for closed-off runs
and for machines without the setup.

- They come by themselves when the board runs (`control/src/plugged.rs`; setting `simulation.usb`, `load --no_usb`). What would act on the person at the computer by
  itself stays out until `usb connect`: input devices, disks, network adapters (`usb/src/acts.rs`, by the classes in all its configurations, asked before the
  kernel sees the device, and looked at again in everything that the kernel reads after a reset). The simulated computer has these meanwhile. Nothing is said when there is no device or no setup.
- Before the computer sleeps they leave, because the driver of the port would keep it awake, and afterwards they come back. A watchdog on a thread of its own
  (`usb/src/watchdog.rs`) closes the lines of a board that hangs; those of one that dies close by themselves.
- The thread that answers the kernel must never wait for the kernel: no file of a device in `/dev` is opened there, and nothing in `/sys` is read that takes the lock of the
  device (`uevent` does on some kernels, and then the USB of the whole computer stands still).
- With the `.deb`, whoever sits at the computer needs no setup: polkit lets him start `/usr/lib/boardsim/plug-in` as root, twenty lines that load the driver and hand
  it a socket, and udev gives him the devices (`uaccess`). Nobody has to be put into a group or to log in again. Over ssh the setup is needed.

### The app

The owner, Dec 27: "get the existing work done as a rust gui app but keep online version in the plan for the future". So the main interface is a
desktop app, all in Rust (`crates/gui`, egui/eframe), in a window of its own, with no browser and no web view.

- **Its character is that of the Zed editor**, which the owner named (its character, none of its files): quiet, dense and fast. The board has the
  place that the text has there. Flat surfaces in close shades, separators of one pixel, no boxes, cards or large buttons, type of 13 points, one
  sans and one mono (IBM Plex, embedded), one accent colour. Red and amber mean a problem and nothing else. Hardly any motion.
- A thin title bar of its own: the board's name (opens the last boards), run or pause, time and speed, the USB plug. A thin status bar: at the
  left the docks and the number of problems, at the right the chosen net with its voltage and what the supplies deliver.
- Docks, all closed at first, their sizes remembered: left a list of what is on the board, right what is chosen, below the tools as tabs, only
  those that the board has something for. A click on the board opens the right one and moves nothing, because the next click may follow.
- **Ctrl+Shift+P finds everything that can be done, Ctrl+P every part, net and pin.** A command without a place of its own gets a form there, made
  from the table. Every action has a key, tooltips show it, and `Ctrl+K` changes it (`~/.config/boardsim/keys.json`).
- Problems are shown as an editor shows them: a mark at the part, the sentence under the mouse, F8 to the next.
- Two themes, dark and light, as the system has it. All colours are in one table (`theme.rs`), and a test measures their contrast.
- The app is a program of its own, `boardsim-gui`, so that `boardsim` (command line, MCP) stays small. `boardsim` without arguments opens it. The simulation
  runs in the app's process on its own thread; the board is a session like any other, so command line and agents see and use the same one.
- It also shows a board that a terminal or an agent has switched on, live: `Desk::watch` follows the chosen board, whoever runs it (`wire::follow`: after
  `{"command": "follow"}` a connection carries `Live` as parcels, as between page and worker). Everybody sees and does the same. Closing the window, or opening another
  board in it, ends only boards of the app itself; "shared" stands beside the name of the others. The start page lists what runs, also what has no project, and
  knows within half a second when a board has stopped.
- Everything it does goes through the table of commands. The test that compares command line and MCP includes the app.
- It draws only when something changes, never slows the board, starts in well under a second.

How it is made (`crates/gui`): `link.rs` has all threads and calls to `control`; the window reads what it left there and never waits. `live.rs` is the
board as built (`Board`) and as it is (`Now`), `picture.rs` and `shape.rs` turn `kicad::draw` into triangles once, `paint.rs` moves them to the
screen, `stage.rs` is the board with the mouse on it, `hands.rs` and `signs.rs` what can be touched. Files are touched in `shelf.rs`, `link.rs` and
`sound.rs` only. `cargo run -p gui --example picture -- BOARD out.png 1366x768 key:F8` draws any state of it without a window.

What the copper does is there for whoever asks, and out of sight until then. A problem with a waveform shows it below its words (`plot.rs` draws all curves). "Is it the layout?" over the problems runs `compare` (two more boards beside the running one, `control/src/compared.rs`: the same programs, memories, presses, plugs and settings at the same times, until the problems of this board have come again, 15 minutes of board time at most; what did not come is named and nothing is concluded from it) and
answers in one sentence. Signals has "Shape of an edge": what each pin and each neighbour of the net that was clicked gets. Radiation listens for half a second and shows the field with its uncertainty, the limits, and the strongest
wires, which lead to their place on the board. Surroundings has static electricity and a transmitter. "Copper of the layout or ideal wires" is in the menu Board for this board and in the settings for all.

A board that cannot show anything yet says so in one line over it, as KiCad does (`next.rs`): no power, no program, parts that the library lacks, each with a word that leads to where it is given. A board without a plug that the program
knows gets a supply as on a bench (`tools/feed.rs`): two contacts and a voltage, guessed from the names of the nets.

**A part that the library lacks** is described in the app (`describe.rs`), in a tab beside board and schematic: first what behaves like it, those models first that know its pins (`parts models --part U3 --board BOARD`), then the
text of its `part.toml` with what is wrong and what is missing beside it (`parts edit ENTRY [--text TEXT]`, half a second after the last key), its data sheet, and the pins and figures of the model. A model in Rust needs the
installed program. **Something new goes into any connector** (`connect.rs`): a supply or a module, with a wire from each of its contacts to a pin; contacts that are called alike meet (`plugs --at J3 --model Battery`, `plug NAME --model M --at J3`).

**A click is a click**, also when it fits between two pictures or the board is slower than the hand: what follows it waits for the next picture (`hands::after_a_click`), and on the board a button is down for 100 ms at least (`release --least`).

Large boards: `shape.rs` keeps every shape with fewer and fewer corners for farther away (none is off by more than a third of a pixel), lines thinner than a pixel as one row of corners, and tracks that go on from each other as one line.

**Zed's looks, KiCad's ways** (the owner, Dec 28: "kind of like zed combined with kicad ... the aesthetic and intuitiveness of zed with the similar functionality
style of kicad; stuff like settings menu for the app etc should also exist where things like zoom and theme etc would be changable"). Who knows KiCad finds his way without learning:

- The same habits: wheel zooms to the pointer, middle or right button drags, `Home` fits, `F` flips the board, a key highlights the whole net and dims the rest, `Ctrl+F`
  finds, `M`-like tools only where they make sense here. KiCad's keys are the default where both programs have the function; all can be changed.
- The same views: the board, and the schematic with its sheets, side by side or as tabs. What is chosen in one is chosen in the other (cross-probing), and both are
  live: voltages at the nets, currents at the parts, dead supplies visible.
- An appearance panel as in KiCad: layers and kinds of things (copper front and back, silkscreen, labels, cables, marks, LEDs) shown, dimmed or hidden; nets by name with a
  colour; a choice of what a click selects.
- Properties of the chosen thing at the right; the ruler; coordinates and distance under the pointer, zoom and units in the status bar (mm or mil).
- Problems as in ERC and DRC: a list with severity, click to jump there, right click to ignore one for this project (kept in the project, always shown as ignored).
- One menu button at the top left holds everything in the usual order (File, Edit, View, Board, Tools, Help) with its keys, beside the command palette; right click
  gives what fits the thing under the pointer.
- **Settings** (`Ctrl+,`, and in the menu): a window with a search field and few groups. Appearance: theme (system, dark, light), size of the interface, colours of the board (from KiCad
  or ours), what labels show. Mouse and keys: zoom and drag as in KiCad or as on a touchpad, all keys. Simulation: speed, contact bounce, plugging USB into this computer
  by itself. Library and projects: folders. Everything acts at once, has a "back to default", is kept in `~/.config/boardsim/settings.toml` and can be reached by command (`config`).

**The page** (`crates/app/web`) stays as it is for looking at a board from a phone or another computer. It gets repairs, no new features.
How it is made: plain modules in `crates/app/web`, no framework, nothing from elsewhere, under 160 kB in all. `live.js` holds the board as
it is now and `glance.js` puts it into words; `board.js` draws `kicad::draw`, or a sketch of the schematic when there is no board file;
`hands.js` is everything that can be touched; `inspect.js` is what stands beside the board, `tools.js` what opens below it. `events.rs`
sends everything once and then only what is new, ten times a second. `web/test` runs all of it without a browser: `run.mjs` does what a
person does, `picture.mjs` writes the board as an SVG file to look at. A new command needs nothing here: the search field and a form
made from the table reach it.

### Online

The same app as a page (`crates/online`, `tools/build-online.sh`): a visitor drops a KiCad project or opens an example, and the board runs in his browser. The result is
a folder for any web server, also below another address. Everything is computed on his computer; the page asks no other server for anything and needs no special headers.

- **What a browser does not have** comes from `host`: files, time on the wall, threads. On a computer these are the ones of `std`, re-exported. In a browser files are a tree in memory, the clock is that of
  the page, and work that several threads would share is done by one. Whatever also runs online takes them from there (models: `board::host`), never from `std`, where they compile and then
  fail or panic. Crates that are nothing but Linux have a stand-in: `usb/src/no_vhci.rs`, `control/src/browser/`, `gui/src/link/web.rs`, `gui/src/online.rs`.
- **One program, two instances.** The page has the window, a worker the simulation, so that the page never waits. They share no memory, which works on every server. Between them go messages
  (`control::parcel`): commands with their arguments and results as everywhere, and `Live` with what is new since the last one. `Far` (`far.rs`) is the side of the worker; it runs in tests without a browser.
- **Sessions without threads.** `Session` keeps its board on the caller's thread and `control::turn` lets time pass for so many milliseconds. `Desk::ask` gives a command and returns at once.
- **Projects** are the same folders as on a disk, below `/home`. The memory notes which pieces of 64 kB were written (`host::memory::changes`), the worker puts them into the browser's database once a second
  (`web/store.js`). A project goes out as a zip file that the installed program opens once unpacked, and comes back the same way. Shown inside another page, nothing is kept.
- **Library**: all entries are packed into the program, all models linked in. Entries are written there as in the app, and go along with the project. A model that somebody wrote himself needs the installed version, and so do USB for other programs, `exec`, sessions and MCP. Each says so where one would look for it.
- **A panic ends the simulation there**, because the standard library for browsers cannot unwind. The page says what happened, and the projects are kept. On a computer it costs one part.
- **What takes seconds** does not hold the board up. A review goes to a worker of its own with a copy of the files (`LONG` in `far.rs`), which ends with it. The copper of a board is worked out in the worker of the
  simulation, because the first signal needs it: the page says how far it is (`control::progress`), and the result is kept with the files of the page, under a key that is the same on every computer.
- **Examples** (`crates/online/examples.toml`): one table for each, packed as projects by `examples/pack.rs`; `#NAME` in the address opens one. Each is switched on for half a second first and left out if it does not come up;
  it can be given commands before (`first`), so that it arrives in that state, and it brings its copper with it. `boards/demo` and `boards/pico` are ours, drawn for this: one with its own firmware, one with MicroPython on a
  Raspberry Pi Pico. A board or program of somebody else needs his licence, and `notice` goes along with it.

Tests: `crates/online/tests/far.rs` (the worker's side, natively), `trial.mjs` with `examples/trial.rs` (a board gives the same to the bit in node and natively), `worker.mjs` (how the worker shares its time, with a stand-in for the program), `page.mjs` (the page in a browser without a window).

## Review: what the layout does

The owner, Dec 28: "also add consideration for stuff like trace width and inductange and emi and decoupling caps and differential pairs and rf whatever other stuff matters; and stuff like 90 deg traces etc, it
should not only function as simulation simulating all of these but also a very comprehensive pcb review; it should also be able to see stuff that is common conventional pcb advice but doesnt really matter anymore like certain
things related to bulk decoupling caps etc. also presets for jlcpcb and pcbway, to see if manufacturing will be an issue".

**Physics (`crates/physics`).** From the copper as it is drawn and the stackup: resistance, inductance (with its return path), capacitance and impedance of every trace, via, plane and pair. With it
- direct current: voltage drop and heating of traces, vias, planes and pads at the currents the simulation measures (IPC-2152 with its limits, not the old IPC-2221 curves alone);
- supplies: impedance of every rail over frequency from its capacitors (value under bias, ESR, ESL), their mounting and the planes, against what the chips draw in how short a time; ringing and drop as a waveform;
- fast signals: rise time against length, impedance along the path, reflections, crosstalk to neighbours, skew and coupling of pairs, return path over gaps, plane changes and layer changes;
- switching supplies: the loops that carry the fast current, their inductance and ringing;
- radiation: estimated field at 3 m of loops and cables from the currents and edges that really occur, against the limits of CISPR 32 / FCC class B, always with its uncertainty;
- radio: feed line impedance and match, keep-out and ground around antennas, crystals.
Numbers come from formulas with a named source and from a small field solver (2D cross-sections), checked against published values. The simulation uses them where they change the result: series resistance and inductance of rails and
signals, drop at the pins, delay. What the real firmware does (which clock, which edges, which currents) is the input; that is what other checkers do not have.

**Review (`crates/review`).** One list for a board, worst first, each point with: what it is about, the number found, the number that counts, how sure that is, where on the board (jump there), and whether it
**matters here**, **is fine**, or **does not matter here although it is often advised**. The last group is as important as the first: the review knows the common advice, says plainly when it does not apply to this board, and proves it
with the number (corners of 90 degrees at these edges, three sizes of capacitor per pin, bulk capacitors by rule of thumb, split ground planes, matching lengths of slow signals, thermal reliefs, stitching everywhere...). No point without a number or a reason; no
advice "because one does it so". Rules are general and few in kind; every rule names its source and its limits, and is tested on boards that are known to be good and on ones with the fault put in.
Areas: supplies and decoupling, currents and heat, fast signals and pairs, radiation and return paths, radio and antennas, crystals, analog and references, protection (ESD, surge, polarity), voltages and distances, connectors and mechanics, test and repair, assembly, manufacturing.

**Makers (`library/makers/*.toml`).** What a manufacturer can do, as data with link and date of the page it was read from: JLCPCB and PCBWay, each with its service levels (layers, copper, standard and advanced), and any other a user adds. Lines and gaps, drills, rings,
mask bridges, silkscreen, distance to the edge, slots, castellations, thickness, sizes, stackups with their impedance, special processes; for assembly the smallest parts, spacing, sides, fiducials. A board is checked against the chosen maker: cannot be made, costs extra, near the
limit, fine.

The review is a command (`review`, with `--maker`), a tab in the app with marks on the board, and a report as one page. It says what it cannot judge.

**What the verdict rests on.** "Do not order it like this" stands only for what the maker refuses or what will not work, and never for a rough number. Every limit in `library/makers` says what the maker does beyond it
(`beyond`: refused, asks, poor, chosen in the order), with his words where a page has them. "Ready to order" needs that all currents of the chips are known; else it is "No fault found, but not all could be judged". A review of some areas gives no
verdict on the board, only what it looked at; a fault found there still stops the order.

**What `check` knows** the review knows too (`review::Fault`): the errors of the running board, or of the board looked over without its programs if it has not run for 1.5 s, stop the order, one remark each, but for what a rule has said itself and what
follows only from a plug that is not in. If nothing supplies the board there, it says that nobody knows whether it starts.

**A good word goes away with the fault that it denies.** `tests/praise.rs` puts the fault into a good board for each area. What nobody has looked at is not praised with the rest: supplies, sockets and voltages are named or counted as far as they are
known, parts that are left out (in the board file or the schematic) count as absent, and lines of USB are found by the names of nets and pins, whatever the socket is called.

**Currents that nobody knows** (`currents.rs`). A chip's current is stated by somebody (`--amps "U2=4"`, a field in the tab; the project keeps it in `currents.toml`), measured in the run, or a figure of its entry (`run_ma`, `peak_ma`,
`supply_amps`); kinds of chips that take milliamperes (logic, memories, sensors) count with 5 mA. Every other one is not known, and so is what regulators, coils and beads pass on to it. Nothing good is said about such a supply: heat, lost voltage, dips
and spare capacitors stand under "not judged", with the parts and with what the drawn copper carries to each until it is 20 °C warmer or takes 2 % of the voltage, so that a person can answer at once. Faults that known currents already make are said all the same, and
so is a supply without any capacitor.

**What the run answers.** With programs and the copper in the circuit (`Fabric::copper_run()`), inputs that took a false edge, dips and the field replace the estimates, but only for lines on which something was sent. Radiation from
the drawing alone is at most a minor remark: the estimate is wrong by ten decibels at best.

### The crate `physics`, as built

It depends on `kicad` (`Layout`) and nothing else, knows no part numbers and gives no advice. Positions are in millimetres and say so in their names, results are in SI units. Every result for people is a `Value`:
number, range (about nine cases of ten), unit, `Method` with `title`, `source`, `limits`, `error`, and `outside` if the input lies beyond the limits. What the board file does not say is in `Copper::assumed()`.

| Module | What it answers |
|---|---|
| `stack`, `copper` | layers with what had to be assumed; the copper sorted by net, areas as a raster of 0.1 mm; `around(track)`: planes above and below, copper beside, piece by piece; `breaks(net)`: where the return path is interrupted; `Graph`: a net as pieces between joints |
| `direct` | network of tracks, vias and areas (finite elements, small at pads and edges), solved exactly: resistance between pads, flow, density of current, heat |
| `heat`, `spread` | rise and capacity of tracks and vias by the curves of IPC-2152, times what planes, board and length change; a thermal pad to the air |
| `field`, `line`, `way`, `feed` | cross-sections by the method of moments (5 ms, 0.5 %; for whole boards a quicker mesh, 2 %); lines and pairs of the board or of any stackup, width for an impedance; the way from pad to pad, skew, match of a feed line, capacitance of a net |
| `transient`, `wiring` | nets as circuits of lines, over series parts; `answer`: what an edge of a volt does at every pad, on the neighbours, in the driver, and its magnetic moment; traces on different layers couple too if no area lies between them; `pair_eye`: the worst eye of a pair |
| `supply`, `rail`, `capacitor` | loops and mounting of capacitors; a supply as a network taken apart into modes: any time step exact in under a microsecond, impedance, resonances, sag; capacitance under voltage, inductance of bodies |
| `gap`, `radiate` | the way around a gap in a plane; spectrum of an edge, field of traces, gaps and cables at 3 m, limits of CISPR 32 and FCC class B, voltage from an outside field |
| `radio` | `Copper::antennas` finds modules, ceramic antennas, antennas drawn as copper, sockets and coils; `surroundings`: free area, nearest copper, edge, size of the ground; `response`: a drawn antenna solved over frequency (impedance, efficiency, gain); `standing`: what the board does to the antenna of a module; `coil`: inductance, resistance, own capacitance, metal beside it, tuning; `network`: matching networks with real parts; `path`, `radios`, `to_air`: from the pin to the air in dB; `range`: power at a distance and reach |
| `converter` | the switched loop of a converter from its pads (inductance, how the capacitors share it, moment), ringing, spike, ripple at every place of the output, field near and far |
| `ferrite` | a bead from its name, with what is left of it under current |

Proof is in the tests: Cohn's exact striplines, conformal mapping for coplanar lines (0.5 to 1 %), Hammerstad and Jensen, Kirschning and Jansen, a result of JLCPCB's calculator, the fits of Brooks and Adam to IPC-2152 with
their 3D simulations (6 %), resistor networks and discs on sheets with known answers, ngspice 42 for a branched net and for crosstalk (`.tools/ngspice`), Maxim's measurements of capacitors under voltage.

**Antennas** are cut into plates along their edges and solved with the full field (partial elements, up to 480 plates, 0.1 to 0.5 s of processor time for a frequency). The board is a wide sheet by image charges; what
is missing beyond its edge is taken away in first order, with a factor from a boundary element solution. Against designs of makers with measurements (TI DN023 and DN024 with the ground they give, Cypress AN91445 with an assumed one) the resonance comes out 1 to 6 % too low, 3 % in
the mean; that is corrected, and 4 % are given as the doubt. DN024 has 19 + j1 Ω at 868 MHz where 30 + j11 Ω was measured, and 92 % efficiency where 98 % were. How deep a match is cannot be compared for boards that are small against the
wave: the cable of the measurement sends too. **The antenna of a module is not drawn anywhere**, so a stand-in of the same size says what the board adds; that was not compared with measurements. **Coils**: 1 % against sums
over rings, 2 % against Mohan's formulas; a plane under the coil 1 % against its mirror image.

**Figures of parts** stand in the entries under `[rules]`: `i2c_max_hz`, the fastest clock, which the board compares with what the master has set (SPI chips have `spi_max_hz` in their models); `pin_pf` from data sheets, `rise_ns` of the logic families from TI's IBIS models (0.4 to 1.7 ns for CMOS, 3.2 for LS, 4.8 for LV-A), `source_nh` of regulators from the load
steps in their data sheets: 80 nH for a TLV757P, 160 µH for an XC6206, whose voltage falls by half a volt for 39 mA.

Not in it: coupling of more than about a third (the victim does not act back), dispersion, resonances of plane pairs, bond wires and packages beyond one inductance, shields and cases, antennas that are curved or drawn at several angles at once, chips with two
radio pins and a balun, heat of several parts at once. Radiation is right within ten decibels at best.

### The copper in the running circuit

`board` runs the circuit and knows no layout, `physics` knows copper and no circuit; `crates/circuit` makes the one for the other. `circuit::lay(&loaded, fabric)` gives the
fabric a `board::Copper`, worked out on a thread of its own and kept in `~/.cache/boardsim/copper` (by a hash of the board file, the parts and what feeds the supplies). Without a layout, or with
`physics = "ideal"` under `[board]`, wires are ideal and none of this costs anything.

- **Edges** (`wires.rs`). Who drives a wire, how strongly, and whether it was driven or let go decides what arrives. That is asked once and kept (`Way`): for each listening pin the delay and the further changes, for each
  neighbour what it sees while its wire rests low or high, held by an output or by a resistor only. A wire where nobody could tell the difference costs one comparison per edge (`Net::calm`). Up to 5 ns
  an edge is told at once with its own time stamp; later ones come by a timer, and are forgotten if the wire goes back before.
- **An input** switches in the middle between its two limits with 0.2 V of hysteresis and does not see pulses under 1 ns (`copper::Input`). That is a usual chip, not the worst one of the data sheet.
- **Transfers in one piece** (`transfer.rs`). For each kind (pins, clock, mode, data lines) the clock is played through the wires once. The result says which bit is on the wire at each clock that the chip sees, and which of the
  chip's bits the master takes. If that is not one for one, bytes are put together from it: a clock that rings gives the chip a byte for every eight clocks it sees. UART characters and I2C bytes: ones (or zeros)
  that come later than the middle of a bit are lost. What was worked out is kept under all that it
  depends on, how strongly the pins drive and who pulls among it: many a program clocks a chip before its pins are set up. Clocks that run by themselves arrive with the number of periods that a listener sees.
- **Supplies** (`rails.rs`). A supply net is a linear network of regulator, capacitors as mounted, copper, and chips with their die. It is on top of the solver, which has the voltages at rest. When a chip takes another current
  it is advanced, and if no chip can come near its limit that was all. Otherwise the dip is shown to `rail_ok` (power on or off), `Fabric::volts` and `Fabric::lowest_volts` (for processors, which look at their supply every half millisecond), at the
  moment it is deepest and until it is over; never to the solver. A chip's current changes within 0.1 µs. `Fabric::volts_now` is what a converter samples: with every dip and the ripple of switching regulators.
- **Ground bounce** (`bounce.rs`): counted only for chips whose outputs together could lift their ground by half a volt.
- **Radiation** (`noise.rs`). Edges are counted per wire and kind of transfer. `Fabric::spectrum` makes a spectrum of them when somebody asks: waveform of the edge, loop of the wire, and the cables that are plugged in, in dBµV/m at 3 m with its range.
- **The scope** (`probe.rs`) shows an edge as it arrives at a listening pin, to the nanosecond, when the board has its copper.
- **From outside** (`shock.rs`). A field that wires and cables pick up, and discharges into contacts, which reach the chips on the wire and, by coupling, its neighbours.

The first start of a board takes some seconds and says how far it is (`circuit::Work`, `control::progress`); `--physics ideal` leaves the copper out for one run, and `check` never waits for it. What is kept on
disk is read back before its first use too, so a result never depends on where it came from. When a formula changes, `store::VERSION` counts up. Without threads (in a browser) wires stay ideal until somebody
puts `Circuit::signals` in.

`boards/long-clock` is the example: an ESP32-S3 reads a flash chip over a clock line of 33 cm, which works with ideal wires, fails really, and works with 100 Ω behind the processor.

Commands: `physics [real|ideal]`, `compare` (what goes wrong only ideally, only really), `edge NET`, `spectrum`, `strike NET`, `field`. Findings of it are of the kinds `signal`, `power` and `limits`, with the waveform as evidence (`Evidence::curve`). `cargo run -p e2e --example compare -- boards/x`
runs a board with and without copper and shows what only one of them finds.

What a pin is like is asked from the entry first; usual values with their source are in `circuit::figures`. All are optional figures under `[rules]`:

| Figure | Meaning | Without it |
|---|---|---|
| `peak_ma` | what a processor takes from its supply at full work, its radio included; the review asks for it | the current counts as not known |
| `pin_pf` | capacitance of an input | 5 pF, plug-ins 12 pF with their wire |
| `rise_ns` | an output's edge from 0 to 100 % without load | processors 3 ns, chips with a clock limit 0.15 of its period, at most 10 ns, logic 0.6 ns |
| `setup_ns`, `valid_ns` | data before the clock, clock to output of a bus | 0.2 and 0.35 of the shortest period |
| `die_nf`, `pin_nh` | capacitance behind the supply pins, inductance of a ground pin | 10 nF processors, 1 nF others; by package |
| `source_nh` | output of a regulator as an inductance above its bandwidth | 300 nH for LDOs, 1000 nH for converters |
| `switching_hz`, `coil_uh` | converter | 1 MHz, 2.2 µH or the value of the coil |
| `cable_m` | cable of a plug-in | 1 m for USB and monitors, else 0.1 m |

Not in it: traces on different layers do not couple; where more than about a third couples, the neighbour gets some tenths too much; USB data, I2S and PDM are not checked and not in the spectrum; inrush when the board is switched on; heat.

## Fourth stage: any board, anywhere

The owner, Dec 28: "go as far as you can ... i'd like it to fully work. as a last step add to the plan to also create the online version, multiple themes, and a site explaining
this app (in the same style as zed's site, with graphics etc from the gui). and also add a few more boards like the icepi-zero and a 3d printer motherboard and a few more online, to
see if it simulates those properly and if it cant add the functionality. test everything end to end finally from the site and the online version to install to a new board it hasnt seen yet to
all the things to a differnet program that would detect that board plugged in". It holds for all of it: general parts and models, never a case for one board.

1. **Boards of other people** (`boards/<name>/`, open hardware in KiCad, source and licence noted, files fetched and not committed). They are the test whether the simulator is general: Icepi Zero (ECP5 FPGA),
   iCEBreaker (iCE40, FT2232H), a 3D printer motherboard with its real firmware (STM32F4, TMC drivers, heaters, thermistors), an RP2040 board, an AVR board. For each: loads without a
   word from us, what the library lacks is added in the general way, real public firmware runs, its USB device is there for other programs, faults act as they should.
2. **What they need**: processors ECP5, RP2040 and other Cortex-M chips (more STM32 families from one common base), AVR; HDMI/DVI pictures, SDRAM, stepper drivers with motors, heaters and
   thermistors that belong together, SD over SDIO, common sensors and supplies.
3. **Themes**: several, all from one table of colours that a user can copy and change (`~/.config/boardsim/themes/*.toml`): two of our own, dark and light, some known free palettes with
   their licence, high contrast. The board follows its own colours or the theme's.
4. **Installing** as described above.
5. **Online version**: the app compiled to WebAssembly, the library linked in, everything computed in the visitor's browser, nothing sent anywhere. Drop a KiCad project or open an example; programs from a
   file; projects live in the browser's storage and can be downloaded as a folder that the installed app opens. Left out and said so: USB for other programs, `exec`, MCP.
6. **The site** (`site/`, static, small, no tracking, nothing from other servers): what it is, shown rather than told, in the manner of zed.dev, that is large calm type, much room, one idea at a time, real pictures and short
   clips of the app instead of drawings of it; our own words, colours, type and pictures, nothing copied. Try it online, download, how it works, the boards that run, for AI agents, the honest list of what is not simulated, documentation. It is served locally for
   the owner to look at; it goes on the internet only by his word.
7. **End to end, last of all**, by somebody who has built none of it, on a clean system without our sources: from the site, by the online version and by the installer, with a board nobody here has seen; add what the library
   lacks as a user or an agent would, run real firmware, press, plug, measure, record; then other programs that know nothing of boardsim (flasher, serial terminal, the maker's own tool) must find the
   board as they find a real one; close, open again, everything is there; remove it without a trace. What fails is repaired and the whole run is repeated.

## Acceptance

Nothing here may be special-cased for a board: a board name, reference or net name of these boards must not appear in the
code of any crate except in tests, and everything board-specific is in `boards/<name>/board.toml`.

**Icey** (`~/coding/icey`; its `firmware/README.md` records what the real board did, which makes it the reference).

- `iceyprog.py sram blink/top.bin`, unmodified, configures the FPGA; CDONE rises; LED1 blinks; the RGB LED cycles; LED2 goes off.
- Flash boot fails as on the real board: programmed flash, CRESET released, the FPGA clocks SCK, retries, and CDONE never
  rises, with a finding that says why (data lines crossed). With the two lines swapped back (`--fault`) it boots.
- `iceyprog.py id` gives `ef 40 18`; `flash` writes and verifies; stock `iceprog` pin mapping never configures the FPGA.
- `uart_flash` + `test.py`: echo, flash ID `ef 40 18`, button. `flashtest.py`: quad matches single.
- `hwtest.py` `bus`, `sd`, `sdwrite`, `usb`, `button`, `rgb`, `led3`, `sw3`: MAX3421E revision 0x13, a card, a keyboard.
- VGA: `vga_demo` shows the pictures in `examples/icestudio/vga_demo_preview`, 640x480 at 31.3 kHz and 59.7 Hz; RGB0 is red,
  RGB1 blue, RGB2 green. `life.ice` is bit-exact against NumPy (`life.py`).

**Ultisense** (`~/coding/ultisense`): ESP32-S3-WROOM-1, a power path, and sensors.

- `firmware/firmware.ino`, built unmodified with arduino-cli, boots through the real boot ROM and second stage bootloader and
  prints readings from SHT41, SGP40, TCS3400 and QMC6309 that match what the sensors were set to, once per second, on the
  USB serial port. The NFC tag then holds what the firmware really writes: a record that a phone reads as `http://darsh.app`
  followed by the bytes FE 00 00, because it announces 13 bytes of payload for 10 and uses prefix code 03 (`https://` is 04).
  The simulator shows what the phone reads.
- Test sketches do the same for the IMU, display, port expander, card, microphone and speakers.
- USB and battery supply, charging, and both missing: the rails and the status LEDs follow.
- Faults act as on a bench: SDA and SCL swapped, a missing pull-up, a sensor removed.

**Mini-Air** keeps passing everything it passes now, at the same speed.
