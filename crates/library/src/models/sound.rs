//! Microphones, audio converters, amplifiers and speakers.
use super::{CHIP, Model};

pub(super) const MODELS: &[Model] = &[Model { name: "Speaker", roles: &["1", "2"], required: &["1", "2"], ..CHIP }];
