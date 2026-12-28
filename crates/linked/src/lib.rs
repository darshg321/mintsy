//! Every model of the library linked into one program, for tests. The program itself loads them from files.
use board::{Module, Part, PartSpec};

const MODULES: &[&Module] = &[
    &bmp280::MODULE,
    &icm42688p::MODULE,
    &at7456e::MODULE,
    &w25q128::MODULE,
    &max3421e::MODULE,
    &usb_bridges::MODULE,
    &sd_card::MODULE,
    &usb_devices::MODULE,
    &sht4x::MODULE,
    &sgp4x::MODULE,
    &qmc6309::MODULE,
    &tcs34xx::MODULE,
    &tmp117::MODULE,
    &st25dvxxkc::MODULE,
    &icm456xx::MODULE,
    &mcp23xxx::MODULE,
    &ssd1306::MODULE,
    &chargers::MODULE,
    &audio::MODULE,
    &esc::MODULE,
    &crsf::MODULE,
    &gps_ublox::MODULE,
    &qmc5883l::MODULE,
    &analog_video::MODULE,
    &vga_monitor::MODULE,
    &stm32::MODULE,
    &rp2040::MODULE,
    &ws2812::MODULE,
    &spi_nand::MODULE,
    &analog_switch::MODULE,
    &tft::MODULE,
    &esp32s3::MODULE,
    &esp32c3::MODULE,
    &ice40::MODULE,
    &ecp5::MODULE,
    &hdmi_monitor::MODULE,
    &sdram::MODULE,
    &avr8::MODULE,
    &stepper_driver::MODULE,
    &stepper_motor::MODULE,
    &heaters::MODULE,
    &rs485::MODULE,
    &i2c_switch::MODULE,
    &buzzer::MODULE,
];

/// From here on models come from this program and not from files. Call it before a board is loaded.
pub fn register() {
    MODULES.iter().for_each(|module| loader::register(module));
}

/// The behaviour of any part, for `Fabric::new`. A test that writes its parts down by hand gets the figures it leaves out from
/// the entry of the model, as the parts of a real board have them.
pub fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    register();
    if loader::loaded(&spec.model).is_none() {
        return parts::model(spec);
    }
    let library = library::Library::built_in().unwrap_or_else(|why| panic!("{why}"));
    let mut spec = spec.clone();
    let entry = library.entries().find(|entry| entry.model == spec.model);
    for (name, value) in entry.map(library::Entry::defaults).into_iter().flatten() {
        spec.params.entry(name).or_insert(value);
    }
    parts::model(&spec)
}
