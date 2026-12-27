//! Hands the firmware's USB serial port to a program on the network: raw bytes over TCP, or binary frames
//! over a WebSocket for the Betaflight web app.
use crate::http::{self, Request};
use crate::runner::{Handle, Request as SimRequest};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;
use tungstenite::{Error, Message, WebSocket};

static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);

/// How long a WebSocket waits for input before it looks for output again.
const TURN: Duration = Duration::from_millis(2);
/// A program that sends nothing for this long is not opening a WebSocket. MSP clients speak much later than
/// a browser, which sends its request at once.
const FIRST_BYTES: Duration = Duration::from_millis(200);

/// One attached program. Dropping it frees the port.
struct Client {
    id: u64,
    handle: Handle,
}

impl Client {
    /// The previous client's channel closes, which ends its connection.
    fn attach(handle: &Handle) -> Result<(Self, Receiver<Vec<u8>>), String> {
        let id = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
        let (output, received) = mpsc::channel();
        handle.send(SimRequest::UsbOpen { client: id, output })?;
        Ok((Self { id, handle: handle.clone() }, received))
    }
    fn send(&self, data: Vec<u8>) -> io::Result<()> {
        let request = SimRequest::UsbData { client: self.id, data };
        self.handle.send(request).map_err(|e| io::Error::new(io::ErrorKind::BrokenPipe, e))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.handle.send(SimRequest::UsbClose { client: self.id });
    }
}

/// Serves the port for as long as the listener works.
pub fn listen(listener: &TcpListener, handle: &Handle) {
    for stream in listener.incoming().flatten() {
        let handle = handle.clone();
        std::thread::spawn(move || {
            let _ = serve(stream, &handle); // the client went away; the next one may connect
        });
    }
}

fn serve(stream: TcpStream, handle: &Handle) -> io::Result<()> {
    stream.set_nodelay(true)?;
    // The Betaflight app opens ws://localhost:5761 unless told otherwise, so this port speaks both.
    stream.set_read_timeout(Some(FIRST_BYTES))?;
    let mut first = [0; 4];
    let is_http = matches!(stream.peek(&mut first), Ok(4)) && &first == b"GET ";
    stream.set_read_timeout(None)?;
    if !is_http {
        return raw(stream, handle);
    }
    match Request::read(&mut http::reader(&stream)?)? {
        Some(request) if request.wants_websocket() => websocket(&request, stream, handle),
        _ => http::Response::error(400, "This is the board's USB serial port. The page is on the other port.\n").write(
            &mut &stream,
            false,
            true,
        ),
    }
}

fn raw(mut stream: TcpStream, handle: &Handle) -> io::Result<()> {
    let (client, output) = Client::attach(handle).map_err(io::Error::other)?;
    let mut writer = stream.try_clone()?;
    std::thread::spawn(move || {
        while let Ok(data) = output.recv() {
            if writer.write_all(&data).is_err() {
                break;
            }
        }
        let _ = writer.shutdown(Shutdown::Both); // replaced by a newer client: end the reader too
    });
    let mut buffer = [0; 4096];
    loop {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            return Ok(());
        }
        client.send(buffer[..count].to_vec())?;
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

pub fn websocket(request: &Request, stream: TcpStream, handle: &Handle) -> io::Result<()> {
    if !is_welcome(request) {
        return http::Response::error(403, "This page may not use the board's USB port.\n").write(&mut &stream, false, true);
    }
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(TURN))?;
    let mut socket = http::accept_websocket(request, stream)?;
    let (client, output) = Client::attach(handle).map_err(io::Error::other)?;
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
