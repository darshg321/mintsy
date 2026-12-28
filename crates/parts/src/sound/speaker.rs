//! `Speaker`: a coil between two wires that keeps what it plays until somebody listens.
use crate::electrical::{flag, rounded};
use board::{Branch, Ctx, Ns, Part, PartSpec, PinId, Setting, Severity, Sound};
use serde_json::{Value, json};

/// Samples kept for a listener who does not come: about a minute and a half at 48 kHz.
const KEPT: usize = 1 << 22;
/// Direct current that warms a coil enough to matter, in watts.
const HARMFUL_WATTS: f64 = 0.1;

/// A stretch that grows as long as the sound goes on.
struct Track {
    start: Ns,
    rate: u32,
    volts: Vec<f32>,
}

pub(super) struct Speaker {
    ohms: f64,
    /// What it stands, 0 if nobody said.
    watts: f64,
    connected: bool,
    pins: Option<[PinId; 2]>,
    coil: Option<Branch>,
    tracks: Vec<Track>,
    /// Of the last stretch.
    rms: f64,
    direct: f64,
}

impl Speaker {
    pub fn new(spec: &PartSpec) -> Self {
        Self {
            ohms: spec.param_f64("ohms", 8.0).max(0.1),
            watts: spec.param_f64("watts", 0.0),
            // it hangs on wires, and a board works without it
            connected: spec.params.get("connected").and_then(Value::as_bool).unwrap_or(true),
            pins: None,
            coil: None,
            tracks: Vec::new(),
            rms: 0.0,
            direct: 0.0,
        }
    }
    fn apply(&self, ctx: &mut Ctx) {
        match self.coil {
            Some(coil) if self.connected => ctx.close_branch(coil, self.ohms, 0.0),
            Some(coil) => ctx.open_branch(coil),
            None => {}
        }
    }
    /// Adds a sound from one of the two wires. An amplifier sends the same stretch on both, with opposite signs.
    fn add(&mut self, sound: &Sound, gain: f32) {
        let volts = sound.volts.iter().map(|volts| volts * gain);
        if let Some(track) = self.tracks.last_mut().filter(|track| track.rate == sound.rate && track.start <= sound.start) {
            let after = (sound.start - track.start) as f64 * 1e-9 * f64::from(track.rate);
            let at = after.round() as usize;
            if at <= track.volts.len() {
                let there = track.volts.len() - at;
                track.volts.extend(volts.clone().skip(there));
                track.volts[at..].iter_mut().zip(volts.take(there)).for_each(|(sum, volts)| *sum += volts);
                return;
            }
        }
        self.tracks.push(Track { start: sound.start, rate: sound.rate, volts: volts.collect() });
    }
    fn forget_the_oldest(&mut self) {
        let kept: usize = self.tracks.iter().map(|track| track.volts.len()).sum();
        if kept > KEPT && self.tracks.len() > 1 {
            self.tracks.remove(0);
        } else if kept > KEPT {
            let track = &mut self.tracks[0];
            track.volts.drain(..KEPT / 2);
            track.start += KEPT as u64 / 2 * 1_000_000_000 / u64::from(track.rate.max(1));
        }
    }
}

impl Part for Speaker {
    fn start(&mut self, ctx: &mut Ctx) {
        if let (Some(a), Some(b)) = (ctx.soldered_pin("1"), ctx.soldered_pin("2")) {
            self.pins = Some([a, b]);
            self.coil = Some(ctx.branch(a, b));
        }
        self.apply(ctx);
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some(coil) = self.coil else { return };
        let amps = ctx.branch_amps(coil);
        self.direct = amps * self.ohms;
        let watts = amps * amps * self.ohms;
        if watts > HARMFUL_WATTS {
            let name = ctx.reference();
            ctx.report(Severity::Error, "dc-through-speaker", &[&name], || {
                format!(
                    "{:.2} A of direct current flow through {name} ({:.1} V, {watts:.1} W): it is pushed to one side, plays badly or \
                     not at all, and its coil can burn",
                    amps.abs(),
                    amps.abs() * self.ohms
                )
            });
        }
    }
    fn on_sound(&mut self, ctx: &mut Ctx, pin: PinId, sound: &Sound) {
        let Some([plus, _]) = self.pins.filter(|_| self.connected) else { return };
        let sign = if pin == plus { 1.0 } else { -1.0 };
        self.add(sound, (sign * self.ohms / (self.ohms + sound.ohms)) as f32);
        self.forget_the_oldest();
        let Some(track) = self.tracks.last() else { return };
        let last = &track.volts[track.volts.len().saturating_sub(sound.volts.len())..];
        let mean = last.iter().map(|volts| f64::from(*volts).powi(2)).sum::<f64>() / last.len().max(1) as f64;
        self.rms = mean.sqrt();
        let watts = mean / self.ohms;
        // only once the second wire has been counted, and only for whole stretches
        if self.watts > 0.0 && pin != plus && watts > self.watts * 1.5 {
            let (name, limit) = (ctx.reference(), self.watts);
            ctx.report(Severity::Warning, "speaker-overload", &[&name], || {
                format!("{name} gets {watts:.1} W of sound but is rated for {limit:.1} W: it rattles and may burn out")
            });
        }
    }
    fn take_sound(&mut self) -> Vec<Sound> {
        let tracks = std::mem::take(&mut self.tracks);
        tracks.into_iter().map(|t| Sound { start: t.start, rate: t.rate, volts: t.volts.into(), ohms: 0.0 }).collect()
    }
    fn describe(&self) -> Value {
        json!({
            "connected": self.connected, "ohms": self.ohms, "rms_volts": rounded(self.rms), "dc_volts": rounded(self.direct),
            "watts": rounded(self.rms * self.rms / self.ohms),
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch("connected", "Connected")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        if key != "connected" {
            return Err(format!("no setting named {key}"));
        }
        self.connected = flag(key, value)?;
        self.rms = 0.0;
        self.apply(ctx);
        Ok(())
    }
}
