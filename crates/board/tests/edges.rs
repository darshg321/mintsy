//! Bytes, characters, bursts and clocks at a pin that follows single edges: exactly the edges of the timing diagrams, at
//! their times. The expected edges come from the definitions of the buses, not from the code that makes them.
use board::{Ahead, BoardSpec, Clock, Fabric, Level, Ns, PartSpec, PinEvent, PinId, PinSpec, SerialByte, Wave};

const WIRES: [&str; 5] = ["SCK", "MOSI", "CS", "TX", "GND"];

/// Two processors on the same wires. U1 has its turn first.
fn board() -> Fabric {
    let part = |reference: &str| PartSpec {
        reference: reference.into(),
        model: "MCU".into(),
        pins: WIRES.iter().map(|net| PinSpec { number: (*net).into(), name: (*net).into(), net: Some((*net).into()) }).collect(),
        ..PartSpec::default()
    };
    let spec = BoardSpec {
        name: "test".into(),
        processors: vec!["U1".into(), "U2".into()],
        nets: WIRES.map(String::from).to_vec(),
        parts: vec![part("U1"), part("U2")],
        faults: Vec::new(),
    };
    let mut fabric = Fabric::new(&spec, |_| None).expect("board builds");
    let ground = pin(&fabric, 0, "GND");
    fabric.drive(ground, 0.0, 0.05);
    fabric
}
fn pin(fabric: &Fabric, processor: usize, name: &str) -> PinId {
    fabric.pin_of(fabric.processors()[processor], name).expect("pin")
}
/// The edges at a pin of a processor since the last call.
fn edges(fabric: &mut Fabric, processor: usize, wires: &[&str]) -> Vec<Vec<(Ns, bool)>> {
    let events = fabric.take_events(fabric.processors()[processor]);
    let of = |name: &&str| {
        let own = pin(fabric, processor, name);
        let edge = |event: &PinEvent| match event {
            PinEvent::Level { at, pin, level } if *pin == own => Some((*at, *level == Level::High)),
            _ => None,
        };
        events.iter().filter_map(edge).collect()
    };
    wires.iter().map(of).collect()
}
/// `count` edges, the first at `start` in the direction `first`.
fn train(start: Ns, step: Ns, first: bool, count: u64) -> Vec<(Ns, bool)> {
    (0..count).map(|n| (start + n * step, first == (n % 2 == 0))).collect()
}

#[test]
fn spi_bytes_are_the_edges_of_the_timing_diagram() {
    for mode in 0..4 {
        let (rests_high, late) = (mode & 2 != 0, mode & 1 != 0);
        let mut fabric = board();
        let [sck, mosi, cs] = ["SCK", "MOSI", "CS"].map(|name| pin(&fabric, 0, name));
        let ear = pin(&fabric, 1, "SCK");
        fabric.drive(cs, 0.0, 30.0);
        fabric.drive(sck, if rests_high { 3.3 } else { 0.0 }, 30.0);
        fabric.drive(mosi, 0.0, 30.0);
        fabric.advance_to(5_000);
        assert!(!fabric.spi_by_edges(Some(sck), Some(mosi)));
        fabric.want_edges(ear, true);
        assert!(fabric.spi_by_edges(Some(sck), Some(mosi)));
        edges(&mut fabric, 1, &[]);
        // a 16-bit frame is handed over as two bytes at the same time, a third byte comes after a pause
        let sent = [0xA5, 0x0F, 0x36];
        let starts: Vec<Ns> = (0..24).map(|bit| if bit < 16 { 5_000 + bit * 100 } else { 7_000 + (bit - 16) * 100 }).collect();
        fabric.spi_transfer(Some(sck), Some(mosi), None, sent[0], 10_000_000, mode);
        fabric.spi_transfer(Some(sck), Some(mosi), None, sent[1], 10_000_000, mode);
        fabric.advance_to(7_000);
        fabric.spi_transfer(Some(sck), Some(mosi), None, sent[2], 10_000_000, mode);
        // the master hands over a byte when it ends and is free to go on, but nobody may see the select go up before that
        fabric.advance_to(7_010);
        fabric.drive(cs, 3.3, 30.0);
        fabric.advance_to(7_900);
        fabric.drive(cs, 0.0, 30.0);

        let seen = edges(&mut fabric, 1, &["SCK", "MOSI", "CS"]);
        assert_eq!(seen[2], [(7_800, true), (7_900, false)]);
        // CPHA 0 takes the bit at the first of the two edges of a clock, in the middle of the bit; CPHA 1 at the second
        let first = if late { 0 } else { 50 };
        let clocks = |from: Ns, count| train(from + first, 50, !rests_high, count);
        assert_eq!(seen[0], [clocks(5_000, 32), clocks(7_000, 16)].concat(), "mode {mode}");
        for (bit, start) in starts.iter().enumerate() {
            let wanted = sent[bit / 8] << (bit % 8) & 0x80 != 0;
            let level = |time: Ns| seen[1].iter().rev().find(|(at, _)| *at <= time).is_some_and(|(_, high)| *high);
            assert!((0..100).all(|offset| level(start + offset) == wanted), "mode {mode}, bit {bit}");
        }
    }
}

#[test]
fn a_character_is_its_edges() {
    let mut fabric = board();
    let [sender, ear] = [0, 1].map(|processor| pin(&fabric, processor, "TX"));
    fabric.drive(sender, 3.3, 30.0);
    fabric.want_edges(ear, true);
    fabric.advance_to(1_000);
    edges(&mut fabric, 1, &[]);
    // 0x13 with even parity at 1 Mbaud: start, 1 1 0 0 1 0 0 0, parity 1 (three ones), stop. The next one follows at once.
    let byte = SerialByte { even_parity: true, ..SerialByte::new(0x13, 1_000_000) };
    fabric.send_serial(sender, byte);
    fabric.send_serial(sender, SerialByte::new(0x55, 1_000_000));
    fabric.advance_to(50_000);
    let mut wanted: Vec<(Ns, bool)> = [(0, false), (1, true), (3, false), (5, true), (6, false), (9, true)]
        .map(|(bit, high)| (1_000 + bit * 1_000, high))
        .into();
    // 0x55 is a square wave from its start bit on
    wanted.extend(train(12_000, 1_000, false, 10));
    assert_eq!(edges(&mut fabric, 1, &["TX"])[0], wanted);
}

#[test]
fn a_burst_is_its_edges() {
    let mut fabric = board();
    let [sender, ear] = [0, 1].map(|processor| pin(&fabric, processor, "TX"));
    fabric.drive(sender, 0.0, 30.0);
    fabric.want_edges(ear, true);
    fabric.advance_to(1_000);
    edges(&mut fabric, 1, &[]);
    // two bits of DShot600: 1.67 us each, high for 1.25 us (one) and 0.625 us (zero)
    let shape = vec![(0, true), (1_250, false), (1_670, true), (2_295, false)];
    fabric.send_wave(sender, Wave { start: 1_500, length: 3_340, idle_high: false, edges: shape });
    fabric.advance_to(9_000);
    assert_eq!(edges(&mut fabric, 1, &["TX"])[0], [(1_500, true), (2_750, false), (3_170, true), (3_795, false)]);
}

/// U1 has had its turn until 1 us when U2 starts to send at 100 ns. Nothing gets lost or squeezed together.
#[test]
fn a_processor_that_catches_up_sends_every_edge_at_its_own_time() {
    let late = |send: &dyn Fn(&mut Fabric, PinId)| {
        let mut fabric = board();
        let [ear, sender] = [0, 1].map(|processor| pin(&fabric, processor, "TX"));
        fabric.want_edges(ear, true);
        fabric.drive(sender, 0.0, 30.0);
        fabric.advance_to(1_000);
        edges(&mut fabric, 0, &[]);
        fabric.advance_to(100);
        send(&mut fabric, sender);
        fabric.advance_to(1_000);
        let until_now = edges(&mut fabric, 0, &["TX"]).concat();
        fabric.advance_to(3_000);
        (until_now, edges(&mut fabric, 0, &["TX"]).concat())
    };
    let clock = Clock { start: 100, rising: true, hertz: 50_000_000, divider: 1 };
    let (before, after) = late(&|fabric, pin| fabric.send_clock(pin, 3.3, clock));
    assert_eq!(before, train(100, 10, true, 91));
    assert_eq!(after, train(1_010, 10, false, 200));
    // 0x55 inverted at 5 Mbaud, ten bits of 200 ns
    let byte = SerialByte { inverted: true, ..SerialByte::new(0x55, 5_000_000) };
    let (before, after) = late(&|fabric, pin| fabric.send_serial(pin, byte));
    assert_eq!([before, after].concat(), train(100, 200, true, 10));
    let wave =
        Wave { start: 100, length: 1_300, idle_high: false, edges: vec![(0, true), (300, false), (600, true), (700, false)] };
    let (before, after) = late(&|fabric, pin| fabric.send_wave(pin, wave.clone()));
    assert_eq!((before, after), (vec![(100, true), (400, false), (700, true), (800, false)], Vec::new()));
}

#[test]
fn events_that_lie_ahead_are_heard_in_the_order_of_their_times() {
    let mut fabric = board();
    let (wire, listener) = (pin(&fabric, 0, "MOSI"), fabric.processors()[1]);
    fabric.drive(wire, 0.0, 30.0);
    fabric.take_events(listener);
    // the clock of the board stays where it was, and each edge has the time of whoever makes it
    for (at, volts) in [(300, 3.3), (100, 0.0), (200, 3.3), (100, 0.0)] {
        fabric.advance_to(at);
        fabric.drive(wire, volts, 30.0);
    }
    let mut ahead = Ahead::default();
    assert_eq!((ahead.hear(&mut fabric, listener, 99), ahead.next(&fabric)), (None, Some(100)));
    let heard: Vec<Ns> = std::iter::from_fn(|| ahead.hear(&mut fabric, listener, 250)).map(|event| event.at()).collect();
    assert_eq!((heard, ahead.next(&fabric)), (vec![100, 100, 200], Some(300)));
}

/// UM10204: nine clocks a byte, data stable while the clock is high. At the speed that the master names.
#[test]
fn i2c_bytes_are_edges_at_the_speed_of_the_bus() {
    for hz in [100_000, 1_000_000] {
        let mut fabric = board();
        let [scl, sda, ear] = [(0, "SCK"), (0, "MOSI"), (1, "SCK")].map(|(processor, name)| pin(&fabric, processor, name));
        for line in [scl, sda] {
            fabric.drive(line, 3.3, 4_700.0); // the pull-ups
        }
        fabric.want_edges(ear, true);
        fabric.i2c_rate(Some(scl), hz);
        fabric.advance_to(1_000);
        edges(&mut fabric, 1, &[]);
        assert_eq!(fabric.i2c_start(Some(scl), Some(sda), 0x52, false), board::I2cResult::Nack);
        fabric.i2c_stop(Some(scl));
        fabric.advance_to(1_000_000);
        let seen = edges(&mut fabric, 1, &["SCK", "MOSI"]);
        let rising: Vec<Ns> = seen[0].iter().filter(|(_, high)| *high).map(|(at, _)| *at).collect();
        // nine clocks of the address byte and the one of the stop condition
        assert_eq!(rising.len(), 10, "{hz}: {seen:?}");
        assert!(rising.windows(2).take(8).all(|pair| pair[1] - pair[0] == 1_000_000_000 / Ns::from(hz)), "{hz}: {rising:?}");
        let level = |time: Ns| seen[1].iter().rev().find(|(at, _)| *at <= time).is_none_or(|(_, high)| *high);
        let byte = rising[..8].iter().fold(0, |byte, at| byte << 1 | u8::from(level(*at)));
        assert_eq!((byte, level(rising[8])), (0x52 << 1, true), "nobody pulls the acknowledge low");
    }
}
