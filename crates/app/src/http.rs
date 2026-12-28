//! Just enough HTTP/1.1 for one local page: requests, responses and the WebSocket upgrade.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use tungstenite::protocol::Role;
use tungstenite::{WebSocket, handshake::derive_accept_key};

const MAX_HEADER_BYTES: u64 = 16 * 1024;
const MAX_BODY_BYTES: u64 = 64 * 1024;
/// A file of a board that is dropped on the page. A `.kicad_pcb` has some megabytes.
const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// `None` when the client closed the connection between requests.
    pub fn read(reader: &mut impl BufRead) -> io::Result<Option<Self>> {
        let mut head = reader.take(MAX_HEADER_BYTES);
        let mut line = String::new();
        if head.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let mut words = line.split_whitespace();
        let (Some(method), Some(target), Some(version)) = (words.next(), words.next(), words.next()) else {
            return Err(invalid("not an HTTP request"));
        };
        if !version.starts_with("HTTP/1.") {
            return Err(invalid("unsupported HTTP version"));
        }
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut request = Self { method: method.to_owned(), path: decode(path), ..Self::default() };
        request.query = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
            .map(|(key, value)| (decode(key), decode(value)))
            .collect();
        loop {
            let mut line = String::new();
            if head.read_line(&mut line)? == 0 {
                return Err(invalid("the request header is cut off or too long"));
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').ok_or_else(|| invalid("bad header line"))?;
            request.headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
        let length: u64 = request.header("content-length").unwrap_or("0").parse().map_err(|_| invalid("bad content length"))?;
        // only the page itself may send that much
        let most = if request.path == "/drop" && request.is_same_host() { MAX_FILE_BYTES } else { MAX_BODY_BYTES };
        if length > most || request.header("transfer-encoding").is_some() {
            return Err(invalid("request body too large"));
        }
        head.into_inner().take(length).read_to_end(&mut request.body)?;
        Ok(Some(request))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    pub fn param(&self, name: &str) -> Option<&str> {
        self.query.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    pub fn wants_websocket(&self) -> bool {
        self.header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
    }
    pub fn keeps_alive(&self) -> bool {
        !self.header("connection").is_some_and(|c| c.eq_ignore_ascii_case("close"))
    }
    /// Host part of the page that opened this connection. Programs send none.
    pub fn origin_host(&self) -> Option<&str> {
        let origin = self.header("origin")?;
        let host = origin.split_once("://").map_or(origin, |(_, rest)| rest);
        Some(strip_port(host))
    }
    /// Asked for by an address, as this computer, or by a name of the Tailscale network. Programs may leave the name out.
    pub fn is_known_host(&self) -> bool {
        self.header("host").is_none_or(|host| {
            let host = strip_port(host).trim_matches(['[', ']']);
            host == "localhost" || !host.contains('.') || host.ends_with(".ts.net") || host.parse::<std::net::IpAddr>().is_ok()
        })
    }
    pub fn is_same_host(&self) -> bool {
        self.origin_host().is_none_or(|origin| self.header("host").is_some_and(|h| strip_port(h) == origin))
    }
}

fn strip_port(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Percent-decoding, with `+` as a space.
fn decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        let hex = |b: &u8| (*b as char).to_digit(16);
        match (first, tail) {
            (b'%', [a, b, after @ ..]) if hex(a).is_some() && hex(b).is_some() => {
                bytes.push((hex(a).unwrap_or(0) * 16 + hex(b).unwrap_or(0)) as u8);
                rest = after;
            }
            (b'+', _) => bytes.push(b' '),
            _ => bytes.push(*first),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    pub fn ok(content_type: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self { status: 200, content_type, body: body.into() }
    }
    pub fn error(status: u16, message: &str) -> Self {
        Self { status, content_type: "text/plain; charset=utf-8", body: message.into() }
    }
    pub fn write(&self, stream: &mut impl Write, keep_alive: bool, with_body: bool) -> io::Result<()> {
        let reason = match self.status {
            200 => "OK",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            _ => "Error",
        };
        let mut out = format!(
            "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
             X-Content-Type-Options: nosniff\r\nConnection: {}\r\n\r\n",
            self.status,
            self.content_type,
            self.body.len(),
            if keep_alive { "keep-alive" } else { "close" }
        )
        .into_bytes();
        if with_body {
            out.extend_from_slice(&self.body);
        }
        stream.write_all(&out)?;
        stream.flush()
    }
}

/// Answers a WebSocket upgrade. A browser drops the connection when it asks for subprotocols and gets none
/// back; the Betaflight app asks for "binary" (older versions "wsSerial"), so the first one is accepted.
pub fn accept_websocket(request: &Request, mut stream: TcpStream) -> io::Result<WebSocket<TcpStream>> {
    let key = request.header("sec-websocket-key").ok_or_else(|| invalid("no WebSocket key"))?;
    let protocol = request.header("sec-websocket-protocol").and_then(|p| p.split(',').next()).map(str::trim);
    let protocol = protocol.map_or_else(String::new, |p| format!("Sec-WebSocket-Protocol: {p}\r\n"));
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n{protocol}\r\n",
        derive_accept_key(key.as_bytes())
    )?;
    stream.flush()?;
    Ok(WebSocket::from_raw_socket(stream, Role::Server, None))
}

pub fn reader(stream: &TcpStream) -> io::Result<BufReader<TcpStream>> {
    Ok(BufReader::new(stream.try_clone()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> io::Result<Option<Request>> {
        Request::read(&mut text.as_bytes())
    }

    #[test]
    fn reads_a_request_with_query_and_body() {
        let text =
            "POST /a%20b?nets=%2FSCL,x&on HTTP/1.1\r\nHost: pop:8420\r\nOrigin: http://pop:8420\r\nContent-Length: 2\r\n\r\nhi";
        let request = read(text).unwrap().unwrap();
        assert_eq!((request.method.as_str(), request.path.as_str(), request.body.as_slice()), ("POST", "/a b", &b"hi"[..]));
        assert_eq!(request.param("nets"), Some("/SCL,x"));
        assert_eq!(request.param("on"), Some(""));
        assert!(request.is_same_host() && request.keeps_alive() && !request.wants_websocket());
    }

    #[test]
    fn refuses_nonsense_without_hanging() {
        assert!(read("").unwrap().is_none());
        assert!(read("\x16\x03\x01").is_err());
        assert!(read("GET / HTTP/1.1\r\nno colon\r\n\r\n").is_err());
        assert!(read("GET / HTTP/1.1\r\nContent-Length: 9999999\r\n\r\n").is_err());
        assert!(read(&format!("GET /{} HTTP/1.1\r\n\r\n", "x".repeat(20_000))).is_err());
    }

    #[test]
    fn other_sites_are_told_apart() {
        let request = read("GET /ws HTTP/1.1\r\nHost: localhost:8420\r\nOrigin: https://example.com\r\n\r\n").unwrap().unwrap();
        assert!(!request.is_same_host());
        assert_eq!(request.origin_host(), Some("example.com"));
    }

    #[test]
    fn percent_decoding_survives_bad_escapes() {
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%zz%41+b"), "%zzA b");
        assert_eq!(decode("%é"), "%é");
    }
}
