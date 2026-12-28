//! What the pads of a design are.
use ecp5::{bitstream::Image, circuit::Circuit, database::database, design::Design};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let image = Image::read(&std::fs::read(&args[1]).unwrap()).unwrap();
    let table = database().by_name(image.device).unwrap().package(args.get(2).map_or("CABGA256", |a| a)).unwrap();
    println!("{:?}", Circuit::new(&image).unwrap().clocks);
    let design = Design::new(&image).unwrap();
    println!("size {:?} waves {} troubles {:?}", design.size, design.engine.has_waves(), design.troubles);
    for (index, pad) in design.pads.iter().enumerate().filter(|(_, pad)| pad.is_input || pad.is_output) {
        let ball = table.iter().find(|(_, pio)| **pio == pad.pio).map_or("-", |(ball, _)| ball);
        println!(
            "{index} {ball} in {} {} out {} bits {:?} {} {:?}",
            pad.input, pad.is_input, pad.is_output, pad.bit_clock, pad.standard, pad.pull
        );
    }
}
