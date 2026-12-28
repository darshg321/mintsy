//! Follows a wire backwards: `trace top.bit row column NAME`
use ecp5::{bitstream::Image, database::database, routes::Routes};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let image = Image::read(&std::fs::read(&args[1]).unwrap()).unwrap();
    let database = database();
    let routes = Routes::new(database, database.by_name(image.device).unwrap(), &image.cram);
    for name in &args[4..] {
        let mut net = routes.net(args[2].parse().unwrap(), args[3].parse().unwrap(), name).unwrap();
        for _ in 0..30 {
            print!("R{}C{}_{} <- ", net.row, net.column, database.name(net.name));
            let Some(next) = routes.source(net) else { break };
            net = next;
        }
        println!("nothing; {} known drivers", database.drivers(net.name).len());
    }
}
