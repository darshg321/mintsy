//! Picks what the page shows out of the parts' state.
use crate::runner::State;
use crate::signal_path::{self, VideoPath};
use crate::video::{Background, Osd, Picture, View};
use board::Ns;
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// State too big or too raw for the page.
const HIDDEN: [&str; 5] = ["font", "font_version", "chars", "attributes", "brightness"];

/// The video signal at the transmitter, `None` when none arrives.
fn received(describe: &Value) -> Option<&Value> {
    let parts = describe["parts"].as_object()?;
    let vtx = parts.values().find(|p| p["model"] == "VtxTramp")?;
    Some(&vtx["state"]["transmitting"]).filter(|v| v.is_object())
}

/// The picture in the goggles right now.
pub fn of(state: &State, camera: Option<&Arc<Picture>>) -> View {
    let Some(signal) = received(&state.describe) else {
        // New noise ten times a second of simulated time.
        return View { pal: true, background: Background::Static(state.now / 100_000_000), overlays: Vec::new() };
    };
    let source = signal["source"].as_str().unwrap_or_default();
    let from_camera = state.describe["parts"][source]["model"] == "AnalogCamera";
    let background = match (from_camera, camera) {
        (false, _) => Background::Plain,
        (true, Some(image)) => Background::Image(image.clone()),
        (true, None) => Background::Scene(state.attitude),
    };
    let names = signal["overlays"].as_array().map_or(&[][..], Vec::as_slice);
    let overlays =
        names.iter().filter_map(Value::as_str).filter_map(|chip| osd(&state.describe["parts"][chip]["state"], state.now));
    View { pal: signal["pal"].as_bool().unwrap_or(true), background, overlays: overlays.collect() }
}

/// Reads what the AT7456E model reports about its display.
fn osd(state: &Value, now: Ns) -> Option<Osd> {
    let number = |key: &str| state[key].as_i64().unwrap_or(0);
    let bytes = |key: &str| -> Vec<u8> { state[key].as_array().map_or_default(|a| a.iter().map(byte).collect()) };
    let (on, off) = (number("blink_on_ms").max(1) as u64, number("blink_off_ms").max(1) as u64);
    let percent = |value: &Value| (value.as_f64().unwrap_or(0.0) * 2.0).clamp(0.0, 255.0) as u8;
    Some(Osd {
        characters: bytes("chars"),
        attributes: bytes("attributes"),
        font: Arc::new(base64(state["font"].as_str()?)?),
        offset: (number("offset_x") as i32, number("offset_y") as i32),
        box_everywhere: state["background_everywhere"].as_bool().unwrap_or(false),
        box_level: percent(&state["background_percent"]),
        levels: state["brightness"]
            .as_array()
            .map_or_default(|rows| rows.iter().map(|r| [percent(&r[0]), percent(&r[1])]).collect()),
        blink_off: now / 1_000_000 % (on + off) >= on,
    })
}

fn byte(value: &Value) -> u8 {
    value.as_u64().unwrap_or(0) as u8
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let digit = |letter: u8| match letter {
        b'A'..=b'Z' => Some(letter - b'A'),
        b'a'..=b'z' => Some(letter - b'a' + 26),
        b'0'..=b'9' => Some(letter - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    for group in text.trim_end_matches('=').as_bytes().chunks(4) {
        let bits = group.iter().try_fold(0_u32, |bits, letter| Some(bits << 6 | u32::from(digit(*letter)?)))?;
        let bits = bits << (6 * (4 - group.len()));
        bytes.extend_from_slice(&bits.to_be_bytes()[1..group.len()]);
    }
    Some(bytes)
}

/// The video path for the page, and for the self-test: hops, and where the picture stops.
pub fn path(state: &State) -> Option<VideoPath> {
    let source = received(&state.describe).and_then(|v| v["source"].as_str());
    signal_path::live_path(&state.spec, &state.describe, source)
}

pub fn path_json(state: &State) -> Value {
    match path(state) {
        Some(path) => {
            let live = received(&state.describe).is_some();
            json!({ "live": live, "hops": path.hops, "stops_at": path.stops_at, "reason": path.reason })
        }
        None => Value::Null,
    }
}

/// A part's state without raw memory dumps.
pub fn part_for_page(part: &Value) -> Value {
    let mut part = part.clone();
    if let Some(state) = part.get_mut("state").and_then(Value::as_object_mut) {
        *state = std::mem::take(state).into_iter().filter(|(key, _)| !HIDDEN.contains(&key.as_str())).collect::<Map<_, _>>();
    }
    part
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_with_and_without_padding() {
        for (text, bytes) in
            [("", &b""[..]), ("Zg==", b"f"), ("Zm8=", b"fo"), ("Zm9v", b"foo"), ("Zm9vYmFy+/8=", b"foobar\xfb\xff")]
        {
            assert_eq!(base64(text).as_deref(), Some(bytes), "{text}");
        }
        assert_eq!(base64("Zm9v!"), None);
    }
}
