//! What the base has to know of a model before it makes a part of it.

#[derive(Debug, Clone, Copy)]
pub struct Model {
    pub name: &'static str,
    /// Role names; empty when pins are named by pad number.
    pub roles: &'static [&'static str],
    /// Without these the model cannot work, so a part lacking one is not identified as this model.
    pub required: &'static [&'static str],
    /// (supply, return) pairs that must be wired for the part to run.
    pub supplies: &'static [(&'static str, &'static str)],
    /// Pins that always drive their net.
    pub outputs: &'static [&'static str],
    /// (output, chip select): drives only while selected.
    pub shared_output: Option<(&'static str, &'static str)>,
    /// A plug-in module, wired by the harness.
    pub external: bool,
    /// Runs a program: listed in `BoardSpec::processors`.
    pub processor: bool,
    /// Pads without a role are I/O pins called by their number.
    pub numbered_io: bool,
    /// Figures an entry must have for this model.
    pub needs: &'static [&'static str],
}

impl Model {
    pub const CHIP: Self = Self {
        name: "",
        roles: &[],
        required: &[],
        supplies: &[],
        outputs: &[],
        shared_output: None,
        external: false,
        processor: false,
        numbered_io: false,
        needs: &[],
    };
    /// A module that hangs on wires instead of pads.
    pub const PLUG: Self = Self { external: true, ..Self::CHIP };
}
