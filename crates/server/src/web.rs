//! built-in http/1.1 server for viewing live logs and managing phone
//! certificates over the network (such as the rpi4 wifi hotspot).

use crate::log::{self, Entry};
use crate::tls::{Credentials, EntryInfo};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PAGE: &str = include_str!("web.html");
const LOGO: &str = include_str!("../../../docs/media/icon.svg");
const MAX_CONNECTIONS: usize = 64;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const SSE_HEARTBEAT: Duration = Duration::from_secs(15);

/// live session status displayed in the web ui header
#[derive(Clone, Default)]
pub struct Status {
    pub transport: &'static str,
    pub connected: bool,
    pub authenticated: bool,
    pub video_mode: Option<String>,
}

pub type SharedStatus = Arc<Mutex<Status>>;
pub type SharedCredentials = Arc<Mutex<Credentials>>;

struct Request {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    last_event_id: Option<u64>,
    body: Vec<u8>,
}

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// start the web interface on `address` in a background thread
pub fn listen(address: &str, credentials: SharedCredentials, status: SharedStatus) -> Result<(), String> {
    let listener = TcpListener::bind(address).map_err(|e| format!("web: listen {address}: {e}"))?;
    let bound = listener.local_addr().map_err(|e| format!("web: {e}"))?;
    log::info(format!("web: serving on {bound}"));
    let active = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if active.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
                active.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let guard = ActiveGuard(active.clone());
            let (credentials, status) = (credentials.clone(), status.clone());
            std::thread::spawn(move || {
                let _guard = guard;
                serve_connection(stream, &credentials, &status);
            });
        }
    });
    Ok(())
}

fn serve_connection(mut stream: TcpStream, credentials: &SharedCredentials, status: &SharedStatus) {
    let _ = stream.set_read_timeout(Some(REQUEST_TIMEOUT));
    let _ = stream.set_write_timeout(Some(REQUEST_TIMEOUT));
    let request = match read_request(&mut stream) {
        Ok(req) => req,
        Err((code, message)) => {
            let _ = write_json(&mut stream, code, &json_error(message));
            return;
        }
    };
    dispatch(&mut stream, &request, credentials, status);
}

fn read_request(stream: &mut impl Read) -> Result<Request, (u16, &'static str)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err((431, "headers too large"));
        }
        let n = stream.read(&mut chunk).map_err(|_| (400, "incomplete request"))?;
        if n == 0 {
            return Err((400, "empty request"));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..header_end]).map_err(|_| (400, "invalid utf-8 headers"))?;
    let mut lines = head.split("\r\n");
    let first = lines.next().ok_or((400, "missing request line"))?;
    let mut parts = first.split_whitespace();
    let method = parts.next().ok_or((400, "missing method"))?.to_string();
    let target = parts.next().ok_or((400, "missing path"))?;
    let (raw_path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let (content_length, last_event_id) = parse_headers(lines)?;
    if content_length > MAX_BODY_BYTES {
        return Err((413, "request body too large"));
    }
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_length {
        let want = (content_length - body.len()).min(chunk.len());
        let n = stream.read(&mut chunk[..want]).map_err(|_| (400, "truncated body"))?;
        if n == 0 {
            return Err((400, "truncated body"));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);
    Ok(Request { method, path: percent_decode(raw_path, false), query: parse_query(raw_query), last_event_id, body })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn parse_headers<'a>(lines: impl Iterator<Item = &'a str>) -> Result<(usize, Option<u64>), (u16, &'static str)> {
    let (mut content_length, mut last_event_id) = (0, None);
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().map_err(|_| (400, "invalid content-length"))?;
            } else if name.eq_ignore_ascii_case("last-event-id") {
                last_event_id = value.trim().parse().ok();
            }
        }
    }
    Ok((content_length, last_event_id))
}

fn parse_query(raw: &str) -> BTreeMap<String, String> {
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(k, true), percent_decode(v, true))
        })
        .collect()
}

fn percent_decode(input: &str, plus_as_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            if let Ok(hex) = u8::from_str_radix(&input[i + 1..i + 3], 16) {
                out.push(hex);
                i += 3;
                continue;
            }
        }
        out.push(if plus_as_space && bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn dispatch(stream: &mut TcpStream, req: &Request, credentials: &SharedCredentials, status: &SharedStatus) {
    let include_events = req.query.get("events").is_some_and(|v| v == "1" || v == "true");
    let _ = match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => write_response(stream, 200, "text/html; charset=utf-8", PAGE.as_bytes()),
        ("GET", "/logo.svg" | "/favicon.svg") => write_response(stream, 200, "image/svg+xml", LOGO.as_bytes()),
        ("GET", "/api/status") => {
            let s = status.lock().unwrap().clone();
            let writable = credentials.lock().unwrap().writable_dir().map(|p| p.display().to_string());
            write_json(stream, 200, &json_status(&s, writable.as_deref()))
        }
        ("GET", "/api/logs") => write_json(stream, 200, &json_entries(&log::snapshot(include_events))),
        ("GET", "/api/logs/stream") => {
            let requested = req.query.get("since").and_then(|v| v.parse().ok()).or(req.last_event_id).unwrap_or(0);
            // clamp a stale Last-Event-ID from before a server restart
            let since = if requested > log::latest_id() { 0 } else { requested };
            stream_logs(stream, since, include_events)
        }
        ("POST", "/api/logs/clear") => {
            log::clear();
            write_json(stream, 200, r#"{"ok":true}"#)
        }
        ("GET", "/api/keys") => {
            let guard = credentials.lock().unwrap();
            let writable = guard.writable_dir().map(|p| p.display().to_string());
            write_json(stream, 200, &json_keys(&guard.list(), writable.as_deref()))
        }
        ("POST", "/api/keys") => handle_install_key(stream, &req.body, credentials),
        ("POST", path) if path.starts_with("/api/keys/") && path.ends_with("/select") => {
            handle_select_key(stream, path, credentials)
        }
        ("DELETE", path) if path.starts_with("/api/keys/") => handle_delete_key(stream, path, credentials),
        _ => write_json(stream, 404, &json_error("not found")),
    };
}

fn handle_install_key(stream: &mut TcpStream, body: &[u8], credentials: &SharedCredentials) -> std::io::Result<()> {
    let text = match std::str::from_utf8(body) {
        Ok(text) => text,
        Err(_) => return write_json(stream, 400, &json_error("request body must be utf-8 json")),
    };
    let fields = match parse_json_strings(text) {
        Ok(fields) => fields,
        Err(err) => return write_json(stream, 400, &json_error(&err)),
    };
    let (Some(name), Some(cert), Some(key)) = (fields.get("name"), fields.get("cert"), fields.get("key")) else {
        return write_json(stream, 400, &json_error("json object must include name, cert and key"));
    };
    match credentials.lock().unwrap().install(name.trim(), cert.as_bytes(), key.as_bytes()) {
        Ok(info) => write_json(stream, 201, &json_key(&info)),
        Err(err) => write_json(stream, 400, &json_error(&err)),
    }
}

fn handle_select_key(stream: &mut TcpStream, path: &str, credentials: &SharedCredentials) -> std::io::Result<()> {
    let raw = path.trim_start_matches("/api/keys/").trim_end_matches("/select");
    let Ok(index) = raw.parse::<usize>() else {
        return write_json(stream, 400, &json_error("invalid certificate index"));
    };
    match credentials.lock().unwrap().select(index) {
        Ok(info) => write_json(stream, 200, &json_key(&info)),
        Err(err) => write_json(stream, 404, &json_error(&err)),
    }
}

fn handle_delete_key(stream: &mut TcpStream, path: &str, credentials: &SharedCredentials) -> std::io::Result<()> {
    let name = path.trim_start_matches("/api/keys/");
    match credentials.lock().unwrap().remove(name) {
        Ok(()) => write_json(stream, 200, r#"{"ok":true}"#),
        Err(err) => write_json(stream, 400, &json_error(&err)),
    }
}

fn stream_logs(stream: &mut TcpStream, mut last_id: u64, include_events: bool) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(None);
    let header =
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    stream.write_all(header.as_bytes())?;
    stream.flush()?;
    loop {
        let batch = log::wait_since(last_id, include_events, SSE_HEARTBEAT);
        if batch.is_empty() {
            stream.write_all(b": ping\n\n")?;
        } else {
            for entry in batch {
                last_id = entry.id;
                write!(stream, "id: {}\ndata: {}\n\n", entry.id, json_entry(&entry))?;
            }
        }
        stream.flush()?;
    }
}

fn reason_phrase(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        404 => "Not Found",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    }
}

fn write_response(stream: &mut impl Write, code: u16, content_type: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {code} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        reason_phrase(code),
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}

fn write_json(stream: &mut impl Write, code: u16, body: &str) -> std::io::Result<()> {
    write_response(stream, code, "application/json", body.as_bytes())
}

fn json_str(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_opt_str(value: Option<&str>) -> String {
    value.map_or_else(|| "null".into(), json_str)
}

fn json_error(message: &str) -> String {
    format!("{{\"error\":{}}}", json_str(message))
}

fn json_status(status: &Status, writable_dir: Option<&str>) -> String {
    format!(
        "{{\"transport\":{},\"connected\":{},\"authenticated\":{},\"video_mode\":{},\"writable_cert_dir\":{}}}",
        json_str(status.transport),
        status.connected,
        status.authenticated,
        json_opt_str(status.video_mode.as_deref()),
        json_opt_str(writable_dir),
    )
}

fn json_entry(entry: &Entry) -> String {
    format!(
        "{{\"id\":{},\"time\":{},\"kind\":{},\"text\":{}}}",
        entry.id,
        json_str(&entry.time),
        json_str(entry.kind),
        json_str(&entry.text),
    )
}

fn json_entries(entries: &[Entry]) -> String {
    let items: Vec<String> = entries.iter().map(json_entry).collect();
    format!("[{}]", items.join(","))
}

fn json_key(key: &EntryInfo) -> String {
    format!(
        "{{\"index\":{},\"name\":{},\"path\":{},\"subject\":{},\"issuer\":{},\"valid_from\":{},\"valid_until\":{},\"expired\":{},\"active\":{},\"removable\":{}}}",
        key.index,
        json_str(&key.name),
        json_str(&key.path),
        json_str(&key.subject),
        json_str(&key.issuer),
        json_str(&key.valid_from),
        json_str(&key.valid_until),
        key.expired,
        key.active,
        key.removable,
    )
}

fn json_keys(keys: &[EntryInfo], writable_dir: Option<&str>) -> String {
    let items: Vec<String> = keys.iter().map(json_key).collect();
    format!("{{\"writable_dir\":{},\"keys\":[{}]}}", json_opt_str(writable_dir), items.join(","))
}

/// minimal parser for a flat JSON object of string values (`{"a":"b",...}`)
fn parse_json_strings(input: &str) -> Result<BTreeMap<String, String>, String> {
    let mut chars = input.chars().peekable();
    let skip_ws = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
        while it.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            it.next();
        }
    };
    skip_ws(&mut chars);
    if chars.next() != Some('{') {
        return Err("expected json object".into());
    }
    let mut map = BTreeMap::new();
    skip_ws(&mut chars);
    if chars.peek() == Some(&'}') {
        chars.next();
        skip_ws(&mut chars);
        return if chars.next().is_none() { Ok(map) } else { Err("unexpected trailing data in json".into()) };
    }
    loop {
        skip_ws(&mut chars);
        let key = parse_json_string(&mut chars)?;
        skip_ws(&mut chars);
        if chars.next() != Some(':') {
            return Err("expected ':' in json object".into());
        }
        skip_ws(&mut chars);
        let value = parse_json_string(&mut chars)?;
        map.insert(key, value);
        skip_ws(&mut chars);
        match chars.next() {
            Some(',') => continue,
            Some('}') => {
                skip_ws(&mut chars);
                return if chars.next().is_none() { Ok(map) } else { Err("unexpected trailing data in json".into()) };
            }
            _ => return Err("expected ',' or '}' in json object".into()),
        }
    }
}

fn parse_json_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<String, String> {
    if chars.next() != Some('"') {
        return Err("expected json string".into());
    }
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Ok(out),
            '\\' => match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('/') => out.push('/'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('u') => {
                    let hex: String = (0..4).filter_map(|_| chars.next()).collect();
                    if hex.len() != 4 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err("invalid \\u escape".into());
                    }
                    let code = u32::from_str_radix(&hex, 16).map_err(|_| "invalid \\u escape")?;
                    let decoded = char::from_u32(code).ok_or("invalid unicode escape")?;
                    out.push(decoded);
                }
                _ => return Err("invalid json escape".into()),
            },
            c => out.push(c),
        }
    }
    Err("unterminated json string".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flat_json_strings_with_pem_escapes() {
        let body = r#"{"name":"10-google","cert":"-----BEGIN-----\nABC\r\n-----END-----\n","key":"k\"1\\2"}"#;
        let parsed = parse_json_strings(body).unwrap();
        assert_eq!(parsed.get("name").map(String::as_str), Some("10-google"));
        assert_eq!(parsed.get("cert").map(String::as_str), Some("-----BEGIN-----\nABC\r\n-----END-----\n"));
        assert_eq!(parsed.get("key").map(String::as_str), Some("k\"1\\2"));
        assert!(parse_json_strings("not json").is_err());
        assert!(parse_json_strings(r#"{"a":"\u12"}"#).is_err());
        assert!(parse_json_strings(r#"{"a":"b"} extra"#).is_err());
    }

    #[test]
    fn decodes_query_strings_and_percent_escapes() {
        let q = parse_query("events=1&since=42&name=hello%20world+ok");
        assert_eq!(q.get("events").map(String::as_str), Some("1"));
        assert_eq!(q.get("since").map(String::as_str), Some("42"));
        assert_eq!(q.get("name").map(String::as_str), Some("hello world ok"));
        // non-ascii after % must not panic
        assert_eq!(percent_decode("/%a\u{00e9}", false), "/%a\u{00e9}");
    }

    #[test]
    fn preserves_plus_in_request_path() {
        let raw = b"GET /api/keys/a+b HTTP/1.1\r\nHost: localhost\r\n\r\n";
        let req = read_request(&mut &raw[..]).unwrap();
        assert_eq!(req.path, "/api/keys/a+b");
    }
}
