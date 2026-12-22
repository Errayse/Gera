use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use crate::InspectError;
use crate::inspector::GeraInspector;
use crate::rpc::handle_json_rpc;

/// Start a blocking HTTP/1.1 JSON-RPC 2.0 server on `addr` using `std::net::TcpListener`.
pub fn serve_http(mut inspector: GeraInspector, addr: &str) -> Result<(), InspectError> {
    let listener = TcpListener::bind(addr)?;
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        let _ = handle_connection(&mut inspector, stream);
    }
    Ok(())
}

/// Serve up to `max_requests` HTTP/1.1 JSON-RPC 2.0 requests on an already-bound `TcpListener`.
/// Runs on the caller's thread (no `Send` bound required on `GeraInspector`).
pub fn serve_http_n(
    inspector: &mut GeraInspector,
    listener: &TcpListener,
    max_requests: usize,
) -> Result<(), InspectError> {
    for stream in listener.incoming().take(max_requests) {
        let stream = stream?;
        handle_connection(inspector, stream)?;
    }
    Ok(())
}

fn handle_connection(inspector: &mut GeraInspector, mut stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);

    let mut request_line = String::new();
    let bytes_read = reader.read_line(&mut request_line)?;
    if bytes_read == 0 {
        return Ok(());
    }

    let mut content_length: usize = 0;
    loop {
        let mut header_line = String::new();
        let n = reader.read_line(&mut header_line)?;
        if n == 0 || header_line == "\r\n" || header_line == "\n" {
            break;
        }
        if let Some((name, val)) = header_line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
            && let Ok(parsed) = val.trim().parse::<usize>()
        {
            content_length = parsed;
        }
    }

    let method = request_line.split_whitespace().next().unwrap_or_default();
    if method != "POST" {
        let body = r#"{"error":"Only HTTP POST JSON-RPC 2.0 is supported"}"#;
        let response = format!(
            "HTTP/1.1 405 Method Not Allowed\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes())?;
        return stream.flush();
    }

    let mut body_bytes = vec![0u8; content_length];
    reader.read_exact(&mut body_bytes)?;
    let body_str = String::from_utf8_lossy(&body_bytes);

    let rpc_resp = handle_json_rpc(inspector, &body_str);
    let http_resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{rpc_resp}",
        rpc_resp.len()
    );
    stream.write_all(http_resp.as_bytes())?;
    stream.flush()
}
