//! Microphones, audio converters, amplifiers and speakers, against the figures of their data sheets.
mod common;
use board::{Clock, Fabric, I2sFrame, Sound};
use common::{board, close, codes, message, pin, state};
use serde_json::json;
use std::f64::consts::{SQRT_2, TAU};

const MS: u64 = 1_000_000;
const MCU: &str = "U4 MCU VSS=GND BCK=/BCK WS=/WS OUT=/DATA IN=/BACK AUX=/AUX";
const SUPPLIES: [&str; 2] = ["P1 Battery POS=/3V3 NEG=GND volts:3.3", "P2 Battery POS=/5V NEG=GND volts:5"];
/// U1 as wired in figure 33 of the PCM5102A data sheet, without a system clock.
const DAC: &str = "U1 I2sDac AVDD=/3V3 DVDD=/3V3 CPVDD=/3V3 AGND=GND DGND=GND CPGND=GND BCK=/BCK LRCK=/WS DIN=/DATA SCK=GND \
                   FMT=GND FLT=GND DEMP=GND XSMT=/3V3 OUTL=/L OUTR=/R";
/// U2 as in the typical application of the PAM8403.
const AMP: &str = "U2 SpeakerAmp VDD=/5V PVDD=/5V GND=GND PGND=GND 1IN+=/INL 2IN+=/INR 1OUT+=/LP 1OUT-=/LM 2OUT+=/RP 2OUT-=/RM \
                   SHDN=/5V MUTE=/5V VREF=/VREF";
const SPEAKERS: [&str; 2] = ["LS1 Speaker 1=/LP 2=/LM ohms:8", "LS2 Speaker 1=/RP 2=/RM ohms:8"];
const COUPLED: [&str; 4] = [
    "R1 Resistor 1=/L 2=/L1 ohms:470",
    "C1 Capacitor 1=/L1 2=/INL farads:0.47e-6",
    "R2 Resistor 1=/R 2=/R1 ohms:470",
    "C2 Capacitor 1=/R1 2=/INR farads:0.47e-6",
];

/// The part of a line with the figures of a library entry. By itself a model takes those of the first entry it finds.
fn with_figures(line: &str) -> String {
    let entry = match line.split_whitespace().nth(1) {
        Some("I2sDac") => "PCM510xA",
        Some("SpeakerAmp") => "PAM8403",
        Some("I2sAmp") => "MAX98357",
        Some("PdmMic") => "MSM261DGT003",
        Some("I2sMic") => "ICS-43434",
        _ => return line.into(),
    };
    linked::register();
    let library = library::Library::built_in().expect("library");
    let entry = library.entries().find(|found| found.name == entry).expect("entry");
    entry.rules.iter().fold(line.into(), |line, (key, figure)| format!("{line} {key}:{}", figure.value))
}

struct Rig {
    fabric: Fabric,
    rate: u32,
    slot: u8,
    delayed: bool,
    sent: u64,
}
impl Rig {
    fn new(lines: &[&[&str]]) -> Self {
        let lines: Vec<String> = lines.concat().into_iter().map(with_figures).collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let mut fabric = board(&[&[MCU][..], &SUPPLIES, &lines].concat());
        for name in ["BCK", "WS", "OUT"] {
            let pin = pin(&fabric, name);
            fabric.drive(pin, 0.0, 30.0);
        }
        fabric.advance_to(100 * MS);
        Self { fabric, rate: 48_000, slot: 32, delayed: true, sent: 0 }
    }
    /// Plays 16 bit sines of these levels (dB below full scale) and frequencies for some milliseconds, in runs of 5 ms.
    /// Returns what came back.
    fn play(&mut self, ms: u64, [left, right]: [(f64, f64); 2]) -> Vec<[i32; 2]> {
        let mut back = Vec::new();
        let pins = ["BCK", "WS", "OUT"].map(|name| Some(pin(&self.fabric, name)));
        let input = Some(pin(&self.fabric, "IN"));
        for _ in 0..ms / 5 {
            let count = u64::from(self.rate) / 200;
            let sample = |(db, hz): (f64, f64), n: u64| {
                let volts = 10_f64.powf(db / 20.0) * (TAU * hz * n as f64 / f64::from(self.rate)).sin();
                ((volts * 32_767.0).round() as i32) << 16
            };
            let frames: Vec<I2sFrame> = (self.sent..self.sent + count)
                .map(|n| I2sFrame {
                    left: sample(left, n),
                    right: sample(right, n),
                    rate: self.rate,
                    bits: 16,
                    slot: self.slot,
                    delayed: self.delayed,
                })
                .collect();
            self.sent += count;
            let mut answers = vec![[0; 2]; frames.len()];
            self.fabric.advance_to(self.fabric.now() + 5 * MS);
            self.fabric.i2s_frames(pins, input, &frames, &mut answers);
            back.extend(answers);
        }
        back
    }
    fn heard(&mut self, speaker: &str) -> Vec<Sound> {
        self.fabric.take_sound(speaker)
    }
    /// Runs without samples, so that everything on its way arrives.
    fn finish(&mut self) {
        self.fabric.advance_to(self.fabric.now() + 50 * MS);
    }
}
const SILENT: (f64, f64) = (-300.0, 1000.0);

/// Amplitude at one frequency.
fn tone(samples: impl Iterator<Item = f64>, rate: f64, hz: f64) -> f64 {
    let (mut sine, mut cosine, mut count) = (0.0, 0.0, 0.0);
    for (n, sample) in samples.enumerate() {
        let turn = TAU * hz * n as f64 / rate;
        (sine, cosine, count) = (sine + sample * turn.sin(), cosine + sample * turn.cos(), count + 1.0);
    }
    2.0 * f64::hypot(sine, cosine) / count
}
/// Amplitude of a tone from a speaker without the first 20 ms, in which converters start.
fn loudness(sounds: &[Sound], hz: f64) -> f64 {
    let [sound] = sounds else { panic!("one stretch without a gap, not {}", sounds.len()) };
    let skipped = sound.rate as usize / 50;
    tone(sound.volts[skipped..].iter().map(|v| f64::from(*v)), f64::from(sound.rate), hz)
}

#[test]
fn a_tone_goes_from_the_converter_through_the_amplifier_to_the_speaker() {
    let mut rig = Rig::new(&[&[DAC, AMP], &SPEAKERS, &COUPLED]);
    rig.play(120, [(-20.0, 1000.0), (-26.0, 400.0)]);
    rig.finish();
    // 2.1 V rms at full scale; 24 dB with 18k, less with 470 Ohm in series; 0.32 Ohm in the output stage
    let expected = |db: f64| 10_f64.powf(db / 20.0) * 2.1 * SQRT_2 * 15.8 * 18_000.0 / 18_470.0 * 8.0 / 8.32;
    let (left, right) = (rig.heard("LS1"), rig.heard("LS2"));
    assert!(close(Some(loudness(&left, 1000.0)), expected(-20.0), 0.05), "{} {}", loudness(&left, 1000.0), expected(-20.0));
    assert!(close(Some(loudness(&right, 400.0)), expected(-26.0), 0.05), "{}", loudness(&right, 400.0));
    assert!(loudness(&left, 400.0) < 0.01, "the channels stay apart");
    // as long as it was played, from the time when it was played
    assert_eq!((left[0].volts.len(), left[0].rate), (48 * 120, 48_000));
    assert!(left[0].start.abs_diff(100 * MS) < 100_000, "{}", left[0].start);
    assert!(rig.heard("LS1").is_empty(), "taken");
    assert!(codes(&rig.fabric).is_empty(), "{:#?}", rig.fabric.findings());
}

#[test]
fn an_input_without_a_coupling_capacitor_puts_direct_current_on_the_speaker() {
    let direct = ["R1 Resistor 1=/L 2=/INL ohms:470", "R2 Resistor 1=/R 2=/INR ohms:470"];
    let mut rig = Rig::new(&[&[DAC, AMP], &SPEAKERS, &direct]);
    rig.play(60, [(-30.0, 1000.0); 2]);
    let state = |part| state(&rig.fabric, part);
    assert!(close(state("LS1")["dc_volts"].as_f64().map(f64::abs), 4.8, 0.05), "{}", state("LS1"));
    assert!(message(&rig.fabric, "level").contains("coupling"));
    assert!(message(&rig.fabric, "limits").contains("0.60 A"), "{}", message(&rig.fabric, "limits"));
    // the current comes out of the 5 V supply
    let amps = state("P2")["amps"].as_f64();
    assert!(close(amps, 1.2, 0.05), "{amps:?}");
    // with the output at the rail, only what pushes it back is heard, and this quiet tone does not
    let left = rig.heard("LS1");
    assert!(loudness(&left, 1000.0) < 0.01, "{}", loudness(&left, 1000.0));
}

#[test]
fn an_overdriven_amplifier_clips_and_enable_pins_silence_it() {
    let mut rig = Rig::new(&[&[DAC, AMP], &SPEAKERS, &COUPLED]);
    rig.play(60, [(-6.0, 1000.0), SILENT]);
    rig.finish();
    let left = rig.heard("LS1");
    let most = left[0].volts.iter().fold(0.0_f32, |most, v| most.max(v.abs()));
    assert!((4.7..4.82).contains(&most), "not more than the supply: {most}");
    // -6 dB of 2.1 V rms, and the gain of the first test: 22.9 V
    let text = message(&rig.fabric, "limits");
    assert!(text.contains("22.9 V") && text.contains("22%"), "{text}");
    for wire in ["SHDN=/5V", "MUTE=/5V"] {
        let off = AMP.replace(wire, &wire.replace("/5V", "GND"));
        let mut rig = Rig::new(&[&[DAC, &off], &SPEAKERS, &COUPLED]);
        rig.play(40, [(-20.0, 1000.0); 2]);
        assert!(rig.heard("LS1").is_empty() && rig.heard("LS2").is_empty(), "{wire}");
        // open pins have a pull-up inside
        let open = AMP.replace(wire, &wire.replace("/5V", "-"));
        let mut rig = Rig::new(&[&[DAC, &open], &SPEAKERS, &COUPLED]);
        rig.play(40, [(-20.0, 1000.0); 2]);
        assert!(!rig.heard("LS1").is_empty(), "{wire}");
    }
}

#[test]
fn the_converter_needs_the_right_clocks_and_straps() {
    let run = |dac: &str, rate: u32, slot: u8, clock: Option<u32>| {
        let mut rig = Rig::new(&[&[dac, AMP], &SPEAKERS, &COUPLED]);
        (rig.rate, rig.slot) = (rate, slot);
        if let Some(hertz) = clock {
            let aux = pin(&rig.fabric, "AUX");
            rig.fabric.send_clock(aux, 3.3, Clock { start: 0, rising: true, hertz, divider: 1 });
        }
        rig.play(60, [(-26.0, 1000.0); 2]);
        rig.finish();
        let sound = rig.heard("LS1");
        let loud = !sound.is_empty() && loudness(&sound, 1000.0) > 1.0;
        (loud, codes(&rig.fabric))
    };
    // table 11: with BCK alone, 32 fS from 32 kHz on, 64 fS from 16 kHz on, and never 48 fS
    for (rate, slot, works) in
        [(16_000, 32, true), (16_000, 16, false), (8_000, 32, false), (32_000, 16, true), (44_100, 16, true), (48_000, 24, false)]
    {
        let (loud, codes) = run(DAC, rate, slot, None);
        assert_eq!((loud, codes.contains(&"silent")), (works, !works), "{rate} {slot}: {codes:?}");
    }
    // with a system clock of 256 fS all of them work; 100 fS is no multiple that it knows
    let clocked = DAC.replace("SCK=GND", "SCK=/AUX");
    assert_eq!(run(&clocked, 8_000, 16, Some(2_048_000)), (true, vec![]));
    assert_eq!(run(&clocked, 48_000, 24, Some(12_288_000)), (true, vec![]));
    assert_eq!(run(&clocked, 48_000, 32, Some(4_800_000)), (false, vec!["silent"]));
    assert_eq!(run(&DAC.replace("SCK=GND", "SCK=/OPEN"), 48_000, 32, None), (false, vec!["silent"]));
    assert_eq!(run(&DAC.replace("XSMT=/3V3", "XSMT=/OPEN"), 48_000, 32, None), (false, vec!["silent"]));
    assert_eq!(run(&DAC.replace("XSMT=/3V3", "XSMT=GND"), 48_000, 32, None), (false, vec![]));
    // left-justified while standard I2S comes
    let (_, codes) = run(&DAC.replace("FMT=GND", "FMT=/3V3"), 48_000, 32, None);
    assert!(codes.contains(&"signal"), "{codes:?}");
}

#[test]
fn an_i2s_amplifier_takes_channel_and_gain_from_its_straps() {
    const CHIP: &str = "U1 I2sAmp VDD=/5V GND=GND BCLK=/BCK LRCLK=/WS DIN=/DATA SD_MODE=/SD GAIN_SLOT=/GAIN OUTP=/LP OUTN=/LM";
    let run = |straps: &[&str], rate: u32, levels: [(f64, f64); 2]| {
        let mut rig = Rig::new(&[&[CHIP, SPEAKERS[0]], straps]);
        rig.rate = rate;
        rig.play(80, levels);
        rig.finish();
        (rig.heard("LS1"), codes(&rig.fabric))
    };
    // "Output signal level (dBV) = input signal level (dBFS) + 2.1 dB + selected amplifier gain (dB)"
    let volts = |dbv: f64| 10_f64.powf(dbv / 20.0) * SQRT_2 * 8.0 / 8.35;
    let (left, right) = ((-20.0, 1000.0), (-26.0, 400.0));
    const LEFT: &str = "R1 Resistor 1=/3V3 2=/SD ohms:1";
    for (strap, gain) in [
        ("R2 Resistor 1=/GAIN 2=GND ohms:100000", 15.0),
        ("R2 Resistor 1=/GAIN 2=GND ohms:1", 12.0),
        ("R2 Resistor 1=/GAIN 2=/GAIN2 ohms:1", 9.0),
        ("R2 Resistor 1=/GAIN 2=/5V ohms:1", 6.0),
        ("R2 Resistor 1=/GAIN 2=/5V ohms:100000", 3.0),
    ] {
        let (sound, codes) = run(&[LEFT, strap], 48_000, [left, right]);
        assert!(close(Some(loudness(&sound, 1000.0)), volts(-20.0 + 2.1 + gain), 0.02), "{gain}: {}", loudness(&sound, 1000.0));
        assert!(codes.is_empty(), "{codes:?}");
    }
    // table 6, resistors to 3.3 V: 634k plays the mean of both channels, 210.2k the right one
    let both = run(&["R1 Resistor 1=/3V3 2=/SD ohms:634000"], 48_000, [left, right]).0;
    assert!(close(Some(loudness(&both, 1000.0)), volts(-20.0 + 2.1 + 9.0) / 2.0, 0.02), "{}", loudness(&both, 1000.0));
    assert!(close(Some(loudness(&both, 400.0)), volts(-26.0 + 2.1 + 9.0) / 2.0, 0.02), "{}", loudness(&both, 400.0));
    let only = run(&["R1 Resistor 1=/3V3 2=/SD ohms:210200"], 48_000, [left, right]).0;
    assert!(close(Some(loudness(&only, 400.0)), volts(-26.0 + 2.1 + 9.0), 0.02) && loudness(&only, 1000.0) < 0.01);
    // open, its own pull-down switches it off
    assert!(run(&["R1 Resistor 1=/SD 2=/X ohms:1"], 48_000, [left, right]).0.is_empty());
    // "LRCLK clocks at 11.025kHz, 12kHz, 22.05kHz and 24kHz are NOT supported"
    let (sound, found) = run(&[LEFT], 22_050, [left, right]);
    assert!(sound.is_empty() && found == ["silent"], "{found:?}");
    let mut rig = Rig::new(&[&[CHIP, SPEAKERS[0]], &[LEFT]]);
    for (rate, slot) in [(22_050, 32), (48_000, 20)] {
        (rig.rate, rig.slot) = (rate, slot);
        rig.play(10, [left, right]);
    }
    assert_eq!(codes(&rig.fabric), ["silent"; 2], "a rate and a frame that it does not take");
}

/// Bits of a microphone at one clock edge, as +1 and -1.
/// It loses its supply in the middle of a tone and gets it back: without sound it takes next to nothing, not what a sleeping chip would take
/// at half a volt.
#[test]
fn an_i2s_amplifier_without_supply_takes_no_current() {
    const CHIP: &str = "U1 I2sAmp VDD=/5V GND=GND BCLK=/BCK LRCLK=/WS DIN=/DATA SD_MODE=/3V3 GAIN_SLOT=/GAIN OUTP=/LP OUTN=/LM";
    let mut rig = Rig::new(&[&[CHIP, SPEAKERS[0], "R1 Resistor 1=/5V 2=GND ohms:10000"]]);
    let milliamps = |rig: &Rig| rig.fabric.describe()["parts"]["P2"]["state"]["amps"].as_f64().expect("a number") * 1e3;
    let before = milliamps(&rig);
    rig.play(25, [(-20.0, 1000.0), SILENT]); // half a stretch of sound is left over
    rig.fabric.set("P2", "connected", &json!(false)).expect("a setting");
    rig.finish();
    rig.fabric.set("P2", "connected", &json!(true)).expect("a setting");
    rig.finish();
    assert!((milliamps(&rig) - before).abs() < 0.05, "{} mA, {before} mA before", milliamps(&rig));
}

fn listen(fabric: &mut Fabric, hz: u32, ms: u64, rising: bool) -> Vec<f64> {
    let (clock, data) = (Some(pin(fabric, "BCK")), Some(pin(fabric, "IN")));
    let mut stream = Vec::new();
    for _ in 0..ms / 5 {
        fabric.advance_to(fabric.now() + 5 * MS);
        let mut bits = vec![0; hz as usize / 200 / 8];
        fabric.pdm_bits(clock, data, hz, rising, &mut bits);
        stream.extend(bits.iter().flat_map(|byte| (0..8).map(move |bit| f64::from(byte >> (7 - bit) & 1) * 2.0 - 1.0)));
    }
    stream
}
const PDM: &str = "U3 PdmMic VDD=/3V3 GND=GND CLK=/BCK DATA=/BACK LR=GND";

#[test]
fn a_pdm_microphone_sends_its_sensitivity() {
    let decibels = |amplitude: f64| 20.0 * amplitude.log10();
    let mut rig = Rig::new(&[&[PDM]]);
    let hz = 2_400_000;
    let set = |rig: &mut Rig, key: &str, value: serde_json::Value| rig.fabric.set("U3", key, &value).expect("setting");
    set(&mut rig, "sound_db", json!(94));
    // data of a microphone with L/R low are asserted at the falling edge, and are still there at the rising one
    let bits = listen(&mut rig.fabric, hz, 60, false);
    let steady = || bits[bits.len() / 6..].iter().copied();
    let level = decibels(tone(steady(), f64::from(hz), 1000.0));
    assert!((level + 26.0).abs() < 0.2, "94 dB SPL give -26 dBFS: {level}");
    let direct = steady().sum::<f64>() / steady().count() as f64;
    assert!((direct - 0.04).abs() < 0.002, "DC output: {direct}");
    // the noise of the modulator is out of hearing: some places without a tone
    for quiet in [300.0, 2_100.0, 7_300.0] {
        assert!(decibels(tone(steady(), f64::from(hz), quiet)) < -85.0, "{quiet}");
    }
    // 20 dB less, at another frequency
    set(&mut rig, "sound_db", json!(74));
    set(&mut rig, "tone_hz", json!(400));
    let level = decibels(tone(listen(&mut rig.fabric, hz, 50, true).into_iter(), f64::from(hz), 400.0));
    assert!((level + 46.0).abs() < 0.3, "{level}");
    assert!(codes(&rig.fabric).is_empty(), "{:#?}", rig.fabric.findings());
    // sleep mode, and a clock between two modes
    assert!(listen(&mut rig.fabric, 32_000, 10, false).iter().all(|bit| *bit < 0.0));
    assert!(message(&rig.fabric, "silent").contains("sleeps"));
}

#[test]
fn two_pdm_microphones_share_a_line() {
    let mut rig = Rig::new(&[&[PDM, "U5 PdmMic VDD=/3V3 GND=GND CLK=/BCK DATA=/BACK LR=/3V3"]]);
    for (part, hz) in [("U3", 1000), ("U5", 700)] {
        rig.fabric.set(part, "sound_db", &json!(100)).expect("setting");
        rig.fabric.set(part, "tone_hz", &json!(hz)).expect("setting");
    }
    let rate = 2_048_000;
    for (rising, own, other) in [(false, 1000.0, 700.0), (true, 700.0, 1000.0)] {
        listen(&mut rig.fabric, rate, 10, rising); // it wakes up
        let bits = listen(&mut rig.fabric, rate, 50, rising);
        let at = |hz| tone(bits.iter().copied(), f64::from(rate), hz);
        assert!(close(Some(at(own)), 0.0501 * 1.995, 0.002) && at(other) < 0.002, "{rising}: {} {}", at(own), at(other));
    }
    assert!(codes(&rig.fabric).is_empty(), "{:#?}", rig.fabric.findings());
}

#[test]
fn i2s_microphones_send_24_bits_in_their_half_of_the_frame() {
    const LEFT: &str = "U3 I2sMic VDD=/3V3 GND=GND SCK=/BCK WS=/WS SD=/BACK LR=GND";
    const RIGHT: &str = "U5 I2sMic VDD=/3V3 GND=GND SCK=/BCK WS=/WS SD=/BACK LR=/3V3";
    let full = f64::from(i32::MAX);
    let mut rig = Rig::new(&[&[LEFT, RIGHT]]);
    rig.fabric.set("U3", "sound_db", &json!(94)).expect("setting");
    let back = rig.play(130, [SILENT; 2]);
    let steady = &back[48 * 30..];
    let level = 20.0 * (tone(steady.iter().map(|s| f64::from(s[0]) / full), 48e3, 1000.0)).log10();
    assert!((level + 26.0).abs() < 0.05, "{level}");
    assert!(steady.iter().all(|s| s[1] == 0 && s[0] & 0xFF == 0), "the other one hears nothing; 24 bits");
    assert!(back[..48 * 10].iter().all(|s| s[0] == 0), "it needs 20 ms to wake up");
    // 65 dB between 1 Pa and its noise, which is not weighted here
    rig.fabric.set("U3", "sound_db", &json!(0)).expect("setting");
    rig.fabric.set("U3", "noise", &json!(true)).expect("setting");
    let hiss = rig.play(200, [SILENT; 2]);
    let mean = hiss.iter().map(|s| (f64::from(s[0]) / full).powi(2)).sum::<f64>() / hiss.len() as f64;
    let level = 20.0 * (mean.sqrt() * SQRT_2).log10();
    assert!((level + 26.0 + 65.0).abs() < 0.3, "{level}");
    assert!(codes(&rig.fabric).is_empty(), "{:#?}", rig.fabric.findings());
    // it needs 64 clocks per frame, and one of the two sample rate ranges
    for (rate, slot, code) in [(48_000, 16, "silent"), (20_000, 32, "silent")] {
        let mut rig = Rig::new(&[&[LEFT]]);
        (rig.rate, rig.slot) = (rate, slot);
        rig.play(10, [SILENT; 2]);
        assert_eq!(codes(&rig.fabric), [code]);
        // a firmware that changes its mind does another thing wrong
        (rig.rate, rig.slot) = if slot == 16 { (20_000, 32) } else { (48_000, 16) };
        rig.play(10, [SILENT; 2]);
        assert_eq!(codes(&rig.fabric), [code; 2]);
    }
}

#[test]
fn a_microphone_hears_a_sound_file() {
    let file = std::env::temp_dir().join(format!("boardsim-sound-{}.wav", std::process::id()));
    let samples: Vec<f32> = (0..8_000).map(|n| (TAU as f32 * 500.0 * n as f32 / 8_000.0).sin() * 0.5).collect();
    std::fs::write(&file, audio::wav::write(8_000, &samples)).expect("file");
    let mut rig = Rig::new(&[&["U3 I2sMic VDD=/3V3 GND=GND SCK=/BCK WS=/WS SD=/BACK LR=GND"]]);
    rig.play(40, [SILENT; 2]);
    rig.fabric.set("U3", "sound_file", &json!(file.to_str())).expect("setting");
    std::fs::remove_file(&file).expect("clean up");
    let back = rig.play(1200, [SILENT; 2]);
    let level = tone(back[..48_000].iter().map(|s| f64::from(s[0]) / f64::from(i32::MAX)), 48e3, 500.0);
    // full scale in the file is 94 dB, and this is half of it; the straight lines between 16 samples per turn take 1.3%
    assert!(close(Some(level), 0.0501 / 2.0 * 0.987, 0.0002), "{level}");
    assert!(back[48 * 1010..].iter().all(|s| s[0] == 0), "it ends");
    assert!(rig.fabric.set("U3", "sound_file", &json!("/nowhere.wav")).is_err());
}
