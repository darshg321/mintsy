//! What a phone finds in the memory of an NFC tag: NFC Forum Type 5 Tag specification (capability container and TLV
//! blocks), NDEF specification (records) and the record types URI, Text and Smart Poster.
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

/// Why no phone can read a tag that somebody wrote a message to. `None` for a good message, an empty tag or no tag at all.
pub(super) fn unreadable(memory: &[u8]) -> Option<String> {
    let written = matches!(memory.first(), Some(0xE1 | 0xE2));
    match first_message(memory) {
        _ if !written => None,
        Ok(None) => None,
        Ok(Some((message, _))) => describe(message).err(),
        Err(why) => Some(why),
    }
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
}
