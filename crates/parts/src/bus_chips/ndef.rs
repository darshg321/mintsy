//! What a phone finds in the memory of an NFC tag: NFC Forum Type 5 Tag specification (capability container and TLV
//! blocks), NDEF specification (records) and the record types URI, Text and Smart Poster.
use board::Severity;
use serde_json::{Value, json};

/// NFC Forum URI record type definition, table 3.
const URI_PREFIXES: [&str; 36] = [
    "",
    "http://www.",
    "https://www.",
    "http://",
    "https://",
    "tel:",
    "mailto:",
    "ftp://anonymous:anonymous@",
    "ftp://ftp.",
    "ftps://",
    "sftp://",
    "smb://",
    "nfs://",
    "ftp://",
    "dav://",
    "news:",
    "telnet://",
    "imap:",
    "rtsp://",
    "urn:",
    "pop:",
    "sip:",
    "sips:",
    "tftp:",
    "btspp://",
    "btl2cap://",
    "btgoep://",
    "tcpobex://",
    "irdaobex://",
    "file://",
    "urn:epc:id:",
    "urn:epc:tag:",
    "urn:epc:pat:",
    "urn:epc:raw:",
    "urn:epc:",
    "urn:nfc:",
];

/// TLV blocks
const NULL: u8 = 0x00;
const NDEF_MESSAGE: u8 = 0x03;
const TERMINATOR: u8 = 0xFE;

/// The records of the first NDEF message, or why a phone sees an empty or unknown tag. `memory` is what it can read.
pub(super) fn read_tag(memory: &[u8]) -> Result<Vec<Value>, String> {
    let (message, _) = first_message(memory)?.ok_or("there is a capability container but no NDEF message")?;
    describe(message)
}

/// The part of the memory for TLV blocks, as the capability container in front of it says.
fn area(memory: &[u8]) -> Result<&[u8], String> {
    // four bytes, or eight for memories of 2 KB and more
    let &[magic @ (0xE1 | 0xE2), version, length, _] = memory.first_chunk::<4>().ok_or("the tag has no memory")? else {
        return Err("no capability container: block 0 does not begin with E1 or E2".into());
    };
    if version >> 6 != 1 {
        return Err(format!("the capability container has the unknown version {}.{}", version >> 6, version >> 4 & 3));
    }
    let long = memory.get(6..8).map_or(0, |bytes| usize::from(u16::from_be_bytes([bytes[0], bytes[1]])));
    let (start, blocks) = if length > 0 { (4, usize::from(length)) } else { (8, long) };
    if magic == 0xE2 && length > 0 {
        return Err("magic number E2 needs the long capability container".into());
    }
    Ok(&memory[start.min(memory.len())..(start + 8 * blocks).min(memory.len())])
}

/// Kind and value of a TLV block, and what comes after it. Null and terminator are single bytes.
type Block<'a> = (u8, &'a [u8], &'a [u8]);

fn block(area: &[u8]) -> Result<Option<Block<'_>>, String> {
    let (kind, length, rest) = match area {
        [] => return Ok(None),
        [kind @ (NULL | TERMINATOR), rest @ ..] => return Ok(Some((*kind, &[], rest))),
        [kind, 0xFF, high, low, rest @ ..] => (*kind, usize::from(u16::from_be_bytes([*high, *low])), rest),
        [kind, length @ 0..=0xFE, rest @ ..] => (*kind, usize::from(*length), rest),
        _ => return Err("a TLV block has no length".into()),
    };
    let (value, rest) = rest
        .split_at_checked(length)
        .ok_or_else(|| format!("a TLV block of {length} bytes is longer than the memory, where {} are left", rest.len()))?;
    Ok(Some((kind, value, rest)))
}

/// The first NDEF message and what follows it.
type Found<'a> = Option<(&'a [u8], &'a [u8])>;

fn first_message(memory: &[u8]) -> Result<Found<'_>, String> {
    let mut rest = area(memory)?;
    while let Some((kind, value, after)) = block(rest)? {
        match kind {
            NDEF_MESSAGE => return Ok(Some((value, after))),
            TERMINATOR => break,
            _ => rest = after,
        }
    }
    Ok(None)
}

struct Record<'a> {
    /// Type name format.
    format: u8,
    kind: &'a [u8],
    payload: &'a [u8],
}

/// NDEF 1.0, chapter 3. The records, and the bytes after the one that says it is the last.
fn records(mut message: &[u8]) -> Result<(Vec<Record<'_>>, &[u8]), String> {
    let mut found = Vec::new();
    if message.is_empty() {
        return Ok((found, message));
    }
    loop {
        let mut take = |count: usize| {
            let (front, rest) = message.split_at_checked(count).ok_or_else(|| {
                format!("an NDEF record is longer than its message: it needs {count} more bytes where {} are left", message.len())
            })?;
            message = rest;
            Ok::<_, String>(front)
        };
        let flags = take(1)?[0];
        let type_length = usize::from(take(1)?[0]);
        let payload_length = if flags & 0x10 != 0 {
            usize::from(take(1)?[0])
        } else {
            take(4)?.iter().fold(0, |sum, byte| sum << 8 | usize::from(*byte))
        };
        let id_length = if flags & 0x08 != 0 { usize::from(take(1)?[0]) } else { 0 };
        let kind = take(type_length)?;
        take(id_length)?;
        let payload = take(payload_length)?;
        if flags & 0x20 != 0 {
            return Err("chunked NDEF records are not read here".into());
        }
        found.push(Record { format: flags & 7, kind, payload });
        if flags & 0x40 != 0 {
            return Ok((found, message)); // message end
        }
    }
}

fn describe(message: &[u8]) -> Result<Vec<Value>, String> {
    records(message)?.0.iter().map(record).collect()
}

fn record(Record { format, kind, payload }: &Record) -> Result<Value, String> {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Ok(match (format, *kind, *payload) {
        (1, b"U", [prefix, rest @ ..]) => json!({ "type": "uri", "uri": format!("{}{}", prefix_of(*prefix), text(rest)) }),
        (1, b"T", [status, rest @ ..]) => {
            let (language, body) = rest.split_at_checked(usize::from(status & 0x3F)).ok_or("a text record is too short")?;
            json!({ "type": "text", "language": text(language), "text": decoded(*status, body) })
        }
        (1, b"Sp", _) => json!({ "type": "smart-poster", "records": describe(payload)? }),
        _ => {
            let family = ["empty", "nfc", "media", "uri", "external", "unknown", "unchanged", "reserved"][usize::from(*format)];
            json!({ "type": format!("{family}:{}", text(kind)), "payload": payload })
        }
    })
}

fn prefix_of(code: u8) -> &'static str {
    URI_PREFIXES.get(usize::from(code)).copied().unwrap_or("")
}

/// A text is UTF-16 if the status byte says so. What cannot be decoded becomes U+FFFD.
fn decoded(status: u8, body: &[u8]) -> String {
    if status & 0x80 == 0 {
        return String::from_utf8_lossy(body).into_owned();
    }
    let units: Vec<u16> = body.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    String::from_utf16_lossy(&units)
}

/// Something in the memory that phones stumble over.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Trouble {
    pub severity: Severity,
    pub code: &'static str,
    /// Goes on after the name of the tag.
    pub text: String,
}

/// What is wrong with a tag that was meant to be read by phones, that is, one with a capability container. A tag without a
/// message is just empty.
pub(super) fn troubles(memory: &[u8]) -> Vec<Trouble> {
    if area(memory).is_err() {
        return Vec::new();
    }
    let broken = |why: &str| Trouble {
        severity: Severity::Warning,
        code: "nfc-length",
        text: format!("holds a message with a wrong length: {why}. A phone takes the tag for empty or damaged"),
    };
    let (message, after) = match first_message(memory) {
        Ok(Some(found)) => found,
        Ok(None) => return Vec::new(),
        Err(why) => return vec![broken(&why)],
    };
    let (records, left) = match records(message) {
        Ok(found) => found,
        Err(why) => return vec![broken(&why)],
    };
    let mut found = Vec::new();
    if !left.is_empty() {
        // Android refuses such a message as a whole (`NdefMessage`: "trailing data")
        let (length, end) = (message.len(), message.len() - left.len());
        found.push(broken(&format!("the TLV block has {length} bytes, but its last record ends after {end}")));
    }
    let mut swallowed = left.first() == Some(&TERMINATOR);
    for (index, record) in records.iter().enumerate() {
        // only the lengths of the last record can be put right without moving the others
        let whole = (index + 1 == records.len() && left.is_empty()).then_some(message.len());
        match strange_bytes(record) {
            Ok([]) => {}
            Ok(bad) => {
                swallowed |= bad[0] == TERMINATOR;
                found.push(strange(record, bad, whole));
            }
            Err(why) => found.push(broken(&why)),
        }
    }
    // The terminator belongs behind the message unless that fills the memory (as in ST's `ndefT5TPollerWriteRawMessageLen`).
    if !swallowed && !after.is_empty() && !terminated(after) {
        found.push(Trouble {
            severity: Severity::Info,
            code: "nfc-no-terminator",
            text: "has no terminator (FE) after its message. Phones that go by the length read it all the same, but one that \
                   checks the whole tag may refuse it"
                .into(),
        });
    }
    found
}

fn terminated(mut rest: &[u8]) -> bool {
    while let Ok(Some((kind, _, after))) = block(rest) {
        if kind == TERMINATOR {
            return true;
        }
        rest = after;
    }
    false
}

/// The end of an address or a text from where on it is something else. Empty if all is well. The URI record type definition (3.2.3) forbids
/// characters up to 31 and what is not UTF-8; a text may have line ends and tabs.
fn strange_bytes<'a>(record: &Record<'a>) -> Result<&'a [u8], String> {
    fn after_good<'a>(bytes: &'a [u8], allowed: &[u8]) -> &'a [u8] {
        let valid = std::str::from_utf8(bytes).map_or_else(|error| error.valid_up_to(), str::len);
        let control = bytes[..valid].iter().position(|byte| (*byte < 32 || *byte == 127) && !allowed.contains(byte));
        &bytes[control.unwrap_or(valid)..]
    }
    Ok(match (record.format, record.kind, record.payload) {
        (1, b"U", [_, rest @ ..]) => after_good(rest, &[]),
        (1, b"T", [status, rest @ ..]) => {
            let language = usize::from(status & 0x3F);
            let body = rest.get(language..).ok_or("a text record is too short for its language code")?;
            if status & 0x80 == 0 {
                after_good(body, b"\t\r\n")
            } else {
                let (units, odd) = body.as_chunks::<2>();
                let strange = |unit: &[u8; 2]| unit[0] == 0 && unit[1] < 32 && !b"\t\r\n".contains(&unit[1]);
                units.iter().position(strange).map_or(odd, |unit| &body[2 * unit..])
            }
        }
        (1, b"Sp", inside) => {
            for record in &records(inside)?.0 {
                let bad = strange_bytes(record)?;
                if !bad.is_empty() {
                    return Ok(bad);
                }
            }
            &[]
        }
        _ => &[],
    })
}

/// `whole`: length of the message, if this is its last record.
fn strange(record: &Record, bad: &[u8], whole: Option<usize>) -> Trouble {
    let poster = record.kind == b"Sp";
    let what = match record.kind {
        b"U" => "an address",
        b"T" => "a text",
        _ => "a smart poster",
    };
    let mut bytes = bad.iter().take(8).map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(" ");
    if bad.len() > 8 {
        bytes.push_str(" ..");
    }
    let length = record.payload.len();
    let (right, total) = (length - bad.len(), whole.unwrap_or(0));
    let cause = match bad {
        [TERMINATOR, ..] => {
            format!(". FE is the end mark of the tag, so the payload length of the record, {length}, is too large")
        }
        _ => String::new(),
    };
    let remedy = match (bad, whole) {
        ([TERMINATOR, ..], Some(_)) if !poster => {
            format!(": it should be {right}, and the length of the message {} instead of {total}", total - bad.len())
        }
        _ => String::new(),
    };
    let effect = match (record.kind, record.payload) {
        (b"U", [prefix, rest @ ..]) => {
            let address = format!("{}{}", prefix_of(*prefix), String::from_utf8_lossy(&rest[..rest.len() - bad.len()]));
            format!("others open {address} with these bytes added, which leads nowhere")
        }
        _ => "others show these bytes as junk".into(),
    };
    let text = format!(
        "holds {what} with bytes in it that cannot be part of one: {bytes}{cause}{remedy}. Some phones ignore such a record, \
         {effect}"
    );
    Trouble { severity: Severity::Warning, code: "nfc-content", text }
}

/// Memory of a tag that holds this address: capability container, message and terminator.
pub(super) fn uri_tag(uri: &str, bytes: usize) -> Vec<u8> {
    // the longest prefix that fits
    let fits = |(_, prefix): &(usize, &&str)| uri.starts_with(**prefix);
    let best = URI_PREFIXES.iter().enumerate().filter(fits).max_by_key(|(_, prefix)| prefix.len());
    let (code, rest) = best.map_or((0, uri), |(code, prefix)| (code, &uri[prefix.len()..]));
    let payload = 1 + rest.len();
    let mut message = vec![0xD1, 1]; // first and last record, short, well-known type
    if payload < 256 {
        message.push(payload as u8);
    } else {
        message[0] = 0xC1;
        message.extend((payload as u32).to_be_bytes());
    }
    message.extend([b'U', code as u8]);
    message.extend(rest.as_bytes());

    let blocks = bytes / 8;
    let mut tag = match u8::try_from(blocks) {
        Ok(blocks) => vec![0xE1, 0x40, blocks, 0x00],
        Err(_) => vec![0xE2, 0x40, 0x00, 0x00, 0x00, 0x00, (blocks >> 8) as u8, blocks as u8],
    };
    tag.push(NDEF_MESSAGE);
    if message.len() < 0xFF {
        tag.push(message.len() as u8);
    } else {
        tag.push(0xFF);
        tag.extend((message.len() as u16).to_be_bytes());
    }
    tag.extend(message);
    tag.push(TERMINATOR);
    tag
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Example of the URI record type definition, appendix A.1, in a Type 5 tag.
    #[test]
    fn the_example_of_the_specification() {
        let mut tag = vec![0xE1, 0x40, 0x40, 0x00, 0x03, 0x0C];
        tag.extend([0xD1, 0x01, 0x08, 0x55, 0x01]);
        tag.extend(b"nfc.com");
        tag.push(0xFE);
        assert_eq!(read_tag(&tag), Ok(vec![json!({ "type": "uri", "uri": "http://www.nfc.com" })]));
        assert_eq!(uri_tag("http://www.nfc.com", 512), tag);
    }

    #[test]
    fn long_and_foreign_records() {
        let uri = format!("https://example.org/{}", "x".repeat(300));
        assert_eq!(read_tag(&uri_tag(&uri, 8192)), Ok(vec![json!({ "type": "uri", "uri": uri })]));
        let two = [
            0xE1, 0x40, 0x10, 0x00, 0x00, 0x03, 0x11, 0x91, 0x01, 0x05, b'T', 0x02, b'e', b'n', b'h', b'i', 0x52, 0x03, 0x01,
            b'a', b'/', b'b', 7, 0xFE,
        ];
        assert_eq!(
            read_tag(&two),
            Ok(vec![json!({ "type": "text", "language": "en", "text": "hi" }), json!({ "type": "media:a/b", "payload": [7] })])
        );
    }

    #[test]
    fn broken_tags_are_explained() {
        for (tag, wanted) in [
            (&[0_u8; 16][..], "no capability container"),
            (&[0xE1, 0x40, 0x40, 0x00, 0xFE], "no NDEF message"),
            (&[0xE1, 0x40, 0x40, 0x00, 0x03, 0x20, 0xD1], "longer than the memory"),
            (&[0xE1, 0x40, 0x40, 0x00, 0x03, 0x04, 0xD1, 0x01, 0x20, 0x55], "longer than its message"),
        ] {
            assert!(read_tag(tag).is_err_and(|why| why.contains(wanted)), "{tag:02X?}");
        }
        assert_eq!(read_tag(&[0xE1, 0x40, 0x40, 0x00, 0x03, 0x00, 0xFE]), Ok(vec![]));
    }

    /// A 512 byte tag with these TLV blocks.
    fn tag(blocks: &[&[u8]]) -> Vec<u8> {
        let mut tag = [&[0xE1, 0x40, 0x40, 0x00], &*blocks.concat()].concat();
        tag.resize(512, 0);
        tag
    }
    fn codes(memory: &[u8]) -> Vec<&'static str> {
        troubles(memory).iter().map(|trouble| trouble.code).collect()
    }

    /// The bytes a real sketch writes: 13 bytes of payload announced, 10 there, so that the terminator ends up in the address.
    #[test]
    fn lengths_that_take_the_terminator_along() {
        let wrong = tag(&[&[0x03, 0x11, 0xD1, 0x01, 0x0D, 0x55, 0x03], b"darsh.app", &[0xFE]]);
        assert_eq!(read_tag(&wrong), Ok(vec![json!({ "type": "uri", "uri": "http://darsh.app\u{FFFD}\0\0" })]));
        let [Trouble { severity: Severity::Warning, code: "nfc-content", text }] = &troubles(&wrong)[..] else {
            panic!("{:?}", troubles(&wrong))
        };
        for part in ["FE 00 00", "13, is too large", "should be 10", "14 instead of 17", "http://darsh.app "] {
            assert!(text.contains(part), "{part}: {text}");
        }
        let right = tag(&[&[0x03, 0x0E, 0xD1, 0x01, 0x0A, 0x55, 0x04], b"darsh.app", &[0xFE]]);
        assert_eq!(read_tag(&right), Ok(vec![json!({ "type": "uri", "uri": "https://darsh.app" })]));
        assert_eq!(troubles(&right), []);
    }

    #[test]
    fn what_phones_stumble_over() {
        let text = |body: &[u8]| {
            let length = body.len() as u8;
            tag(&[&[0x03, length + 7, 0xD1, 0x01, length + 3, b'T', 0x02], b"en", body, &[0xFE]])
        };
        assert_eq!(codes(&text("Grüße\n".as_bytes())), [""; 0]);
        assert_eq!(codes(&text(b"hi\x01")), ["nfc-content"]);
        assert_eq!(codes(&text(b"hi\xFF")), ["nfc-content"]);
        // UTF-16
        assert_eq!(codes(&tag(&[&[0x03, 0x0B, 0xD1, 0x01, 0x07, b'T', 0x82], b"en\0h\0i", &[0xFE]])), [""; 0]);
        assert_eq!(codes(&tag(&[&[0x03, 0x0B, 0xD1, 0x01, 0x07, b'T', 0x82], b"en\0h\0\x02", &[0xFE]])), ["nfc-content"]);
        // the message goes on after its last record, or its record does not end
        let uri = |tlv: u8, payload: u8| tag(&[&[0x03, tlv, 0xD1, 0x01, payload, 0x55, 0x04], b"a.b", &[0xFE]]);
        assert_eq!(codes(&uri(8, 4)), [""; 0]);
        assert_eq!(codes(&uri(9, 4)), ["nfc-length"], "the terminator is in the message");
        assert_eq!(codes(&uri(8, 5)), ["nfc-length"]);
        let short = [0xE1, 0x40, 0x01, 0x00, 0x03, 0x20, 0xD1, 0x01];
        assert_eq!(codes(&short), ["nfc-length"], "beyond the end of the memory");
        // inside a smart poster
        let poster =
            |last: u8| tag(&[&[0x03, 13, 0xD1, 0x02, 8, b'S', b'p', 0xD1, 0x01, 0x04, 0x55, 0x04, b'a', b'.', last, 0xFE]]);
        assert_eq!((codes(&poster(b'b')), codes(&poster(0))), (vec![], vec!["nfc-content"]));
    }

    #[test]
    fn a_terminator_is_wanted_where_there_is_room() {
        let message = [0x03, 0x08, 0xD1, 0x01, 0x04, 0x55, 0x04, b'a', b'.', b'b'];
        assert_eq!(codes(&tag(&[&message])), ["nfc-no-terminator"]);
        assert_eq!(codes(&tag(&[&message, &[0x00, 0x00, 0xFE]])), [""; 0], "null blocks may come before it");
        assert_eq!(codes(&tag(&[&message, &[0xFD, 0x01, 0x55, 0xFE]])), [""; 0], "and other blocks");
        let full =
            [0xE1, 0x40, 0x02, 0x00, 0x03, 14, 0xD1, 0x01, 10, 0x55, 0x04, b'd', b'a', b'r', b's', b'h', b'.', b'a', b'p', b'p'];
        assert_eq!(troubles(&full), [], "no room");
        // not meant for phones, or still empty
        assert_eq!((codes(&[0; 64]), codes(&tag(&[])), codes(&tag(&[&[0x03, 0x00, 0xFE]]))), (vec![], vec![], vec![]));
    }
}
