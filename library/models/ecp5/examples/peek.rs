use ecp5::{bitstream::Image, cram::Settings, database::database};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let image = Image::read(&std::fs::read(&args[1]).unwrap()).unwrap();
    let database = database();
    let device = database.by_name(image.device).unwrap();
    for tile in device.at(args[2].parse().unwrap(), args[3].parse().unwrap()) {
        let settings = Settings::new(database, &image.cram, tile).unwrap();
        println!("{} frame {} bit {}", database.name(settings.kind.name), tile.frame, tile.bit);
        for choice in &settings.kind.choices { println!("  {} {:?}", database.name(choice.name), settings.option(choice).map(|o| database.name(o))); }
    }
}
