//! Batteries, chargers and converters beyond the plain regulators of `regulator.rs`.
mod boost;
mod charger;
mod cycle;
mod lipo;

use board::{Part, PartSpec};

pub(crate) fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "PowerPathCharger" => Box::new(charger::PowerPathCharger::new(spec)),
        "LiPo" => Box::new(lipo::LiPo::new(spec)),
        "Boost" => Box::new(boost::Boost::new(spec)),
        _ => return None,
    })
}
