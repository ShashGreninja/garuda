use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::{accept_hdr, http, Error as WsError, Message};

const DEFAULT_SOCKET: &str = "/run/policy-engine/engine.sock";

fn main() -> anyhow::Result<()> {
    let mut socket = DEFAULT_SOCKET.to_string();
    let mut port: u16 = 8787;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--socket" => socket = args.next().expect("--socket needs a path"),
            "--port" => port = args.next().expect("--port needs a number").parse()?,
            other => anyhow::bail!("unknown argument {other:?}"),
        }
    }
    let allowed = std::env::var("BRIDGE_ORIGIN").ok();
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    eprintln!("bridge: ws://127.0.0.1:{port} -> {socket}");
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let (socket, allowed) = (socket.clone(), allowed.clone());
        std::thread::spawn(move || {
            if let Err(e) = serve(stream, &socket, allowed.as_deref()) {
                eprintln!("bridge: connection ended: {e:#}");
            }
        });
    }
    Ok(())
}

fn serve(stream: TcpStream, socket: &str, allowed: Option<&str>) -> anyhow::Result<()> {
    let check = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        let origin = req
            .headers()
            .get("Origin")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let ok = match allowed {
            Some(a) => origin == a,
            None => origin.starts_with("chrome-extension://"),
        };
        if ok {
            Ok(resp)
        } else {
            Err(http::Response::builder()
                .status(403)
                .body(Some("forbidden origin".to_string()))
                .unwrap())
        }
    };
    let mut ws = accept_hdr(stream, check).map_err(|e| anyhow::anyhow!("handshake failed: {e}"))?;

    let mut engine = UnixStream::connect(socket)?;
    let reader = engine.try_clone()?;
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(50)))?;
    loop {
        match ws.read() {
            Ok(Message::Text(t)) => {
                if !t.contains('\n') {
                    engine.write_all(t.as_bytes())?;
                    engine.write_all(b"\n")?;
                }
            }
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(WsError::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return Ok(()),
        }
        loop {
            match rx.try_recv() {
                Ok(line) => ws.send(Message::Text(line))?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
    }
}
