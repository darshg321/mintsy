//! Message framing (Betaflight `src/main/msp/msp_serial.c`).

/// Replies hold at most a 4 KB flash block plus its header. A longer length is a corrupted one.
const MAX_PAYLOAD: usize = 8 * 1024;
/// Marks a v2 frame inside a v1 frame.
const V2_IN_V1: u8 = 255;
/// In a v1 reply: the real length follows as 16 bits.
const JUMBO: u8 = 255;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Version {
    /// `$M`, commands up to 254, XOR checksum.
    V1,
    /// `$X`, 16-bit commands, CRC-8/DVB-S2.
    V2,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    Request,
    Reply,
    /// The flight controller refused the request.
    Error,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Frame {
    pub version: Version,
    pub direction: Direction,
    pub command: u16,
    pub flags: u8,
    pub payload: Vec<u8>,
}

impl Frame {
    /// A request in the oldest version that can carry it.
    pub fn request(command: u16, payload: &[u8]) -> Self {
        let fits_v1 = command < u16::from(V2_IN_V1) && payload.len() < usize::from(JUMBO);
        let version = if fits_v1 { Version::V1 } else { Version::V2 };
        Self { version, direction: Direction::Request, command, flags: 0, payload: payload.to_vec() }
    }

    /// The bytes on the wire. Version 1 has no room for flags or for commands above 254; those are cut off.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.payload.len() + 12);
        out.push(b'$');
        out.push(if self.version == Version::V1 { b'M' } else { b'X' });
        out.push(match self.direction {
            Direction::Request => b'<',
            Direction::Reply => b'>',
            Direction::Error => b'!',
        });
        let len = self.payload.len() as u16;
        match self.version {
            Version::V1 => {
                out.push(len.min(u16::from(JUMBO)) as u8);
                out.push(self.command as u8);
                if len >= u16::from(JUMBO) {
                    out.extend(len.to_le_bytes());
                }
                out.extend(&self.payload);
                out.push(xor(&out[3..]));
            }
            Version::V2 => {
                out.push(self.flags);
                out.extend(self.command.to_le_bytes());
                out.extend(len.to_le_bytes());
                out.extend(&self.payload);
                out.push(crc8_dvb_s2(&out[3..]));
            }
        }
        out
    }
}

fn xor(data: &[u8]) -> u8 {
    data.iter().fold(0, |sum, byte| sum ^ byte)
}

fn crc8_dvb_s2(data: &[u8]) -> u8 {
    data.iter()
        .fold(0, |crc, byte| (0..8).fold(crc ^ byte, |crc: u8, _| if crc & 0x80 != 0 { crc << 1 ^ 0xD5 } else { crc << 1 }))
}

/// Finds frames in a stream. Other bytes between them, such as CLI text, are skipped.
#[derive(Default, Debug)]
pub struct Decoder {
    pending: Vec<u8>,
    bad_frames: u64,
}

enum Parsed {
    Frame(Frame, usize),
    /// Could still become a frame.
    Short,
    No,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Frames that started well but had a wrong checksum or an impossible length.
    pub fn bad_frames(&self) -> u64 {
        self.bad_frames
    }

    pub fn push(&mut self, data: &[u8]) -> Vec<Frame> {
        self.pending.extend_from_slice(data);
        let mut frames = Vec::new();
        let mut at = 0;
        while let Some(start) = self.pending[at..].iter().position(|&byte| byte == b'$') {
            at += start;
            match parse(&self.pending[at..]) {
                Parsed::Frame(frame, len) => {
                    frames.push(frame);
                    at += len;
                }
                Parsed::Short => {
                    self.pending.drain(..at);
                    return frames;
                }
                Parsed::No => {
                    if is_header(&self.pending[at..]) {
                        self.bad_frames += 1;
                    }
                    // only the '$' is given up, so a good frame swallowed by a damaged one is still found
                    at += 1;
                }
            }
        }
        self.pending.clear();
        frames
    }
}

fn is_header(data: &[u8]) -> bool {
    matches!(data, [b'$', b'M' | b'X', b'<' | b'>' | b'!', ..])
}

fn parse(data: &[u8]) -> Parsed {
    let version = match data.get(1) {
        None => return Parsed::Short,
        Some(b'M') => Version::V1,
        Some(b'X') => Version::V2,
        Some(_) => return Parsed::No,
    };
    let direction = match data.get(2) {
        None => return Parsed::Short,
        Some(b'<') => Direction::Request,
        Some(b'>') => Direction::Reply,
        Some(b'!') => Direction::Error,
        Some(_) => return Parsed::No,
    };
    let body = &data[3..];
    let parsed = if version == Version::V1 { parse_v1(body) } else { parse_v2(body) };
    match parsed {
        Ok((version, command, flags, payload, len)) => {
            let payload = payload.to_vec();
            Parsed::Frame(Frame { version, direction, command, flags, payload }, 3 + len)
        }
        Err(Problem::Short) => Parsed::Short,
        Err(Problem::Damaged) => Parsed::No,
    }
}

enum Problem {
    Short,
    Damaged,
}

/// Version, command, flags, payload, and the length of everything including the checksum.
type Body<'a> = (Version, u16, u8, &'a [u8], usize);

fn parse_v1(body: &[u8]) -> Result<Body<'_>, Problem> {
    let [size, command, rest @ ..] = body else { return Err(Problem::Short) };
    let (head, size) = match (*size, *command, rest) {
        // long wrapped frames have a layout of their own; nobody sends them unless asked in kind
        (JUMBO, V2_IN_V1, _) => return Err(Problem::Damaged),
        (JUMBO, _, [low, high, ..]) => (4, usize::from(u16::from_le_bytes([*low, *high]))),
        (JUMBO, _, _) => return Err(Problem::Short),
        (size, _, _) => (2, usize::from(size)),
    };
    let payload = checked(body, head, size, xor)?;
    if *command == V2_IN_V1 {
        let (version, command, flags, payload, len) = parse_v2(payload).map_err(|_| Problem::Damaged)?;
        if len != size {
            return Err(Problem::Damaged);
        }
        return Ok((version, command, flags, payload, head + size + 1));
    }
    Ok((Version::V1, u16::from(*command), 0, payload, head + size + 1))
}

fn parse_v2(body: &[u8]) -> Result<Body<'_>, Problem> {
    let &[flags, c0, c1, s0, s1, ..] = body else { return Err(Problem::Short) };
    let size = usize::from(u16::from_le_bytes([s0, s1]));
    let payload = checked(body, 5, size, crc8_dvb_s2)?;
    Ok((Version::V2, u16::from_le_bytes([c0, c1]), flags, payload, 5 + size + 1))
}

/// The payload behind `head` bytes of header, if the checksum over both is right.
fn checked(body: &[u8], head: usize, size: usize, sum: fn(&[u8]) -> u8) -> Result<&[u8], Problem> {
    if size > MAX_PAYLOAD {
        return Err(Problem::Damaged);
    }
    let end = head + size;
    let Some(&expected) = body.get(end) else { return Err(Problem::Short) };
    if sum(&body[..end]) != expected {
        return Err(Problem::Damaged);
    }
    Ok(&body[head..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(version: Version, command: u16, payload: &[u8]) -> Frame {
        Frame { version, direction: Direction::Reply, command, flags: 0, payload: payload.to_vec() }
    }

    #[test]
    fn known_frames() {
        // the configurator's first request, MSP_API_VERSION
        assert_eq!(Frame::request(1, &[]).encode(), b"$M<\x00\x01\x01");
        // protocol 0, API 1.49: 03 ^ 01 ^ 00 ^ 01 ^ 31 = 32
        let reply = b"$M>\x03\x01\x00\x01\x31\x32";
        assert_eq!(Decoder::new().push(reply), [frame(Version::V1, 1, &[0, 1, 49])]);
        // MSP v2 specification, "Hello world" request 100 and its v1 wrapping
        let native =
            b"\x24\x58\x3c\xa5\x42\x42\x12\x00\x48\x65\x6c\x6c\x6f\x20\x66\x6c\x79\x69\x6e\x67\x20\x77\x6f\x72\x6c\x64\x82";
        let hello = Frame {
            version: Version::V2,
            direction: Direction::Request,
            command: 0x4242,
            flags: 0xA5,
            payload: b"Hello flying world".to_vec(),
        };
        assert_eq!(hello.encode(), native);
        assert_eq!(Decoder::new().push(native), std::slice::from_ref(&hello));
        let wrapped = b"\x24\x4d\x3c\x18\xff\xa5\x42\x42\x12\x00\x48\x65\x6c\x6c\x6f\x20\x66\x6c\x79\x69\x6e\x67\x20\x77\x6f\x72\x6c\x64\x82\xe1";
        assert_eq!(Decoder::new().push(wrapped), [hello]);
        // what Betaflight answers to a request it does not know
        let refused = Decoder::new().push(b"$M!\x00\xc7\xc7");
        assert_eq!((refused[0].direction, refused[0].command), (Direction::Error, 199));
    }

    #[test]
    fn round_trips_at_every_length_and_split() {
        for version in [Version::V1, Version::V2] {
            for len in [0, 1, 2, 63, 254, 255, 256, 1000, 4096] {
                let payload: Vec<u8> = (0..len).map(|i| (i * 31 + 7) as u8).collect();
                let sent = frame(version, 71, &payload);
                let wire = sent.encode();
                assert_eq!(Decoder::new().push(&wire), std::slice::from_ref(&sent));
                let mut decoder = Decoder::new();
                let mut got = Vec::new();
                for chunk in wire.chunks(3) {
                    got.extend(decoder.push(chunk));
                }
                assert_eq!(got, [sent]);
            }
        }
    }

    #[test]
    fn requests_use_v2_only_when_they_must() {
        assert_eq!(Frame::request(101, &[]).version, Version::V1);
        assert_eq!(Frame::request(0x300A, &[]).version, Version::V2);
        assert_eq!(Frame::request(1, &[0; 255]).version, Version::V2);
    }

    #[test]
    fn every_corrupted_byte_is_noticed_and_the_next_frame_survives() {
        for version in [Version::V1, Version::V2] {
            let good = frame(version, 108, &[1, 2, 3, 4, 5, 6]);
            let wire = good.encode();
            for at in 0..wire.len() {
                for flip in [0x01, 0x80, 0xFF] {
                    let mut stream = wire.clone();
                    stream[at] ^= flip;
                    stream.extend(&wire);
                    // enough traffic to get past a length that was damaged upwards
                    stream.extend(std::iter::repeat_n(0, 9000));
                    let mut decoder = Decoder::new();
                    assert_eq!(decoder.push(&stream), std::slice::from_ref(&good), "{version:?}, byte {at} ^ {flip:#x}");
                }
            }
        }
    }

    #[test]
    fn text_between_frames_is_skipped() {
        let good = frame(Version::V1, 2, b"BTFL");
        let mut stream = b"\r\n# cost: 5$ or $M maybe $".to_vec();
        stream.extend(good.encode());
        stream.extend(b"tail$");
        let mut decoder = Decoder::new();
        assert_eq!(decoder.push(&stream), [good]);
        assert_eq!(decoder.bad_frames(), 0);
    }
}
