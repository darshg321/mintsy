//! What lets the lines of an I2C bus go high. That is the job of resistors on the board. The ones inside a chip, which a program can
//! switch on, are ten times weaker, and a bus that has nothing else is only as fast as they charge its wires.
use crate::solver::NONE;
use crate::state::Core;
use crate::{Kind, PinId, Severity, Story};

/// UM10204 rev. 7.0, section 7.1, equation 1: from 0.3 to 0.7 of the supply.
const RISE: f64 = 0.8473;
/// Capacitance of a pin. Without the copper there is nothing else that is known about the wire.
const PIN_FARADS: f64 = 5e-12;
/// Less than this is no pull-up but a leak.
const LEAST_SIEMENS: f64 = 1e-6;

/// Rise time that the I2C bus may have at this clock, in seconds: UM10204 rev. 7.0, table 10, `tr`.
pub(crate) fn rise_allowed(hz: u32) -> f64 {
    match hz {
        0..=100_000 => 1000e-9,
        100_001..=400_000 => 300e-9,
        _ => 120e-9,
    }
}

/// Conductances that pull a line up, by where they are.
#[derive(Debug, Default)]
struct Pull {
    on_board: f64,
    plugged: f64,
    inside: f64,
    /// References of the plugs, or of the chips.
    plugs: Vec<String>,
    chips: Vec<String>,
    pins: usize,
}

impl Core {
    fn pull_on(&self, line: PinId) -> Pull {
        let signal = self.paths.signal_of(self.net(line));
        let mut pull = Pull::default();
        for net in (0..self.nets.len() as u32).filter(|net| self.paths.signal_of(*net) == signal) {
            for pin in self.solver.net_pins.of(net) {
                let drive = self.solver.drives[*pin as usize];
                let info = self.info(PinId(*pin));
                pull.pins += usize::from(!info.rails.is_empty() || self.pins[*pin as usize].processor != NONE);
                if drive.siemens > LEAST_SIEMENS && drive.volts > 0.5 {
                    pull.add(drive.siemens, info.external, false, &info.reference);
                }
            }
            for edge in self.solver.net_edges.of(net) {
                let edge = self.solver.edges[*edge as usize];
                let far = if edge.a == net { edge.b } else { edge.a };
                let is_up = || self.net_volts(far).is_some_and(|volts| volts > 0.5) && self.paths.signal_of(far) != signal;
                if edge.siemens > LEAST_SIEMENS && far != NONE && is_up() {
                    let info = &self.part_info[edge.part.0 as usize];
                    let is_resistor = matches!(info.model.as_str(), "Resistor" | "ResistorPack");
                    pull.add(edge.siemens, info.external, is_resistor, &info.reference);
                }
            }
        }
        pull
    }

    pub(crate) fn has_pull_ups(&self, lines: [PinId; 2]) -> bool {
        lines.iter().all(|line| self.pull_on(*line).on_board > 0.0)
    }

    /// When a master starts to talk: whether the board has pull-ups, and if not, whether what there is will do. `late`: the wires have
    /// shown that ones do not arrive in time.
    pub(crate) fn judge_pulls(&mut self, [scl, sda]: [PinId; 2], hz: u32, late: bool) {
        // a program may switch the resistors in its pins on and off
        let judged = ([scl, sda], hz, [self.puller(scl), self.puller(sda)]);
        if self.judged_pulls.contains(&judged) {
            return;
        }
        self.judged_pulls.push(judged);
        let pulls = [self.pull_on(scl), self.pull_on(sda)];
        // the weaker one counts; a line without anything is not idle, which is said elsewhere
        let weakest = pulls.into_iter().filter(|pull| pull.on_board == 0.0);
        let Some(pull) = weakest.min_by(|a, b| (a.plugged + a.inside).total_cmp(&(b.plugged + b.inside))) else { return };
        let siemens = pull.plugged + pull.inside;
        if siemens <= LEAST_SIEMENS {
            return;
        }
        let names = [scl, sda].map(|line| self.net_name(self.net(line)).to_owned());
        let title = format!("the I2C bus {}, {} has no pull-up resistors on the board", names[1], names[0]);
        if pull.plugged > pull.inside {
            let from = pull.plugs.join(" and ");
            let story = || Story::new(format!("{title}: its lines go high only through those of {from}, which is plugged in"));
            self.report(Severity::Info, Kind::Signal, &[&names[1], &names[0]], story);
            return;
        }
        let by_wire = [scl, sda].into_iter().filter_map(|line| self.rise_after_pull(line)).max_by(f64::total_cmp);
        let rise = by_wire.unwrap_or(RISE / siemens * PIN_FARADS * pull.pins as f64);
        let allowed = rise_allowed(hz);
        if rise <= allowed && !late {
            return;
        }
        let chips = pull.chips.join(" and ");
        let inside = format!("{:.0} kΩ inside {chips}", 1e-3 / siemens);
        let severity = if late { Severity::Error } else { Severity::Warning };
        self.report(severity, Kind::Signal, &[&names[1], &names[0]], || {
            let times =
                format!("which takes {:.1} µs at this capacitance; {} kHz allows {:.1} µs", rise * 1e6, hz / 1000, allowed * 1e6);
            Story::new(format!("{title}: its lines go high only through the {inside}, {times}"))
                .shows("pull-up", inside)
                .shows("capacitance", format!("{:.0} pF", rise * siemens / RISE * 1e12))
                .shows("rise", format!("{:.0} ns", rise * 1e9))
                .shows("allowed", format!("{:.0} ns", allowed * 1e9))
        });
    }
}

impl Pull {
    fn add(&mut self, siemens: f64, external: bool, is_resistor: bool, reference: &str) {
        let (sum, names) = match (external, is_resistor) {
            (true, _) => (&mut self.plugged, &mut self.plugs),
            (false, true) => {
                self.on_board += siemens;
                return;
            }
            (false, false) => (&mut self.inside, &mut self.chips),
        };
        *sum += siemens;
        if !names.iter().any(|name| name == reference) {
            names.push(reference.to_owned());
        }
    }
}
