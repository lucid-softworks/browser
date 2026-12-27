//! WebDriver BiDi connections negotiated by a classic HTTP session.
use std::io::{self, ErrorKind};
use std::net::TcpStream;

use serde_json::{json, Value};
use tungstenite::handshake::{machine::TryParse, server};
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Error, Message, WebSocket};

#[derive(Default)]
pub(super) struct Endpoint {
    sockets: Vec<WebSocket<TcpStream>>,
}

impl Endpoint {
    pub(super) fn accept(&mut self, mut stream: TcpStream, headers: &[u8]) -> io::Result<()> {
        // The HTTP dispatcher has already read the handshake. Validate it
        // before switching protocols. Browser-originated requests are denied.
        let Ok(Some((size, request))) = server::Request::try_parse(headers) else {
            return super::write_response(&mut stream, 400, "Bad Request", "{}");
        };
        let host = stream.local_addr()?.to_string();
        if request.headers().contains_key("origin")
            || !request
                .headers()
                .get("host")
                .is_some_and(|v| v == host.as_str())
        {
            return super::write_response(&mut stream, 403, "Forbidden", "{}");
        }
        let Ok(response) = server::create_response(&request) else {
            return super::write_response(&mut stream, 400, "Bad Request", "{}");
        };
        server::write_response(&mut stream, &response).map_err(io::Error::other)?;
        stream.set_nonblocking(true)?;
        self.sockets.push(WebSocket::from_partially_read(
            stream,
            headers[size..].to_vec(),
            Role::Server,
            Some(WebSocketConfig::default().read_buffer_size(4096)),
        ));
        Ok(())
    }

    pub(super) fn poll(&mut self) {
        // Keep command processing on the engine thread. Bound each turn so
        // that a busy socket cannot starve HTTP requests or page timers.
        self.sockets.retain_mut(|socket| match pump(socket) {
            Ok(()) => true,
            Err(Error::Io(e)) => e.kind() == ErrorKind::WouldBlock,
            Err(_) => false,
        });
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        for socket in &mut self.sockets {
            let _ = socket.close(None);
        }
    }
}

fn pump(socket: &mut WebSocket<TcpStream>) -> tungstenite::Result<()> {
    socket.flush()?;
    for _ in 0..16 {
        match socket.read()? {
            Message::Text(text) => socket.send(Message::text(reply(&text).to_string()))?,
            Message::Close(_) => return socket.flush(),
            _ => (),
        }
    }
    Ok(())
}

fn reply(text: &str) -> Value {
    let command: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let id = command["id"].as_u64().filter(|&n| n < 1 << 53);
    let method = command["method"].as_str();
    if id.is_none() || method.is_none() || !command["params"].is_object() {
        return json!({"type":"error", "id":id, "error":"invalid argument",
                      "message":"Expected a command id, method and parameters"});
    }
    match method {
        Some("session.status") => json!({"type":"success", "id":id,
                                        "result":{"ready":true,"message":"ok"}}),
        _ => json!({"type":"error", "id":id, "error":"unknown command",
                   "message":"Unknown command"}),
    }
}
