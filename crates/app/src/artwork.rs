//! Copper and silkscreen drawings of the board, plotted once by `kicad-cli`.
use kicad::run_kicad;
use std::ffi::OsStr;
use std::path::Path;

/// SVG fragments in board millimetres. They use `currentColor` for ink and `--hole` for holes, so the page
/// decides the colours.
#[derive(Debug, Default)]
pub struct Artwork {
    layers: Vec<(&'static str, String)>,
}

const LAYERS: [(&str, &str); 4] =
    [("front-copper", "F.Cu"), ("front-silk", "F.SilkS"), ("back-copper", "B.Cu"), ("back-silk", "B.SilkS")];

const PLOT: [&str; 8] =
    ["pcb", "export", "svg", "--mode-single", "--page-size-mode", "2", "--exclude-drawing-sheet", "--black-and-white"];

impl Artwork {
    /// Works on a copy, because `kicad-cli` may write next to the file it opens.
    pub fn plot(pcb: &Path) -> Result<Self, String> {
        let folder = std::env::temp_dir().join(format!("boardsim-{}", std::process::id()));
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let result = plot_layers(pcb, &folder);
        let _ = std::fs::remove_dir_all(&folder); // best effort, it is only a temp folder
        result.map(|layers| Self { layers })
    }
    pub fn layer(&self, name: &str) -> Option<&str> {
        self.layers.iter().find(|(n, _)| *n == name).map(|(_, svg)| svg.as_str())
    }
}

fn plot_layers(pcb: &Path, folder: &Path) -> Result<Vec<(&'static str, String)>, String> {
    let copy = folder.join("board.kicad_pcb");
    std::fs::copy(pcb, &copy).map_err(|e| format!("{}: {e}", pcb.display()))?;
    let mut layers = Vec::new();
    for (name, layer) in LAYERS {
        let svg = folder.join(format!("{name}.svg"));
        // Drill marks belong to the copper; on silkscreen they would be ink.
        let drills = if layer.ends_with(".Cu") { "2" } else { "0" };
        let mut arguments: Vec<&OsStr> = PLOT.iter().map(OsStr::new).collect();
        arguments.extend(["--drill-shape-opt", drills, "--layers", layer, "--output"].map(OsStr::new));
        arguments.extend([svg.as_os_str(), copy.as_os_str()]);
        run_kicad(&arguments, folder).map_err(|e| format!("{e:#}"))?;
        let text = std::fs::read_to_string(&svg).map_err(|e| format!("{}: {e}", svg.display()))?;
        layers.push((name, fragment(&text)));
    }
    Ok(layers)
}

/// The drawing inside the `<svg>` element, with black and white replaced by page colours.
fn fragment(svg: &str) -> String {
    let start = svg.find("<g").unwrap_or(svg.len());
    let end = svg.rfind("</svg>").unwrap_or(svg.len()).max(start);
    svg[start..end].replace("#000000", "currentColor").replace("#FFFFFF", "var(--hole)").replace("#ffffff", "var(--hole)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_drawing_and_recolours_it() {
        let svg = "<?xml?><svg viewBox=\"0 0 4 4\"><title>x</title><g style=\"fill:#000000\"><path style=\"fill:#FFFFFF\"/></g>\n</svg>";
        assert_eq!(fragment(svg), "<g style=\"fill:currentColor\"><path style=\"fill:var(--hole)\"/></g>\n");
        assert_eq!(fragment("nonsense"), "");
    }
}
