//! Copper and silkscreen drawings of the board, plotted once by `kicad-cli`.
use std::path::{Path, PathBuf};
use std::process::Command;

/// SVG fragments in board millimetres. They use `currentColor` for ink and `--hole` for holes, so the page
/// decides the colours.
#[derive(Debug, Default)]
pub struct Artwork {
    layers: Vec<(&'static str, String)>,
}

const LAYERS: [(&str, &str); 4] =
    [("front-copper", "F.Cu"), ("front-silk", "F.SilkS"), ("back-copper", "B.Cu"), ("back-silk", "B.SilkS")];

impl Artwork {
    /// Works on a copy, because `kicad-cli` may write next to the file it opens.
    pub fn plot(pcb: &Path) -> Result<Self, String> {
        let cli = find_cli().ok_or("kicad-cli not found (set KICAD_CLI to its path)")?;
        let folder = std::env::temp_dir().join(format!("boardsim-{}", std::process::id()));
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let result = plot_layers(&cli, pcb, &folder);
        let _ = std::fs::remove_dir_all(&folder); // best effort, it is only a temp folder
        result.map(|layers| Self { layers })
    }
    pub fn layer(&self, name: &str) -> Option<&str> {
        self.layers.iter().find(|(n, _)| *n == name).map(|(_, svg)| svg.as_str())
    }
}

fn plot_layers(cli: &Path, pcb: &Path, folder: &Path) -> Result<Vec<(&'static str, String)>, String> {
    let copy = folder.join("board.kicad_pcb");
    std::fs::copy(pcb, &copy).map_err(|e| format!("{}: {e}", pcb.display()))?;
    let mut layers = Vec::new();
    for (name, layer) in LAYERS {
        let svg = folder.join(format!("{name}.svg"));
        // Drill marks belong to the copper; on silkscreen they would be ink.
        let drills = if layer.ends_with(".Cu") { "2" } else { "0" };
        let output = Command::new(cli)
            .args([
                "pcb",
                "export",
                "svg",
                "--mode-single",
                "--page-size-mode",
                "2",
                "--exclude-drawing-sheet",
                "--black-and-white",
            ])
            .args(["--drill-shape-opt", drills, "--layers", layer, "--output"])
            .arg(&svg)
            .arg(&copy)
            .output()
            .map_err(|e| format!("{}: {e}", cli.display()))?;
        if !output.status.success() {
            return Err(format!("kicad-cli: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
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

fn find_cli() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("KICAD_CLI") {
        return Some(path.into());
    }
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH").map_or_default(|p| std::env::split_paths(&p).collect());
    if let Some(home) = std::env::var_os("HOME") {
        folders.push(Path::new(&home).join(".local/bin")); // not on PATH in a non-login shell
    }
    folders.into_iter().map(|f| f.join("kicad-cli")).find(|p| p.is_file())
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
