//! `boardsim trace` and `boardsim video`: runs the board for a while and writes a file.
use crate::capture::{net_levels, signal_nets};
use crate::fake::FakeSim;
use crate::knobs::Knobs;
use crate::machine::Target;
use crate::motion::{Motion, Mount};
use crate::runner::State;
use crate::sim::{Built, Sim};
use crate::vcd::VcdWriter;
use crate::video::Picture;
use crate::view;
use crate::waveform::Decoder;
use board::Ns;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

const SLICE: Ns = 5_000_000;
/// Drawn bits can start this long before the event that brings them: a character at 9600 baud, or an I2C byte.
const LOOK_BACK: Ns = 2_000_000;

fn nanoseconds(seconds: f64) -> Result<Ns, String> {
    if seconds.is_finite() && (0.0..=3600.0).contains(&seconds) {
        Ok((seconds * 1e9) as Ns)
    } else {
        Err(format!("{seconds} is not a sensible number of seconds"))
    }
}

/// Runs in slices and prints how far it got, on a terminal or not.
pub fn run_for(sim: &mut dyn Sim, length: Ns, mut each: impl FnMut(&mut dyn Sim) -> Result<(), String>) -> Result<(), String> {
    let (start, end) = (sim.now(), sim.now() + length);
    let mut shown = 0;
    while sim.now() < end {
        sim.run_for(SLICE.min(end - sim.now()))?;
        each(sim)?;
        let percent = (sim.now() - start) * 100 / length.max(1);
        if percent >= shown + 10 {
            shown = percent - percent % 10;
            eprintln!("{shown}%");
        }
    }
    Ok(())
}

pub fn trace(target: &Target, nets: &[String], after: f64, seconds: f64, output: &Path) -> Result<ExitCode, String> {
    let loaded = target.load()?;
    let spec = &loaded.spec;
    let built = target.start(&loaded)?;
    built.notice.iter().for_each(|notice| eprintln!("{notice}"));
    let mut sim = built.sim;
    run_for(sim.as_mut(), nanoseconds(after)?, |_| Ok(()))?;

    let names = if nets.is_empty() { signal_nets(spec) } else { nets.to_vec() };
    let levels = net_levels(spec, &sim.describe());
    let mut chosen = Vec::new();
    for name in names {
        // "SCL" is good enough for "/SCL"
        let found = spec.nets.iter().position(|n| *n == name || n.strip_prefix('/') == Some(&name));
        let index = found.ok_or_else(|| format!("no net named {name}"))?;
        chosen.push((index, spec.nets[index].clone(), levels[index]));
    }
    let file = File::create(output).map_err(|e| format!("{}: {e}", output.display()))?;
    let failed = |e: std::io::Error| format!("{}: {e}", output.display());
    let mut vcd = VcdWriter::new(BufWriter::new(file), &spec.name, &chosen).map_err(failed)?;
    let mut decoder = Decoder::new(spec, levels);
    sim.set_trace(true);
    run_for(sim.as_mut(), nanoseconds(seconds)?, |sim| {
        for event in sim.take_trace() {
            decoder.feed(&event);
        }
        decoder.flush(sim.now());
        decoder.waves.notes.clear();
        vcd.add(decoder.waves.edges.drain(..));
        vcd.write_until(sim.now().saturating_sub(LOOK_BACK)).map_err(failed)
    })?;
    vcd.finish(sim.now()).map_err(failed)?;
    println!("Wrote {} nets, {seconds} s, to {}", chosen.len(), output.display());
    Ok(ExitCode::SUCCESS)
}

pub fn video(target: &Target, seconds: f64, camera: Option<&Path>, png: &Path, fake: bool) -> Result<ExitCode, String> {
    let camera = camera.map(Picture::open).transpose()?.map(Arc::new);
    let loaded = target.load()?;
    let mount = Mount::find(&loaded.layout, &loaded.spec).unwrap_or_default();
    let mut built = if fake {
        let sim = Box::new(FakeSim::new(loaded.spec.clone()));
        Built { sim, spec: loaded.spec, merged_nets: loaded.merged_nets, notice: None }
    } else {
        target.start(&loaded)?
    };
    built.notice.iter().for_each(|notice| eprintln!("{notice}"));
    let mut motion = Motion::default();
    let mut knobs = Knobs::find(&built.spec);
    knobs.feel(built.sim.as_mut(), motion.advance(0), mount);
    run_for(built.sim.as_mut(), nanoseconds(seconds)?, |_| Ok(()))?;
    let state = snapshot(&mut built, &motion);
    let picture = view::of(&state, camera.as_ref()).render().png()?;
    File::create(png).and_then(|mut f| f.write_all(&picture)).map_err(|e| format!("{}: {e}", png.display()))?;
    match view::path(&state) {
        Some(path) => match path.reason {
            None => println!("Signal path: {}", path.hops.join(" -> ")),
            Some(reason) => println!("No camera picture: {reason}"),
        },
        None => println!("This board has no camera and transmitter"),
    }
    println!("Wrote {}", png.display());
    Ok(ExitCode::SUCCESS)
}

/// The state the page would show.
pub fn snapshot(built: &mut Built, motion: &Motion) -> State {
    State {
        now: built.sim.now(),
        running: true,
        spec: Arc::new(built.spec.clone()),
        describe: built.sim.describe(),
        status: built.sim.status(),
        attitude: motion.attitude(),
        ..State::default()
    }
}
