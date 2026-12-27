//! The boards on the bench, each switched on when the first test asks for it.
use e2e::{Outcome, Setup, mini_air_is_here, run};
use std::sync::OnceLock;

fn switch_on(name: &str, setup: &Setup) -> Option<Outcome> {
    if !mini_air_is_here() {
        return None;
    }
    let outcome = run(setup).unwrap_or_else(|error| panic!("{name}: {error}"));
    // for looking up what happened after a failure
    let folder = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("mini_air");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(format!("{name}.txt")), outcome.page()).unwrap();
    let seconds = outcome.simulated as f64 / 1e9;
    println!("{name}: {seconds:.1} s simulated in {:.1} s, written to {}", outcome.wall_seconds, folder.display());
    Some(outcome)
}

fn project_settings_file() -> Vec<String> {
    let home = std::env::var("HOME").unwrap();
    // read only when the project is there, see `switch_on`
    let text = std::fs::read_to_string(format!("{home}/coding/mini-air/firmware/betaflight/miniair_setup.txt"));
    e2e::cli_lines(&text.unwrap_or_default())
}

macro_rules! boards {
    ($($(#[$meta:meta])* $name:ident: $setup:expr;)*) => {$(
        $(#[$meta])*
        pub fn $name() -> Option<&'static Outcome> {
            static BOARD: OnceLock<Option<Outcome>> = OnceLock::new();
            BOARD.get_or_init(|| switch_on(stringify!($name), &$setup)).as_ref()
        }
    )*};
}

boards! {
    healthy: Setup::healthy();
    /// Nothing typed into the CLI.
    untouched: Setup::untouched();
    /// What the project says to paste after flashing.
    project_settings: Setup { settings: project_settings_file(), ..Setup::untouched() };
    healthy_again: Setup::healthy();
    swapped_twice: Setup::with(&["swap U2.13 U2.14", "swap U2.13 U2.14"]);

    gyro_clock_and_data_swapped: Setup::with(&["swap U2.13 U2.14"]);
    gyro_interrupt_cut: Setup::with(&["cut U2.4"]);
    gyro_select_cut: Setup::with(&["cut U2.12"]);
    gyro_supply_cut: Setup::with(&["cut U2.8"]);

    no_i2c_pull_ups: Setup::with(&["remove R19", "remove R20"]);
    sda_grounded: Setup::with(&["short /SDA GND"]);
    flash_select_cut: Setup::with(&["cut U7.1"]);
    no_osd_crystal: Setup::with(&["remove X1"]);
    no_mcu_crystal: Setup::with(&["remove X3"]);
    wrong_mcu_crystal: Setup::with(&["value X3 25MHz"]);

    boot_button_held: Setup::file("crates/e2e/boards/boot-button-held.toml", &[]);
    boot_button_held_without_r14: Setup::file("crates/e2e/boards/boot-button-held.toml", &["remove R14"]);
    straight_esc_cable: Setup::file("boards/mini-air/straight-esc-cable.toml", &["remove USB1"]);
    without_c11: Setup::with(&["remove C11"]);

    usb_only: Setup::with(&["remove BAT1"]);
    battery_only: Setup::with(&["remove USB1"]);
    reversed_battery: Setup::with(&["swap BAT1.POS BAT1.NEG", "remove USB1"]);
    one_cell: Setup::file("crates/e2e/boards/one-cell.toml", &["remove USB1"]);
    empty_pack: Setup::file("crates/e2e/boards/empty-pack.toml", &[]);
    ruined_pack: Setup::file("crates/e2e/boards/ruined-pack.toml", &[]);
    wrong_divider: Setup::with(&["value R12 200k"]);
}
