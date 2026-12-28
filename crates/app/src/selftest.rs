//! `boardsim test`: boots the firmware, then asks it over USB what it sees and compares that with the truth.
use crate::check;
use crate::console::{self, MILLISECOND, Wire};
use crate::knobs::Knobs;
use crate::machine::Target;
use crate::motion::{Felt, Motion, Mount, Steer};
use crate::record::snapshot;
use crate::sim::Built;
use crate::view;
use board::{Finding, Ns, Severity};
use msp::messages::{Attitude, BatteryState, BoardInfo, DetectedSensors, FcVariant, FcVersion, RawGps, Rc, StatusEx};
use msp::{Client, Error, Link};
use serde::Serialize;
use serde_json::{Value, json};
use std::process::ExitCode;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Verdict {
    Ok,
    Fail,
    /// Nothing to test: the part is not on this board.
    Absent,
    /// Cannot be judged because of another failure.
    Skipped,
}

#[derive(Debug, Serialize)]
struct Row {
    name: &'static str,
    verdict: Verdict,
    detail: String,
}

/// The board as a serial port. Waiting for an answer is what makes simulated time pass.
struct Bench<'a> {
    built: &'a mut Built,
    knobs: Knobs,
    motion: Motion,
    mount: Mount,
}

/// MSP_DATAFLASH_SUMMARY: flags (1 ready, 2 supported), sectors, bytes, bytes used.
const DATAFLASH_SUMMARY: u16 = 70;
/// MSP_OSD_CONFIG, with these flags in its first byte (`OSD_FLAGS_*` in Betaflight's msp.c).
const OSD_CONFIG: u16 = 84;
const OSD_DETECTED: u8 = 1 << 5;
const OSD_IS_DIGITAL: u8 = 1 << 6;

/// Time for the firmware's filters and attitude estimate to follow a change.
const SETTLE_MS: u32 = 1500;
/// Largest lean the firmware may be off by, in degrees.
const LEAN_ERROR: f32 = 4.0;

impl Bench<'_> {
    fn pass(&mut self, ms: u32) -> Result<(), String> {
        for _ in 0..ms.div_ceil(5) {
            let felt: Felt = self.motion.advance(5 * MILLISECOND);
            self.knobs.feel(self.built.sim.as_mut(), felt, self.mount);
            self.built.sim.run_for(5 * MILLISECOND)?;
        }
        Ok(())
    }
    /// State of the first part with this model.
    fn part(&mut self, model: &str) -> Option<(String, Value)> {
        let reference = self.built.spec.parts.iter().find(|p| p.model == model)?.reference.clone();
        let state = self.built.sim.describe()["parts"][reference.as_str()].take();
        Some((reference, state))
    }
    /// Missing power, or the first finding that names the part.
    fn hardware_problem(&mut self, model: &str) -> Option<String> {
        let (name, part) = self.part(model)?;
        if part["powered"] == false {
            return Some(format!("{name} has no power"));
        }
        let pin_of_it = format!("{name}.");
        let about_it = |f: &Finding| f.refs.iter().any(|r| *r == name || r.starts_with(&pin_of_it));
        let mut all = findings(&self.built.sim.describe());
        all.retain(|f| f.severity != Severity::Info && about_it(f));
        all.into_iter().max_by_key(|f| f.severity).map(|f| f.message)
    }
    fn set(&mut self, model: &str, key: &str, value: &Value) -> Result<(), String> {
        let part = self.built.spec.parts.iter().find(|p| p.model == model).ok_or("not on this board")?;
        self.built.sim.set(&part.reference, key, value)
    }
}

impl Link for Bench<'_> {
    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        Wire(self.built.sim.as_mut()).send(data)
    }
    fn receive(&mut self, ms: u32) -> Result<Vec<u8>, String> {
        Wire(self.built.sim.as_mut()).receive(ms)
    }
}

type Fc<'a> = Client<Bench<'a>>;
type Outcome = Result<(Verdict, String), Error>;

struct Question {
    name: &'static str,
    /// The part this is about.
    model: &'static str,
    ask: fn(&mut Fc) -> Outcome,
    /// How long a good answer may take to appear: filters settle, the GPS search tries one speed after another.
    patience_ms: u32,
    /// Why this cannot work without a gyro, if so.
    needs_gyro: Option<&'static str>,
}

/// Betaflight starts the gyro, filter and PID tasks only with a gyro. The receiver is read from the same loop.
const LOOP_IS_OFF: &str = "not checked: without a gyro Betaflight does not run its control loop";
const RADIO_IS_OFF: &str = "not checked: without a gyro Betaflight does not read the receiver";
const MOTORS_ARE_OFF: &str = "not checked: without a gyro Betaflight does not drive the motors";

pub fn run(target: &Target, seconds: f64, as_json: bool) -> Result<ExitCode, String> {
    if !(seconds.is_finite() && seconds > 0.0) {
        return Err("--seconds must be a positive number".into());
    }
    let loaded = target.load()?;
    let mount = Mount::find(&loaded.layout, &loaded.spec).unwrap_or_default();
    let mut built = target.start(&loaded)?;
    let clock = Instant::now();
    let mut rows = Vec::new();
    if let Some(script) = &target.settings {
        rows.push(match built.notice.take() {
            None => Row {
                name: "Settings",
                verdict: Verdict::Ok,
                detail: format!("{} lines from {}", script.lines.len(), script.name),
            },
            Some(detail) => Row { name: "Settings", verdict: Verdict::Fail, detail },
        });
    }
    let boot = console::wait_for_port(built.sim.as_mut(), (seconds * 1e9) as Ns);
    let booted = boot.is_ok();
    rows.push(match boot {
        Ok(ns) => Row { name: "Boot", verdict: Verdict::Ok, detail: format!("USB port open after {:.2} s", ns as f64 / 1e9) },
        Err(detail) => Row { name: "Boot", verdict: Verdict::Fail, detail },
    });
    let mut settled = Vec::new();
    if booted {
        let knobs = Knobs::find(&built.spec);
        let bench = Bench { built: &mut built, knobs, motion: Motion::default(), mount };
        let (answers, before_the_end) = ask(&mut Client::new(bench));
        rows.extend(answers);
        settled = before_the_end;
    }
    rows.push(video(&mut built));

    let describe = built.sim.describe();
    let findings: Vec<Finding> = findings(&describe).into_iter().filter(|f| !has_passed(f, &settled)).collect();
    let errors = findings.iter().filter(|f| f.severity == Severity::Error).count();
    let failed = rows.iter().filter(|r| r.verdict == Verdict::Fail).count();
    let passed = errors + failed == 0;
    let simulated = built.sim.now() as f64 / 1e9;
    if as_json {
        let speed = simulated / clock.elapsed().as_secs_f64();
        let report = json!({
            "board": built.spec.name, "faults": built.spec.faults, "passed": passed, "rows": rows,
            "findings": findings, "simulated_seconds": simulated, "speed": speed, "status": built.sim.status(),
        });
        println!("{report:#}");
    } else {
        println!("{}\n", built.spec.name);
        built.spec.faults.iter().for_each(|fault| println!("With fault: {fault}"));
        for row in &rows {
            let mark = match row.verdict {
                Verdict::Ok => "ok",
                Verdict::Fail => "FAIL",
                Verdict::Absent | Verdict::Skipped => "-",
            };
            println!("  {:<12} {mark:<5} {}", row.name, row.detail);
        }
        println!("\n{}", check::list(&findings.iter().collect::<Vec<_>>()));
        println!(
            "{simulated:.1} s simulated in {:.1} s. {}",
            clock.elapsed().as_secs_f64(),
            if passed { "Passed." } else { "Failed." }
        );
    }
    Ok(ExitCode::from(u8::from(!passed)))
}

const UART_MISMATCH: &str = "uart-mismatch";

/// A UART that heard the wrong speed for a while and then not again was only searching: Betaflight tries one GPS
/// speed after the other until it understands the module.
fn has_passed(finding: &Finding, settled: &[Finding]) -> bool {
    finding.code == UART_MISMATCH && settled.iter().any(|f| f.refs == finding.refs && f.count == finding.count)
}

/// Findings travel as JSON, because that is how a `Sim` describes itself.
fn findings(describe: &Value) -> Vec<Finding> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let list = describe["findings"].as_array().map_or(&[][..], Vec::as_slice);
    list.iter()
        .map(|f| {
            let severity = match f["severity"].as_str() {
                Some("error") => Severity::Error,
                Some("warning") => Severity::Warning,
                _ => Severity::Info,
            };
            let code = if f["code"] == UART_MISMATCH { UART_MISMATCH } else { "" };
            Finding {
                refs: f["refs"].as_array().map_or_default(|r| r.iter().map(text).collect()),
                first_ns: f["first_ns"].as_u64().unwrap_or(0),
                count: f["count"].as_u64().unwrap_or(1),
                ..Finding::new(severity, code, &[], &[], text(&f["message"]))
            }
        })
        .collect()
}

/// The answers, and the findings as they were before the last check.
fn ask(fc: &mut Fc) -> (Vec<Row>, Vec<Finding>) {
    let question = |name, model, ask, patience_ms, needs_gyro| Question { name, model, ask, patience_ms, needs_gyro };
    let questions = [
        question("Firmware", "STM32F405", firmware as fn(&mut Fc) -> Outcome, 0, None),
        question("Gyro", "ICM42688P", gyro, 0, None),
        question("Control loop", "STM32F405", control_loop, 0, Some(LOOP_IS_OFF)),
        question("Barometer", "BMP280", barometer, 0, None),
        question("Compass", "Qmc5883l", compass, 0, None),
        question("Flash", "W25Q128", flash, 0, None),
        question("OSD", "AT7456E", osd, 3000, None),
        question("Battery", "Battery", battery, 4000, None),
        question("Receiver", "CrsfReceiver", receiver, 3000, Some(RADIO_IS_OFF)),
        question("GPS", "GpsUblox", gps, 12_000, None),
        question("Motors", "Esc4in1", motors, 0, Some(MOTORS_ARE_OFF)),
    ];
    if let Err(error) = console::wait_for_answer(fc) {
        let detail = format!("the USB port is open, but {error}");
        return (vec![Row { name: "Firmware", verdict: Verdict::Fail, detail }], Vec::new());
    }
    let has_gyro = fc.get::<DetectedSensors>().is_ok_and(|s| s.gyro_name() != "NONE");
    let mut rows = Vec::new();
    let mut settled = Vec::new();
    for Question { name, model, ask, patience_ms, needs_gyro } in questions {
        settled = findings(&fc.link().built.sim.describe());
        let (verdict, detail) = match needs_gyro {
            Some(reason) if !has_gyro => (Verdict::Skipped, reason.to_owned()),
            _ => patiently(fc, ask, patience_ms).unwrap_or_else(|error| (Verdict::Fail, error.to_string())),
        };
        // What is wrong with the part itself explains more than what the firmware makes of it.
        let detail = match fc.link().hardware_problem(model).filter(|_| verdict == Verdict::Fail) {
            Some(problem) if name == "OSD" => format!("{problem}. Also, {detail}"),
            Some(problem) => format!("{detail}: {problem}"),
            None => detail,
        };
        rows.push(Row { name, verdict, detail });
    }
    (rows, settled)
}

/// Asks again until the answer is good or time is up.
fn patiently(fc: &mut Fc, ask: fn(&mut Fc) -> Outcome, patience_ms: u32) -> Outcome {
    const PAUSE_MS: u32 = 250;
    let mut waited = 0;
    loop {
        let answer = ask(fc)?;
        if answer.0 != Verdict::Fail || waited >= patience_ms {
            return Ok(answer);
        }
        fc.link().pass(PAUSE_MS).map_err(Error::Link)?;
        waited += PAUSE_MS;
    }
}

fn judge(good: bool, detail: String) -> (Verdict, String) {
    (if good { Verdict::Ok } else { Verdict::Fail }, detail)
}

fn absent() -> (Verdict, String) {
    (Verdict::Absent, "not on this board".into())
}

fn firmware(fc: &mut Fc) -> Outcome {
    let FcVariant(variant) = fc.get()?;
    let version: FcVersion = fc.get()?;
    let info: BoardInfo = fc.get()?;
    let version = version.text.unwrap_or_else(|| format!("{}.{}.{}", version.year, version.month, version.patch));
    Ok(judge(true, format!("{variant} {version} on {} ({})", info.board, info.target)))
}

fn control_loop(fc: &mut Fc) -> Outcome {
    let StatusEx(status) = fc.get()?;
    let hz = fc.link().built.first_status()["hclk_hz"].as_f64().unwrap_or(0.0);
    let detail = format!("every {} us, load {} % at {:.0} MHz", status.cycle_us, status.load_percent, hz / 1e6);
    Ok(judge(status.cycle_us > 0, detail))
}

/// Right chip, and the attitude follows the board the right way round.
fn gyro(fc: &mut Fc) -> Outcome {
    if fc.link().part("ICM42688P").is_none() {
        return Ok(absent());
    }
    let name = fc.get::<DetectedSensors>()?.gyro_name();
    if name == "NONE" || name == "AUTO" {
        return Ok(judge(false, "the firmware found none".into()));
    }
    fc.link().pass(SETTLE_MS).map_err(Error::Link)?;
    let mut seen = Vec::new();
    for tilt in [[20.0, 0.0], [0.0, 20.0]] {
        fc.link().motion.steer(Steer { tilt: Some(tilt), rates: None });
        fc.link().pass(SETTLE_MS).map_err(Error::Link)?;
        let now: Attitude = fc.get()?;
        // Betaflight counts nose down as positive pitch.
        seen.push((tilt[0] as f32, tilt[1] as f32, now.roll_deg, -now.pitch_deg));
    }
    fc.link().motion.steer(Steer { tilt: Some([0.0, 0.0]), rates: None });
    fc.link().pass(SETTLE_MS).map_err(Error::Link)?;
    let wrong = seen.iter().find(|(roll, pitch, r, p)| (roll - r).abs() > LEAN_ERROR || (pitch - p).abs() > LEAN_ERROR);
    match wrong {
        None => Ok(judge(true, format!("{name}, follows the board"))),
        Some((roll, pitch, r, p)) => Ok(judge(
            false,
            format!(
                "{name}, but with the board at roll {roll:.0}, pitch {pitch:.0} the firmware says roll {r:.0}, pitch {p:.0}: check GYRO_1_ALIGN"
            ),
        )),
    }
}

fn barometer(fc: &mut Fc) -> Outcome {
    if fc.link().part("BMP280").is_none() {
        return Ok(absent());
    }
    let name = fc.get::<DetectedSensors>()?.baro_name();
    Ok(judge(!matches!(name, "NONE" | "AUTO" | "not supported"), found(name)))
}

fn compass(fc: &mut Fc) -> Outcome {
    if fc.link().part("Qmc5883l").is_none() {
        return Ok(absent());
    }
    let name = fc.get::<DetectedSensors>()?.mag_name();
    Ok(judge(!matches!(name, "NONE" | "AUTO" | "not supported"), found(name)))
}

fn found(name: &str) -> String {
    if matches!(name, "NONE" | "AUTO") { "the firmware found none".into() } else { name.into() }
}

fn flash(fc: &mut Fc) -> Outcome {
    if fc.link().part("W25Q128").is_none() {
        return Ok(absent());
    }
    let reply = fc.call(DATAFLASH_SUMMARY, &[])?;
    let word = |at: usize| reply.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let bytes = word(5);
    if bytes == 0 {
        return Ok(judge(false, "the firmware found none".into()));
    }
    Ok(judge(true, format!("{} MB, {} kB used", bytes >> 20, word(9) >> 10)))
}

fn osd(fc: &mut Fc) -> Outcome {
    let Some((name, _)) = fc.link().part("AT7456E") else { return Ok(absent()) };
    let flags = fc.call(OSD_CONFIG, &[])?.first().copied().unwrap_or(0);
    if flags & OSD_IS_DIGITAL != 0 {
        // Betaflight also ends up here when it looked for the chip and got no answer, so ask what is configured.
        let mut cli = fc.cli()?;
        let device = cli.run("get osd_displayport_device")?;
        let system = cli.run("get vcd_video_system")?;
        cli.leave()?;
        let chosen = |answer: &str, value: &str| answer.lines().any(|l| l.trim_end().ends_with(&format!(" = {value}")));
        let detail = if chosen(&device, "MSP") || chosen(&system, "HD") {
            format!(
                "the firmware is set to a digital (MSP) OSD and never uses {name}; fix in its CLI: \
                 set osd_displayport_device = AUTO, set vcd_video_system = AUTO, save"
            )
        } else {
            format!("the firmware looked for {name} and got no answer")
        };
        return Ok((Verdict::Fail, detail));
    }
    if flags & OSD_DETECTED == 0 {
        return Ok((Verdict::Fail, "the firmware found none".into()));
    }
    let Some((_, state)) = fc.link().part("AT7456E") else { return Ok(absent()) };
    let on = state["state"]["osd_on"].as_bool().unwrap_or(false);
    Ok(judge(on, if on { format!("{name} found and drawing") } else { format!("{name} found, but it draws nothing") }))
}

fn battery(fc: &mut Fc) -> Outcome {
    let Some((_, pack)) = fc.link().part("Battery") else { return Ok(absent()) };
    let real = pack["state"]["terminal_volts"].as_f64().or(pack["state"]["volts"].as_f64()).unwrap_or(0.0) as f32;
    let seen: BatteryState = fc.get()?;
    Ok(judge(
        (seen.volts - real).abs() <= real * 0.05 + 0.05,
        format!("{:.2} V measured, {real:.2} V at the battery", seen.volts),
    ))
}

fn receiver(fc: &mut Fc) -> Outcome {
    if fc.link().part("CrsfReceiver").is_none() {
        return Ok(absent());
    }
    fc.link().set("CrsfReceiver", "roll", &json!(0.4)).map_err(Error::Link)?;
    fc.link().pass(200).map_err(Error::Link)?;
    let Rc(channels) = fc.get()?;
    fc.link().set("CrsfReceiver", "roll", &json!(0.0)).map_err(Error::Link)?;
    let StatusEx(status) = fc.get()?;
    let roll = channels.first().copied().unwrap_or(0);
    let lost = status.arming_blockers().contains(&"RXLOSS");
    let detail =
        if lost { "no signal from the receiver".to_owned() } else { format!("roll stick at 1700 us, firmware reads {roll} us") };
    Ok(judge(!lost && roll.abs_diff(1700) <= 5, detail))
}

fn gps(fc: &mut Fc) -> Outcome {
    if fc.link().part("GpsUblox").is_none() {
        return Ok(absent());
    }
    let seen: RawGps = fc.get()?;
    let place = format!("{:.5}, {:.5}", f64::from(seen.latitude) / 1e7, f64::from(seen.longitude) / 1e7);
    let detail = if seen.satellites == 0 {
        "no data".to_owned()
    } else {
        format!("{} satellites, fix {}, {place}", seen.satellites, if seen.fix { "yes" } else { "no" })
    };
    Ok(judge(seen.satellites > 0, detail))
}

/// Spins one motor after the other and looks at which one turns.
fn motors(fc: &mut Fc) -> Outcome {
    if fc.link().part("Esc4in1").is_none() {
        return Ok(absent());
    }
    let mut order = Vec::new();
    for motor in 0..4 {
        let mut outputs = [1000; 4];
        outputs[motor] = 1100;
        fc.set_motors(&outputs)?;
        fc.link().pass(300).map_err(Error::Link)?;
        let Some((_, esc)) = fc.link().part("Esc4in1") else { return Ok(absent()) };
        let turning: Vec<String> = esc["state"]["motors"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .enumerate()
            .filter(|(_, m)| m["throttle"].as_f64().unwrap_or(0.0) > 0.0)
            .map(|(i, _)| (i + 1).to_string())
            .collect();
        order.push(if turning.is_empty() { "none".to_owned() } else { turning.join("+") });
    }
    fc.set_motors(&[1000; 4])?;
    fc.link().pass(100).map_err(Error::Link)?;
    let signal = fc.link().part("Esc4in1").and_then(|(_, esc)| esc["state"]["motors"][0]["signal"].as_str().map(str::to_owned));
    let good = order == ["1", "2", "3", "4"];
    let detail = if good {
        format!("all four turn, {}", signal.unwrap_or_else(|| "unknown signal".into()))
    } else {
        format!("motor outputs 1 to 4 turn ESC channel {}", order.join(", "))
    };
    Ok(judge(good, detail))
}

fn video(built: &mut Built) -> Row {
    let state = snapshot(built, &Motion::default());
    let (verdict, detail) = match view::path(&state) {
        None => (Verdict::Absent, "no camera and transmitter on this board".to_owned()),
        Some(path) => match path.reason {
            None => (Verdict::Ok, path.hops.join(" -> ")),
            Some(reason) => (Verdict::Fail, reason),
        },
    };
    Row { name: "Video", verdict, detail }
}
