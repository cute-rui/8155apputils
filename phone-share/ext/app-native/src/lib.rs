//! Files staged on this phone, and the LAN server that serves them.
//!
//! `Shelf` is the only owner. TSX and the tests see the line protocol from
//! [`Shelf::summary`], nothing else.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use nsh_core::prelude::*;

/// What the nshm exports to TSX, imported from `app-native`.
#[native_module("app-native")]
fn native(registry: &mut Registry) {
    registry.class::<Shelf>();
}

const HEAD_CAP: usize = 64 * 1024;

struct Offer {
    id: u64,
    name: String,
    bytes: u64,
    path: PathBuf,
}

enum Listen {
    Idle,
    Up { port: u16, urls: Vec<String> },
    Down { reason: String },
}

struct ShelfInner {
    offers: Vec<Offer>,
    next_id: u64,
    dir: PathBuf,
    listen: Listen,
    stop: bool,
    error: Option<String>,
}

/// Files staged on this phone and the listener that serves them.
#[class]
pub struct Shelf {
    inner: Arc<Mutex<ShelfInner>>,
    worker: Option<JoinHandle<()>>,
}

#[class]
impl Shelf {
    /// A shelf loaded from the files already stored for this app.
    pub fn new() -> Self {
        Self::open_at(offers_dir())
    }

    /// Writes `bytes` under `name` and returns the shelf summary.
    pub fn stage(&mut self, name: String, bytes: Vec<u8>) -> String {
        let name = protocol_name(&name);
        let dir = lock(&self.inner).dir.clone();
        let _ = fs::create_dir_all(&dir);
        let safe = safe_name(&name);
        let (id, path) = {
            let mut g = lock(&self.inner);
            let id = g.next_id;
            g.next_id = g.next_id.saturating_add(1);
            let path = allocate_path(&g.dir, id, &safe);
            (id, path)
        };
        let len = bytes.len() as u64;
        if let Err(err) = write_file(&path, &bytes) {
            lock(&self.inner).error = Some(one_line(&err.to_string()));
            return self.summary();
        }
        let mut g = lock(&self.inner);
        g.error = None;
        g.offers.push(Offer { id, name, bytes: len, path });
        g.offers.sort_by_key(|o| o.id);
        summary_of(&g)
    }

    /// Deletes offer `id` and returns the shelf summary. An unknown id changes nothing.
    pub fn remove(&mut self, id: u64) -> String {
        let path = {
            let mut g = lock(&self.inner);
            let Some(pos) = g.offers.iter().position(|o| o.id == id) else {
                return summary_of(&g);
            };
            let offer = g.offers.remove(pos);
            Some(offer.path)
        };
        if let Some(path) = path {
            let _ = fs::remove_file(path);
        }
        self.summary()
    }

    /// Listens on `0.0.0.0:8080`. A second call while up returns the same summary.
    pub fn start(&mut self) -> String {
        self.bind_at(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8080))
    }

    /// Stops listening. Staged files stay. Doing it again changes nothing.
    pub fn stop(&mut self) -> String {
        let port = {
            let mut g = lock(&self.inner);
            match g.listen {
                Listen::Up { port, .. } => {
                    g.stop = true;
                    Some(port)
                }
                _ => None,
            }
        };
        if let Some(port) = port {
            // The accept thread is blocked in accept. A local connect wakes it
            // after `stop` is set, so it leaves without handling this socket.
            let _ = TcpStream::connect_timeout(
                &SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
                Duration::from_secs(2),
            );
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
            let mut g = lock(&self.inner);
            g.stop = false;
            g.listen = Listen::Idle;
        }
        self.summary()
    }

    /// `state`, `reason`, `port`, `url` and `file` lines. No trailing blank line.
    pub fn summary(&self) -> String {
        summary_of(&lock(&self.inner))
    }
}

impl Drop for Shelf {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shelf {
    fn open_at(dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&dir);
        let (offers, next_id) = load_offers(&dir);
        Self {
            inner: Arc::new(Mutex::new(ShelfInner {
                offers,
                next_id,
                dir,
                listen: Listen::Idle,
                stop: false,
                error: None,
            })),
            worker: None,
        }
    }

    fn bind_at(&mut self, addr: SocketAddr) -> String {
        if matches!(lock(&self.inner).listen, Listen::Up { .. }) {
            return self.summary();
        }
        let listener = match TcpListener::bind(addr) {
            Ok(listener) => listener,
            Err(err) => {
                lock(&self.inner).listen = Listen::Down { reason: one_line(&err.to_string()) };
                return self.summary();
            }
        };
        let port = match listener.local_addr() {
            Ok(bound) => bound.port(),
            Err(err) => {
                lock(&self.inner).listen = Listen::Down { reason: one_line(&err.to_string()) };
                return self.summary();
            }
        };
        let urls = lan_urls(port);
        {
            let mut g = lock(&self.inner);
            g.stop = false;
            g.listen = Listen::Up { port, urls };
        }
        let inner = Arc::clone(&self.inner);
        match thread::Builder::new().name("phoneshare".into()).spawn(move || accept_loop(listener, inner)) {
            Ok(handle) => self.worker = Some(handle),
            Err(err) => {
                lock(&self.inner).listen = Listen::Down { reason: one_line(&err.to_string()) };
            }
        }
        self.summary()
    }

    #[cfg(test)]
    fn serve_local(&mut self) -> String {
        self.bind_at(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
    }
}

fn lock(inner: &Mutex<ShelfInner>) -> MutexGuard<'_, ShelfInner> {
    inner.lock().unwrap_or_else(|err| err.into_inner())
}

fn offers_dir() -> PathBuf {
    // `prelude::data_dir` panics until a component runs. `new Shelf()` runs
    // at module scope, before that. The crate-root function reads the
    // directory the engine published for that earlier call, or returns None.
    match nsh_core::data_dir() {
        Some(dir) => dir.join("offers"),
        None => std::env::temp_dir().join("phoneshare-offers"),
    }
}

fn summary_of(inner: &ShelfInner) -> String {
    let mut lines = match &inner.listen {
        Listen::Idle => vec!["state=idle".to_owned()],
        Listen::Down { reason } => vec!["state=down".to_owned(), format!("reason={reason}")],
        Listen::Up { port, urls } => {
            let mut lines = vec!["state=up".to_owned(), format!("port={port}")];
            if urls.is_empty() {
                lines.push("url=none".to_owned());
            } else {
                for url in urls {
                    lines.push(format!("url={url}"));
                }
            }
            lines
        }
    };
    for offer in &inner.offers {
        lines.push(format!("file={}\t{}\t{}", offer.id, offer.name, offer.bytes));
    }
    if let Some(error) = &inner.error {
        lines.push(format!("error={error}"));
    }
    lines.join("\n")
}

fn one_line(text: &str) -> String {
    let flat: String = text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
    let flat = flat.trim();
    if flat.is_empty() { "error".to_owned() } else { flat.to_owned() }
}

fn protocol_name(name: &str) -> String {
    name.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { '_' } else { c }).collect()
}

fn safe_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_alphabetic() || c.is_ascii_digit() || c == '.' || c == '-' || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    while out.contains("..") {
        out = out.replace("..", "_");
    }
    if out.is_empty() || out == "." || out == ".." { "file".to_owned() } else { out }
}

fn allocate_path(dir: &Path, id: u64, safe: &str) -> PathBuf {
    let mut n = 1u32;
    loop {
        let file_name = if n == 1 { format!("{id}-{safe}") } else { format!("{id}-{safe}-{n}") };
        let path = dir.join(&file_name);
        if !path.exists() {
            return path;
        }
        n = n.saturating_add(1);
        if n == 0 {
            return dir.join(format!("{id}-{safe}-{}", std::process::id()));
        }
    }
}

fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp_name = format!(".part-{}", path.file_name().and_then(|s| s.to_str()).unwrap_or("file"));
    let tmp = path.with_file_name(tmp_name);
    let created = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        Ok(())
    })();
    if let Err(err) = created {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn load_offers(dir: &Path) -> (Vec<Offer>, u64) {
    let mut offers = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return (offers, 1);
    };
    let mut max_id = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Some(file_name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        let Some((id, name)) = parse_stored(&file_name) else { continue };
        if offers.iter().any(|offer| offer.id == id) {
            continue;
        }
        max_id = max_id.max(id);
        offers.push(Offer { id, name, bytes: meta.len(), path: entry.path() });
    }
    offers.sort_by_key(|offer| offer.id);
    (offers, max_id.saturating_add(1).max(1))
}

fn parse_stored(file_name: &str) -> Option<(u64, String)> {
    let (id_text, name) = file_name.split_once('-')?;
    if id_text.is_empty() || !id_text.bytes().all(|b| b.is_ascii_digit()) || name.is_empty() {
        return None;
    }
    let id: u64 = id_text.parse().ok()?;
    Some((id, name.to_owned()))
}

fn lan_urls(port: u16) -> Vec<String> {
    match lan_ipv4() {
        Some(ip) => vec![format!("http://{ip}:{port}")],
        None => Vec::new(),
    }
}

fn lan_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

fn accept_loop(listener: TcpListener, inner: Arc<Mutex<ShelfInner>>) {
    loop {
        if lock(&inner).stop {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if lock(&inner).stop {
                    break;
                }
                handle(stream, &inner);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                if !lock(&inner).stop {
                    lock(&inner).listen = Listen::Down { reason: one_line(&err.to_string()) };
                }
                break;
            }
        }
    }
}

enum Action {
    Index,
    File { id: u64, name: String },
    Missing,
}

fn handle(mut stream: TcpStream, inner: &Mutex<ShelfInner>) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(8)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(120)));
    let Ok(head) = read_head(&mut stream) else {
        let _ = write_status(&mut stream, 404, "text/plain; charset=utf-8", None, b"not found");
        return;
    };
    let Some(target) = request_target(&head) else {
        let _ = write_status(&mut stream, 404, "text/plain; charset=utf-8", None, b"not found");
        return;
    };
    match classify(&target) {
        Action::Index => {
            let body = index_html(inner);
            let _ = write_status(&mut stream, 200, "text/html; charset=utf-8", None, &body);
        }
        Action::File { id, name } => match lookup(inner, id, &name).and_then(|path| open_offer(&path).ok()) {
            Some((mut file, len)) => {
                if write_file_headers(&mut stream, len).is_ok() {
                    let _ = io::copy(&mut file, &mut stream);
                }
            }
            None => {
                let _ = write_status(&mut stream, 404, "text/plain; charset=utf-8", None, b"not found");
            }
        },
        Action::Missing => {
            let _ = write_status(&mut stream, 404, "text/plain; charset=utf-8", None, b"not found");
        }
    }
}

fn read_head(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    loop {
        if header_end(&buf).is_some_and(|end| end <= HEAD_CAP) {
            return Ok(buf);
        }
        if buf.len() > HEAD_CAP {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "head too large"));
        }
        match stream.read(&mut tmp) {
            Ok(0) => {
                return if header_end(&buf).is_some_and(|end| end <= HEAD_CAP) {
                    Ok(buf)
                } else {
                    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short head"))
                };
            }
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

fn header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn request_target(head: &[u8]) -> Option<String> {
    let line_end = head.windows(2).position(|w| w == b"\r\n")?;
    let line = std::str::from_utf8(&head[..line_end]).ok()?;
    let mut parts = line.split(' ');
    let method = parts.next()?;
    let target = parts.next()?;
    let version = parts.next()?;
    if method != "GET" || !version.starts_with("HTTP/") || target.contains('\0') {
        return None;
    }
    Some(target.to_owned())
}

fn classify(target: &str) -> Action {
    let path = target.split('?').next().unwrap_or(target);
    if path.chars().any(|c| c == '\\' || c == '\0') {
        return Action::Missing;
    }
    let raw: Vec<&str> = path.split('/').collect();
    if raw.iter().any(|seg| *seg == "." || *seg == "..") {
        return Action::Missing;
    }
    let decoded: Option<Vec<String>> = raw.iter().copied().map(percent_decode).collect();
    let Some(decoded) = decoded else { return Action::Missing };
    if decoded.iter().any(|seg| seg == "." || seg == ".." || seg.contains('\\') || seg.contains('\0')) {
        return Action::Missing;
    }
    let segs: Vec<&str> = decoded.iter().map(String::as_str).collect();
    match segs.as_slice() {
        ["", ""] | ["", "index.html"] => Action::Index,
        ["", "f", id, name] => match id.parse::<u64>() {
            Ok(id) => Action::File { id, name: (*name).to_owned() },
            Err(_) => Action::Missing,
        },
        _ => Action::Missing,
    }
}

fn percent_decode(seg: &str) -> Option<String> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    if out.contains(&0) {
        return None;
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn lookup(inner: &Mutex<ShelfInner>, id: u64, name: &str) -> Option<PathBuf> {
    lock(inner).offers.iter().find(|o| o.id == id && o.name == name).map(|o| o.path.clone())
}

fn index_html(inner: &Mutex<ShelfInner>) -> Vec<u8> {
    let rows: Vec<(u64, String, u64)> = {
        let g = lock(inner);
        g.offers.iter().map(|o| (o.id, o.name.clone(), o.bytes)).collect()
    };
    let mut body = String::from(
        "<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>传文件</title></head><body><h1>可下载的文件</h1><ul>",
    );
    for (id, name, bytes) in rows {
        body.push_str("<li><a href=\"/f/");
        body.push_str(&id.to_string());
        body.push('/');
        body.push_str(&encode_segment(&name));
        body.push_str("\">");
        body.push_str(&html_escape(&name));
        body.push_str("</a> ");
        body.push_str(&bytes.to_string());
        body.push_str(" 字节</li>");
    }
    body.push_str("</ul></body></html>");
    body.into_bytes()
}

fn html_escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn encode_segment(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn open_offer(path: &Path) -> io::Result<(File, u64)> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    Ok((file, len))
}

fn write_file_headers(stream: &mut TcpStream, len: u64) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    )
}

fn write_status(stream: &mut TcpStream, status: u16, content_type: &str, disposition: Option<&str>, body: &[u8]) -> io::Result<()> {
    let reason = if status == 200 { "OK" } else { "Not Found" };
    write!(stream, "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n", body.len())?;
    if let Some(disposition) = disposition {
        write!(stream, "Content-Disposition: {disposition}\r\n")?;
    }
    write!(stream, "Connection: close\r\n\r\n")?;
    stream.write_all(body)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use super::*;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scratch() -> (Scratch, Shelf) {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("phoneshare-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let shelf = Shelf::open_at(dir.clone());
        (Scratch(dir), shelf)
    }

    fn http(port: u16, path: &str) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            match stream.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == io::ErrorKind::TimedOut || err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) => panic!("{err}"),
            }
        }
        let sep = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or_else(|| panic!("no head in {buf:?}"));
        let head = std::str::from_utf8(&buf[..sep]).unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, buf[sep + 4..].to_vec())
    }

    fn file_rows(summary: &str) -> Vec<(u64, String, u64)> {
        summary
            .lines()
            .filter_map(|line| {
                let rest = line.strip_prefix("file=")?;
                let (id, rest) = rest.split_once('\t')?;
                let (name, bytes) = rest.rsplit_once('\t')?;
                Some((id.parse().ok()?, name.to_owned(), bytes.parse().ok()?))
            })
            .collect()
    }

    fn hrefs(html: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = html;
        while let Some(i) = rest.find("href=\"") {
            rest = &rest[i + 6..];
            let Some(j) = rest.find('"') else { break };
            out.push(rest[..j].to_owned());
            rest = &rest[j + 1..];
        }
        out
    }

    #[test]
    fn http_serves_staged_files_and_rejects_bad_paths() {
        let (scratch, mut shelf) = scratch();
        let first = shelf.stage("note.txt".into(), b"hello".to_vec());
        let second = shelf.stage("照片.png".into(), b"png-bytes".to_vec());
        assert!(first.contains("note.txt"));
        assert!(second.contains("note.txt") && second.contains("照片.png"));
        let again = shelf.stage("note.txt".into(), b"hello!".to_vec());
        let note_lines: Vec<_> = again.lines().filter(|line| line.starts_with("file=") && line.contains("note.txt")).collect();
        assert_eq!(note_lines.len(), 2);
        assert_ne!(note_lines[0], note_lines[1]);

        shelf.stage("../outside.txt".into(), b"x".to_vec());
        for entry in fs::read_dir(&scratch.0).unwrap() {
            let path = entry.unwrap().path();
            assert!(path.starts_with(&scratch.0), "{}", path.display());
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(!name.contains(".."), "{name}");
            assert!(!name.contains('\\') && !name.contains('/'), "{name}");
        }

        let listening = shelf.serve_local();
        assert_eq!(shelf.serve_local(), listening, "a second listen while up returns the same summary");
        assert!(listening.starts_with("state=up\n"));
        assert!(!listening.ends_with('\n'));
        assert!(!listening.contains("\n\n"));
        let port = listening.lines().find_map(|line| line.strip_prefix("port=")?.parse::<u16>().ok()).unwrap();
        println!("SUMMARY_EXAMPLE_START\n{listening}\nSUMMARY_EXAMPLE_END");

        let (status, index) = http(port, "/");
        assert_eq!(status, 200);
        let index = String::from_utf8(index).unwrap();
        assert!(index.contains("note.txt"), "{index}");
        assert!(index.contains("照片.png"), "{index}");
        let (status, index_html) = http(port, "/index.html");
        assert_eq!(status, 200);
        let index_html = String::from_utf8(index_html).unwrap();
        assert!(index_html.contains("note.txt") && index_html.contains("照片.png"));

        let mut bodies = Vec::new();
        for href in hrefs(&index) {
            let (status, body) = http(port, &href);
            assert_eq!(status, 200, "{href}");
            bodies.push(body);
        }
        bodies.sort();
        let mut expect = vec![b"hello".to_vec(), b"hello!".to_vec(), b"png-bytes".to_vec(), b"x".to_vec()];
        expect.sort();
        assert_eq!(bodies, expect);

        let notes = file_rows(&listening);
        let first_note = notes.iter().find(|row| row.1 == "note.txt" && row.2 == 5).unwrap();
        let (status, _) = http(port, &format!("/f/{}/nope.txt", first_note.0));
        assert_eq!(status, 404);
        let (status, _) = http(port, &format!("/f/{}/../note.txt", first_note.0));
        assert_eq!(status, 404);
        let (status, _) = http(port, &format!("/f/{}/..\\note.txt", first_note.0));
        assert_eq!(status, 404);
        let (status, _) = http(port, &format!("/f/{id}/%2E%2E/note.txt", id = first_note.0));
        assert_eq!(status, 404);

        let removed = shelf.remove(first_note.0);
        assert!(!file_rows(&removed).iter().any(|row| row.0 == first_note.0));
        let (status, _) = http(port, &format!("/f/{}/note.txt", first_note.0));
        assert_eq!(status, 404);
        let unchanged = shelf.summary();
        assert_eq!(shelf.remove(999_999), unchanged);

        let (status, body) = http(port, &format!("/f/{}/note.txt", notes.iter().find(|row| row.1 == "note.txt" && row.2 == 6).unwrap().0));
        assert_eq!(status, 200);
        assert_eq!(body, b"hello!");
    }

    #[test]
    fn reload_keeps_files_and_stop_keeps_them_too() {
        let (scratch, mut shelf) = scratch();
        shelf.stage("note.txt".into(), b"hello".to_vec());
        let listening = shelf.serve_local();
        assert!(listening.starts_with("state=up\n"));
        let stopped = shelf.stop();
        assert!(stopped.starts_with("state=idle"));
        assert!(stopped.contains("file=1\tnote.txt\t5"));
        assert_eq!(shelf.stop(), stopped);
        drop(shelf);

        let shelf = Shelf::open_at(scratch.0.clone());
        assert_eq!(shelf.summary(), "state=idle\nfile=1\tnote.txt\t5");
    }
}
