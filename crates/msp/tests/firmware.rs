//! The unmodified Betaflight image on the Mini-Air board, questioned over its USB port. Skipped when the project, its
//! firmware or `kicad-cli` is absent. It simulates about four seconds.
use board::SerialPort;
use machine::Machine;
use msp::messages::{ApiVersion, BoardInfo, DetectedSensors, FcVariant, Motors, RawImu, Status};
use msp::{Client, Error, Link, RebootMode};
use std::path::PathBuf;

struct Usb(Machine);

impl Link for Usb {
    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.with(|port| port.send(data));
        Ok(())
    }
    fn receive(&mut self, ms: u32) -> Result<Vec<u8>, String> {
        self.0.run_for(u64::from(ms) * 1_000_000)?;
        Ok(self.with(|port| port.take()))
    }
}

impl Usb {
    /// Uses the only serial port of the board.
    fn with<R>(&mut self, action: impl FnOnce(&mut dyn SerialPort) -> R) -> R {
        let (part, index) = self.0.ports()[0].clone();
        self.0.serial(&part, index, action).expect("a port")
    }
    /// Milliseconds until the PC has opened or lost the port.
    fn wait(&mut self, open: bool) -> u32 {
        for ms in 0..3000 {
            if self.with(|port| port.ready()) == open {
                return ms;
            }
            self.0.run_for(1_000_000).expect("the CPU keeps running");
        }
        panic!("waited 3 s for the port to {}", if open { "open" } else { "close" });
    }
}

fn mini_air() -> Option<Usb> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../boards/mini-air");
    let loaded = kicad::load_board(&path, kicad::Source::Schematic, &[]);
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            eprintln!("skipped: {error:#}");
            return None;
        }
    };
    if !loaded.programs.iter().any(|program| program.file.is_file()) {
        eprintln!("skipped: no firmware image");
        return None;
    }
    Some(Usb(Machine::new(&loaded.spec, parts::model, &loaded.programs).expect("a board that can run it")))
}

#[test]
fn betaflight_answers_over_usb() {
    let Some(mut usb) = mini_air() else { return };
    usb.wait(true);
    let (_, chip) = usb.0.processors().next().expect("a processor");
    let device = chip.status()["usb"]["device"].clone();
    assert_eq!((&device["vendor"], &device["product"]), (&0x0483.into(), &0x5740.into()));
    assert_eq!(device["manufacturer_name"], "Betaflight");

    let mut fc = Client::new(usb);
    assert_eq!(fc.get::<ApiVersion>().expect("version").major, 1);
    assert_eq!(fc.get(), Ok(FcVariant("BTFL".into())));
    let board: BoardInfo = fc.get().expect("board");
    assert_eq!((board.identifier.as_str(), board.board.as_str()), ("F405", "MINIAIR"));
    let sensors: DetectedSensors = fc.get().expect("sensors");
    assert_eq!((sensors.gyro_name(), sensors.baro_name(), sensors.mag_name()), ("ICM42688P", "BMP280", "QMC5883L"));
    let status: Status = fc.get().expect("status");
    assert!(status.has(Status::GYRO | Status::ACC | Status::BARO) && !status.armed());
    // level and still: 1 g is 2048 counts
    let imu: RawImu = fc.get().expect("imu");
    assert!((1900..2200).contains(&imu.acc[2]), "{imu:?}");
    fc.set_motors(&[1100, 1200, 1300, 1400]).expect("motors");
    assert_eq!(fc.get::<Motors>().expect("motors").0[..4], [1100, 1200, 1300, 1400]);
    fc.set_motors(&[1000; 4]).expect("motors");
    assert_eq!(fc.call(199, &[]), Err(Error::Refused));

    let mut cli = fc.cli().expect("prompt");
    assert!(cli.run("status").expect("status").contains("GYRO: (1) ICM42688P"));
    assert!(cli.run("resource").expect("resource").contains("resource MOTOR 1 C06"));
    let dump = cli.run("dump all").expect("dump");
    assert!(dump.starts_with("# version\n") && dump.ends_with("\nsave"), "{} bytes", dump.len());
    assert!(dump.lines().count() > 1500);
    assert_eq!(cli.run("set small_angle = 91").as_deref(), Ok("small_angle set to 91"));
    assert!(cli.save().expect("last words").ends_with("Rebooting"));

    // the restart takes the port with it, and the setting survives in flash
    fc.link().wait(false);
    assert!(fc.link().wait(true) > 100, "a PC needs that long to notice a new device");
    let mut cli = fc.cli().expect("prompt");
    assert!(cli.run("get small_angle").expect("setting").starts_with("small_angle = 91\n"));
    cli.leave().expect("last words");

    fc.reboot(RebootMode::Firmware).expect("reboot");
    fc.link().wait(false);
    fc.link().wait(true);
    assert_eq!(fc.get(), Ok(FcVariant("BTFL".into())));
}
