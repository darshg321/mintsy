//! Betaflight as a USB disk: the flight log in the flash chip, offered as a FAT drive. Here the computer reads it as its driver would:
//! USB mass storage class, bulk-only transport 1.0, with SCSI commands inside.
use e2e::{Bench, Setup, mini_air_is_here};
use msp::{Client, RebootMode};
use usb::{Description, Trouble, control, read, write};

const SECOND: u64 = 1_000_000_000;

struct Disk<'a> {
    bench: &'a mut Bench,
    reference: String,
    input: u8,
    output: u8,
}

impl Disk<'_> {
    /// Sends a command and reads its answer. `Err` with the state that the drive gives.
    fn ask(&mut self, command: &[u8], wanted: usize) -> Result<Vec<u8>, u8> {
        let machine = &mut self.bench.machine;
        let mut wrapper = [0; 31];
        wrapper[..4].copy_from_slice(b"USBC");
        wrapper[4] = command[0]; // comes back with the state
        wrapper[8..12].copy_from_slice(&(wanted as u32).to_le_bytes());
        wrapper[12] = 0x80;
        wrapper[14] = command.len() as u8;
        wrapper[15..15 + command.len()].copy_from_slice(command);
        write(machine, &self.reference, self.output, &wrapper, SECOND).unwrap();
        let mut data = Vec::new();
        if wanted > 0 {
            match read(machine, &self.reference, self.input, 64, wanted, 2 * SECOND) {
                // a refused command halts the endpoint until the computer clears that
                Err(Trouble::Stall) => {
                    let clear = [0x02, 1, 0, 0, self.input, 0, 0, 0];
                    control(machine, &self.reference, clear, &[], SECOND).unwrap();
                }
                other => data = other.unwrap(),
            }
        }
        let state = read(machine, &self.reference, self.input, 64, 13, SECOND).unwrap();
        assert_eq!((&state[..4], state[4], state.len()), (&b"USBS"[..], command[0], 13));
        if state[12] == 0 { Ok(data) } else { Err(state[12]) }
    }
}

#[test]
fn the_flight_log_is_a_disk() {
    if !mini_air_is_here() {
        return;
    }
    let mut bench = Bench::new(&Setup::untouched()).unwrap();
    bench.run_until(5 * SECOND, 1_000_000, |bench| bench.port().is_open()).unwrap().expect("a port");
    bench.run_ms(1000).unwrap();
    Client::new(bench.port()).reboot(RebootMode::MassStorage).unwrap();
    let is_disk = |device: &Description| device.interfaces.iter().any(|interface| interface.class == [8, 6, 0x50]);
    let limit = bench.machine.now() + 10 * SECOND;
    let found = bench.run_until(limit, 1_000_000, |bench| bench.computer.devices().any(|(_, _, device)| is_disk(device)));
    found.unwrap().expect("a disk");
    let (_, reference, device) = bench.computer.devices().next().unwrap();
    assert_eq!((device.vendor, device.product, device.manufacturer.as_str()), (0x0483, 0x5720, "Betaflight"));
    let endpoint = |input: bool| {
        let all = &device.interfaces[0].endpoints;
        all.iter().find(|endpoint| (endpoint.address & 0x80 != 0) == input).unwrap().address
    };
    let (reference, input, output) = (reference.to_owned(), endpoint(true), endpoint(false));
    let mut disk = Disk { bench: &mut bench, reference, input, output };
    // INQUIRY, TEST UNIT READY, READ CAPACITY(10)
    let name = disk.ask(&[0x12, 0, 0, 0, 36, 0], 36).unwrap();
    assert_eq!(String::from_utf8_lossy(&name[8..32]).trim_end(), "BETAFLT Onboard Flash");
    assert_eq!(disk.ask(&[0; 6], 0), Ok(Vec::new()));
    let size = disk.ask(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8).unwrap();
    assert_eq!(size[4..], [0, 0, 2, 0], "blocks of 512 bytes");
    // a command that no disk has is refused, and the drive goes on
    assert_eq!(disk.ask(&[0xEE, 0, 0, 0, 0, 0], 16), Err(1));
    // READ(10): the partition table, and the first block of its partition
    let mut block = |number: [u8; 4]| {
        let [a, b, c, d] = number;
        disk.ask(&[0x28, 0, a, b, c, d, 0, 0, 1, 0], 512).unwrap()
    };
    let table = block([0; 4]);
    assert_eq!((table[450], &table[510..]), (0x0C, &[0x55, 0xAA][..]), "one FAT32 partition");
    let first = u32::from_le_bytes([table[454], table[455], table[456], table[457]]);
    let system = block(first.to_be_bytes());
    assert_eq!((&system[82..90], &system[510..]), (&b"FAT32   "[..], &[0x55, 0xAA][..]));
}
