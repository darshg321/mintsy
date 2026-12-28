//! Constants of nature and of the materials a board is made of.

/// H/m
pub const MU_0: f64 = 1.256_637_062e-6;
/// F/m
pub const EPS_0: f64 = 8.854_187_813e-12;
/// m/s
pub const LIGHT: f64 = 299_792_458.0;

/// Annealed copper at 20 °C, Ω·m (IEC 60028:1925). Foil may have somewhat more, which the uncertainty of the results
/// takes in.
pub const COPPER: f64 = 1.724e-8;
/// Rise of the resistance per kelvin, from 20 °C (IEC 60028:1925).
pub const COPPER_PER_KELVIN: f64 = 0.00393;
/// Copper, W/(m·K).
pub const COPPER_HEAT: f64 = 385.0;

/// Millimetres to metres.
pub const MM: f64 = 1e-3;
