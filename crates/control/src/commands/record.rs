//! Instruments that take a while.
use super::{Answer, Wait};
use crate::args::Args;
use crate::keeper::keep_result;
use crate::record::{Logic, Microphone, Probe, Scope};
use crate::session::seconds;
use crate::world::World;
use board::{Level, Ns};
use project::with_ending;
use serde_json::json;
use std::path::PathBuf;

type Result<T = Answer> = std::result::Result<T, String>;

const LONGEST_CAPTURE: Ns = 10_000_000_000;
const MOST_SAMPLES: usize = 100_000;
const GONE: &str = "the recording is gone";

fn chosen(world: &World, args: &Args) -> Result<Vec<String>> {
    let nets = args.texts("nets").iter().map(|net| world.net(net)).collect::<Result<Vec<_>>>()?;
    if nets.is_empty() { Err("name at least one net".into()) } else { Ok(nets) }
}

pub fn capture(world: &mut World, args: &Args) -> Result {
    let nets = chosen(world, args)?;
    let wanted = args.nanoseconds("seconds")?.unwrap_or(5_000_000);
    let length = wanted.clamp(1, LONGEST_CAPTURE);
    let mut levels = Vec::new();
    for net in world.loaded.spec.nets.clone() {
        // thresholds of 3.3 V CMOS
        levels.push(match world.volts(&net) {
            Some(volts) if volts <= 0.8 => Level::Low,
            Some(volts) if volts >= 2.0 => Level::High,
            _ => Level::Floating,
        });
    }
    let start = world.now();
    let probe = world.add_probe(Probe::Logic(Box::new(Logic::new(&world.loaded.spec, levels, &nets, start, length))));
    let args = args.clone();
    Ok(Wait::until(start + length, move |world| match world.take_probe(probe) {
        Some(Probe::Logic(logic)) => {
            let base = world.recording(&args, "levels", &nets, seconds(length), "vcd")?;
            let file = args.text("file").map(PathBuf::from).or_else(|| base.as_ref().map(|base| with_ending(base, "vcd")));
            let (mut result, mut all) = logic.finish(args.flag("full"), file.as_deref())?;
            if wanted > length {
                let (most, asked) = (seconds(length), seconds(wanted));
                let note = format!("only the first {most} s of the {asked} s: a recording of levels is no longer than that");
                (result["note"], all["note"]) = (json!(note), json!(note));
            }
            base.map_or(Ok(()), |base| keep_result(&base, &all))?;
            Ok(result)
        }
        _ => Err(GONE.into()),
    }))
}

pub fn scope(world: &mut World, args: &Args) -> Result {
    let nets = chosen(world, args)?;
    let length = args.nanoseconds("seconds")?.unwrap_or(10_000_000).max(1);
    let count = args.whole("samples").unwrap_or(200);
    if !(1..=MOST_SAMPLES).contains(&count) {
        return Err(format!("samples: {count} is not between 1 and {MOST_SAMPLES}"));
    }
    let mut pins = Vec::new();
    for net in &nets {
        let pin = world.pin_on(net).ok_or_else(|| format!("nothing is on {net}"))?;
        pins.push((net.clone(), pin));
    }
    let start = world.now();
    let probe = world.add_probe(Probe::Scope(Scope::new(pins, start, length, count)));
    let args = args.clone();
    Ok(Wait::until(start + length, move |world| match world.take_probe(probe) {
        Some(Probe::Scope(scope)) => {
            let mut result = scope.finish(args.flag("full"));
            if let Some(base) = world.recording(&args, "volts", &nets, seconds(length), "csv")? {
                let file = with_ending(&base, "csv");
                project::disk::write(&file, scope.table().as_bytes())?;
                keep_result(&base, &scope.finish(true))?;
                result["file"] = json!(file);
            }
            Ok(result)
        }
        _ => Err(GONE.into()),
    }))
}

/// The part that is meant, or the only one there is.
fn only(what: &str, wanted: Option<&str>, all: &[String]) -> Result<String> {
    match (wanted, all) {
        (_, []) => Err(format!("this board has no {what}")),
        (Some(wanted), all) if all.iter().any(|part| part == wanted) => Ok(wanted.to_owned()),
        (None, [only]) => Ok(only.clone()),
        (Some(wanted), all) => Err(format!("{wanted} is no {what}; there is {}", all.join(", "))),
        (None, all) => Err(format!("which {what}? There are {}", all.join(", "))),
    }
}

pub fn screen(world: &mut World, args: &Args) -> Result {
    let mut all: Vec<String> = world.loaded.spec.parts.iter().map(|part| part.reference.clone()).collect();
    all.retain(|part| world.board().screen(part).is_some());
    let part = only("screen", args.text("part"), &all)?;
    let screen = world.board().screen(&part).ok_or(GONE)?;
    let mut result = json!({ "part": part, "width": screen.width, "height": screen.height });
    if screen.rgb.is_empty() {
        result["note"] = json!("it shows nothing: no picture has arrived yet");
        return Ok(Answer::Now(result));
    }
    let picture = png(screen.width, screen.height, &screen.rgb)?;
    result["lit_pixels"] = json!(screen.rgb.as_chunks::<3>().0.iter().filter(|pixel| **pixel != [0; 3]).count());
    let base = world.recording(args, "screen", &[part], 0.0, "png")?;
    let file = args.text("file").map(PathBuf::from).or_else(|| base.map(|base| with_ending(&base, "png")));
    if file.is_none() || args.flag("data") {
        result["png_base64"] = base64(&picture).into();
    }
    if let Some(file) = file {
        host::fs::write(&file, picture).map_err(|error| format!("{}: {error}", file.display()))?;
        result["file"] = json!(file);
    }
    Ok(Answer::Now(result))
}

pub fn png(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>> {
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let written = encoder.write_header().and_then(|mut writer| writer.write_image_data(rgb));
    written.map_err(|error| format!("PNG: {error}"))?;
    Ok(file)
}

/// RFC 4648, section 4.
fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let word = group.iter().fold(0_u32, |word, byte| word << 8 | u32::from(*byte)) << (8 * (3 - group.len()));
        for digit in 0..4 {
            let shown = digit <= group.len();
            text.push(if shown { char::from(DIGITS[(word >> (18 - 6 * digit) & 63) as usize]) } else { '=' });
        }
    }
    text
}

pub fn sound(world: &mut World, args: &Args) -> Result {
    let speakers = world.loaded.spec.parts.iter().filter(|part| part.model.contains("Speaker"));
    let all: Vec<String> = speakers.map(|part| part.reference.clone()).collect();
    let part = only("speaker", args.text("part"), &all)?;
    let _ = world.board().take_sound(&part); // what it played before
    let length = args.nanoseconds("seconds")?.unwrap_or(1_000_000_000).max(1);
    let end = world.now() + length;
    let probe = world.add_probe(Probe::Sound(Microphone::new(&part)));
    let args = args.clone();
    Ok(Wait::until(end, move |world| match world.take_probe(probe) {
        Some(Probe::Sound(microphone)) => {
            let base = world.recording(&args, "sound", &[part], seconds(length), "wav")?;
            let file = args.text("file").map(PathBuf::from).or_else(|| base.map(|base| with_ending(&base, "wav")));
            let (mut result, recording) = microphone.finish(file.as_deref())?;
            if args.flag("data") {
                result["wav_base64"] = base64(&recording).into();
            }
            Ok(result)
        }
        _ => Err(GONE.into()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_as_in_the_rfc() {
        for (bytes, text) in
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("foobar", "Zm9vYmFy")]
        {
            assert_eq!(base64(bytes.as_bytes()), text);
        }
    }

    #[test]
    fn pictures_can_be_read_again() {
        let rgb: Vec<u8> = (0..24).map(|n| n * 10).collect();
        let file = png(4, 2, &rgb).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(file)).read_info().unwrap();
        let mut back = vec![0; 24];
        let info = reader.next_frame(&mut back).unwrap();
        assert_eq!((info.width, info.height, back), (4, 2, rgb));
    }
}
