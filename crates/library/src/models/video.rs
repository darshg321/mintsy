//! Monitors.
use super::{Model, PLUG};

pub(super) const MODELS: &[Model] =
    &[Model { name: "VgaMonitor", roles: &["RED", "GREEN", "BLUE", "HSYNC", "VSYNC", "GND"], ..PLUG }];
