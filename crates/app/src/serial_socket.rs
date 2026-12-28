//! Hands a serial port of the board to a web page, as binary frames over a WebSocket.
use crate::http::{self, Request};
use control::Session;
use std::io;
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;
use tungstenite::{Error, Message, WebSocket};

static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);

/// How long a WebSocket waits for input before it looks for output again.
const TURN: Duration = Duration::from_millis(2);
/// One attached program. Dropping it frees the port.
struct Client {
    id: u64,
    session: Session,
}

impl Client {
    /// The previous client's channel closes, which ends its connection.
    fn attach(session: &Session, port: usize) -> Result<(Self, Receiver<Vec<u8>>), String> {
        let id = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
        let (output, received) = mpsc::channel();
        session.attach(id, port, output)?;
        Ok((Self { id, session: session.clone() }, received))
    }
    fn send(&self, data: Vec<u8>) -> io::Result<()> {
        self.session.data(self.id, data).map_err(|e| io::Error::new(io::ErrorKind::BrokenPipe, e))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.session.detach(self.id);
    }
}

/// Pages allowed to open the port: this one, and the Betaflight app. Any other site a browser happens to show
/// could otherwise reconfigure the board.
fn is_welcome(request: &Request) -> bool {
    request.is_same_host()
        || request.origin_host().is_some_and(|host| {
            matches!(host, "localhost" | "127.0.0.1" | "tauri.localhost")
                || host == "betaflight.com"
                || host.ends_with(".betaflight.com")
        })
}

pub fn websocket(request: &Request, stream: TcpStream, session: &Session, port: usize) -> io::Result<()> {
    if !is_welcome(request) {
        return http::Response::error(403, "This page may not use the board's serial ports.\n").write(&mut &stream, false, true);
    }
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(TURN))?;
    let mut socket = http::accept_websocket(request, stream)?;
    let (client, output) = Client::attach(session, port).map_err(io::Error::other)?;
    let result = pump(&mut socket, &client, &output);
    let _ = socket.close(None);
    let _ = socket.flush();
    result
}

fn pump(socket: &mut WebSocket<TcpStream>, client: &Client, output: &Receiver<Vec<u8>>) -> io::Result<()> {
    loop {
        loop {
            match output.try_recv() {
                Ok(data) => socket.send(Message::binary(data)).map_err(io::Error::other)?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()), // replaced by a newer client
            }
        }
        match socket.read() {
            Ok(Message::Binary(data)) => client.send(data.to_vec())?,
            Ok(Message::Text(text)) => client.send(text.as_bytes().to_vec())?,
            Ok(_) => {}
            Err(Error::Io(e)) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(Error::ConnectionClosed) => return Ok(()),
            Err(e) => return Err(io::Error::other(e)),
        }
    }
}
