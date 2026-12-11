//! LAN inbox on a std TCP listener. `start_inbox` binds `0.0.0.0:8721`.
//! Tests call [`spawn`] with `127.0.0.1:0` and never bind 8721.
//!
//! The accept thread and the class share the inbox directory only. A part
//! file is renamed into place, so a scan never publishes a half write.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const HEAD_CAP: usize = 64 * 1024;
pub(crate) const BODY_CAP: u64 = 512 * 1024 * 1024;

const PAGE: &str = "<!DOCTYPE html>\n\
<html lang=\"zh-CN\">\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>传包</title>\n\
</head>\n\
<body>\n\
<h1>把安装包传到车机</h1>\n\
<form action=\"/upload\" method=\"post\" enctype=\"multipart/form-data\">\n\
<input type=\"file\" name=\"apk\" accept=\".apk\">\n\
<button type=\"submit\">上传</button>\n\
</form>\n\
</body>\n\
</html>\n";

pub(crate) struct Running {
    tx: Sender<()>,
    thread: Option<JoinHandle<()>>,
    pub addr: SocketAddr,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.tx.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) fn spawn(dir: &Path, addr: SocketAddr) -> Result<Running, String> {
    fs::create_dir_all(dir).map_err(|err| one_io(&err))?;
    let listener = TcpListener::bind(addr).map_err(|err| one_io(&err))?;
    listener.set_nonblocking(true).map_err(|err| one_io(&err))?;
    let bound = listener.local_addr().map_err(|err| one_io(&err))?;
    let (tx, rx) = mpsc::channel();
    let dir = dir.to_path_buf();
    let thread = thread::spawn(move || accept_loop(listener, rx, dir));
    Ok(Running {
        tx,
        thread: Some(thread),
        addr: bound,
    })
}

pub(crate) fn scan(dir: &Path) -> Vec<(String, u64)> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !apk_name_ok(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        found.push((name, meta.len()));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

pub(crate) fn apk_name_ok(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('\0')
        && !name.contains('\\')
        && !name.contains('/')
        && !name.contains("..")
        && name.to_ascii_lowercase().ends_with(".apk")
}

fn accept_loop(listener: TcpListener, rx: Receiver<()>, dir: PathBuf) {
    loop {
        if rx.try_recv().is_ok() {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(120)));
                let dir = dir.clone();
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = handle(stream, &dir);
                }));
            }
            Err(err)
                if err.kind() == io::ErrorKind::WouldBlock
                    || err.kind() == io::ErrorKind::Interrupted
                    || err.kind() == io::ErrorKind::TimedOut =>
            {
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
}

fn handle(mut stream: TcpStream, dir: &Path) -> io::Result<()> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    let head_end = loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(end) = find_sub(&buf, b"\r\n\r\n") {
            if end > HEAD_CAP {
                return write_status(&mut stream, 400, "Bad Request", "headers too large");
            }
            break end;
        }
        if buf.len() > HEAD_CAP {
            return write_status(&mut stream, 400, "Bad Request", "headers too large");
        }
    };
    let head = match std::str::from_utf8(&buf[..head_end]) {
        Ok(text) => text.to_owned(),
        Err(_) => return write_status(&mut stream, 400, "Bad Request", "headers are not utf-8"),
    };
    let rest = buf[head_end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let Some(request) = lines.next() else {
        return write_status(&mut stream, 400, "Bad Request", "no request line");
    };
    let mut parts = request.split(' ');
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let path = target.split('?').next().unwrap_or("");
    let mut content_type = String::new();
    let mut content_length = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-type") {
            content_type = value.trim().to_owned();
        } else if name.eq_ignore_ascii_case("content-length") {
            content_length = value.trim().parse::<u64>().ok();
        }
    }
    if method.eq_ignore_ascii_case("GET") && path == "/" {
        return write_bytes(
            &mut stream,
            200,
            "OK",
            "text/html; charset=utf-8",
            PAGE.as_bytes(),
        );
    }
    if method.eq_ignore_ascii_case("GET") && let Some(name) = apk_target(path) {
        return send_apk(&mut stream, dir, &name);
    }
    if method.eq_ignore_ascii_case("POST") && path == "/upload" {
        if content_length.is_some_and(|n| n > BODY_CAP) {
            return write_status(&mut stream, 413, "Payload Too Large", "body cap is 512 MiB");
        }
        let max = content_length.unwrap_or(BODY_CAP);
        if (rest.len() as u64) > max {
            return write_status(&mut stream, 413, "Payload Too Large", "body cap is 512 MiB");
        }
        let mode = if content_length.is_some() {
            LimitMode::Length
        } else {
            LimitMode::Cap
        };
        let reader = Limited {
            inner: Prefix {
                prefix: rest,
                pos: 0,
                rest: &mut stream,
            },
            read: 0,
            max,
            mode,
        };
        return match save_apk(reader, &content_type, dir) {
            Ok(name) => write_status(&mut stream, 200, "OK", &format!("saved {name}")),
            Err(SaveError::Bad(msg)) => write_status(&mut stream, 400, "Bad Request", &msg),
            Err(SaveError::TooBig) => {
                write_status(&mut stream, 413, "Payload Too Large", "body cap is 512 MiB")
            }
            Err(SaveError::Io(msg)) => write_status(&mut stream, 500, "Internal Server Error", &msg),
        };
    }
    write_status(&mut stream, 404, "Not Found", "not found")
}

fn send_apk(stream: &mut TcpStream, dir: &Path, name: &str) -> io::Result<()> {
    if !apk_name_ok(name) {
        return write_status(stream, 404, "Not Found", "not found");
    }
    let path = dir.join(name);
    if path.file_name().and_then(|s| s.to_str()) != Some(name) || !path.is_file() {
        return write_status(stream, 404, "Not Found", "not found");
    }
    let mut file = File::open(&path)?;
    let len = file.metadata()?.len();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.android.package-archive\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;
    io::copy(&mut file, stream)?;
    stream.flush()
}

fn apk_target(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/apk/")?;
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    decode_seg(rest)
}

fn decode_seg(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return None;
                }
                let hi = hex(bytes[i + 1])?;
                let lo = hex(bytes[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

enum SaveError {
    Bad(String),
    TooBig,
    Io(String),
}

enum LimitMode {
    Length,
    Cap,
}

struct Prefix<R> {
    prefix: Vec<u8>,
    pos: usize,
    rest: R,
}

impl<R: Read> Read for Prefix<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.prefix.len() {
            let n = (self.prefix.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.prefix[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        self.rest.read(buf)
    }
}

struct Limited<R> {
    inner: R,
    read: u64,
    max: u64,
    mode: LimitMode,
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.read >= self.max {
            return match self.mode {
                LimitMode::Length => Ok(0),
                LimitMode::Cap => Err(io::Error::new(io::ErrorKind::InvalidData, "body cap")),
            };
        }
        let allow = ((self.max - self.read) as usize).min(buf.len());
        let n = self.inner.read(&mut buf[..allow])?;
        self.read += n as u64;
        Ok(n)
    }
}

fn save_apk<R: Read>(mut reader: R, content_type: &str, dir: &Path) -> Result<String, SaveError> {
    let boundary = boundary(content_type).ok_or_else(|| SaveError::Bad("need multipart/form-data".into()))?;
    let marker = format!("--{boundary}");
    let (_, mut pending) = take_until(&mut reader, marker.as_bytes(), HEAD_CAP)?;
    if pending.starts_with(b"--") {
        return Err(SaveError::Bad("need an apk".into()));
    }
    if pending.starts_with(b"\r\n") {
        pending.drain(..2);
    }
    let mut saved = None;
    loop {
        let (header, rest) = take_until_from(pending, &mut reader, b"\r\n\r\n", HEAD_CAP)?;
        let header = String::from_utf8(header).map_err(|_| SaveError::Bad("part headers are not utf-8".into()))?;
        let file = part_file(&header);
        let delim = format!("\r\n--{boundary}");
        match file {
            PartFile::Apk(name) => {
                let partial = dir.join(format!(".{name}.partial"));
                let _cleanup = RemoveOnDrop(partial.clone());
                let mut out = File::create(&partial).map_err(|err| SaveError::Io(one_io(&err)))?;
                let after = stream_until(rest, &mut reader, delim.as_bytes(), &mut out)?;
                out.flush().map_err(|err| SaveError::Io(one_io(&err)))?;
                drop(out);
                let dest = dir.join(&name);
                rename_over(&partial, &dest)?;
                saved = Some(name);
                if after.starts_with(b"--") {
                    break;
                }
                pending = after;
            }
            PartFile::Skip => {
                let mut sink = io::sink();
                let after = stream_until(rest, &mut reader, delim.as_bytes(), &mut sink)?;
                if after.starts_with(b"--") {
                    break;
                }
                pending = after;
            }
            PartFile::Reject(msg) => {
                let _ = stream_until(rest, &mut reader, delim.as_bytes(), &mut io::sink());
                return Err(SaveError::Bad(msg));
            }
        }
        if pending.starts_with(b"\r\n") {
            pending.drain(..2);
        }
    }
    saved.ok_or_else(|| SaveError::Bad("need an apk".into()))
}

enum PartFile {
    Apk(String),
    Skip,
    Reject(String),
}

fn part_file(headers: &str) -> PartFile {
    let mut disposition = "";
    for line in headers.split("\r\n") {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-disposition") {
            disposition = value.trim();
        }
    }
    if disposition.is_empty() {
        return PartFile::Skip;
    }
    let field = param(disposition, "name");
    let filename = param(disposition, "filename");
    let Some(filename) = filename else {
        return if field.as_deref() == Some("apk") {
            PartFile::Reject("need an apk filename".into())
        } else {
            PartFile::Skip
        };
    };
    if field.as_deref() != Some("apk") {
        return PartFile::Reject("field name must be apk".into());
    }
    if !apk_name_ok(&filename) {
        return PartFile::Reject("need an .apk filename".into());
    }
    PartFile::Apk(filename)
}

fn param(header: &str, key: &str) -> Option<String> {
    for piece in header.split(';').skip(1) {
        let piece = piece.trim();
        let (name, value) = piece.split_once('=')?;
        if !name.trim().eq_ignore_ascii_case(key) {
            continue;
        }
        let value = value.trim();
        if let Some(quoted) = value.strip_prefix('"') {
            let end = quoted.find('"')?;
            return Some(quoted[..end].to_owned());
        }
        return Some(value.to_owned());
    }
    None
}

fn boundary(content_type: &str) -> Option<String> {
    if !content_type.to_ascii_lowercase().contains("multipart/form-data") {
        return None;
    }
    for piece in content_type.split(';').skip(1) {
        let piece = piece.trim();
        let (name, value) = piece.split_once('=')?;
        if name.trim().eq_ignore_ascii_case("boundary") {
            let value = value.trim().trim_matches('"');
            if value.is_empty() || value.len() > 200 {
                return None;
            }
            return Some(value.to_owned());
        }
    }
    None
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn rename_over(partial: &Path, dest: &Path) -> Result<(), SaveError> {
    match fs::rename(partial, dest) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(dest);
            fs::rename(partial, dest).map_err(|err| SaveError::Io(one_io(&err)))
        }
    }
}

fn take_until<R: Read>(reader: &mut R, pat: &[u8], cap: usize) -> Result<(Vec<u8>, Vec<u8>), SaveError> {
    take_until_from(Vec::new(), reader, pat, cap)
}

fn take_until_from<R: Read>(
    pending: Vec<u8>,
    reader: &mut R,
    pat: &[u8],
    cap: usize,
) -> Result<(Vec<u8>, Vec<u8>), SaveError> {
    let mut buf = pending;
    let mut tmp = [0u8; 8192];
    loop {
        if let Some(at) = find_sub(&buf, pat) {
            let after = buf[at + pat.len()..].to_vec();
            buf.truncate(at);
            return Ok((buf, after));
        }
        if buf.len() > cap {
            return Err(SaveError::TooBig);
        }
        let n = reader.read(&mut tmp).map_err(map_read)?;
        if n == 0 {
            return Err(SaveError::Bad("truncated body".into()));
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn stream_until<R: Read, W: Write>(
    pending: Vec<u8>,
    reader: &mut R,
    pat: &[u8],
    out: &mut W,
) -> Result<Vec<u8>, SaveError> {
    let mut hold = pending;
    let mut tmp = [0u8; 8192];
    loop {
        if let Some(at) = find_sub(&hold, pat) {
            out.write_all(&hold[..at]).map_err(|err| SaveError::Io(one_io(&err)))?;
            return Ok(hold[at + pat.len()..].to_vec());
        }
        let keep = pat.len().saturating_sub(1);
        if hold.len() > keep {
            let n = hold.len() - keep;
            out.write_all(&hold[..n]).map_err(|err| SaveError::Io(one_io(&err)))?;
            hold.drain(..n);
        }
        let n = reader.read(&mut tmp).map_err(map_read)?;
        if n == 0 {
            return Err(SaveError::Bad("truncated body".into()));
        }
        hold.extend_from_slice(&tmp[..n]);
    }
}

fn map_read(err: io::Error) -> SaveError {
    if err.kind() == io::ErrorKind::InvalidData {
        SaveError::TooBig
    } else {
        SaveError::Io(one_io(&err))
    }
}

fn find_sub(hay: &[u8], pat: &[u8]) -> Option<usize> {
    if pat.is_empty() || hay.len() < pat.len() {
        return None;
    }
    hay.windows(pat.len()).position(|window| window == pat)
}

fn write_status(stream: &mut TcpStream, status: u16, reason: &str, body: &str) -> io::Result<()> {
    write_bytes(stream, status, reason, "text/plain; charset=utf-8", body.as_bytes())
}

fn write_bytes(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn one_io(err: &io::Error) -> String {
    let mut out = String::new();
    for ch in err.to_string().chars() {
        if ch == '\n' || ch == '\r' || ch == '\0' {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch() -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let tick = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("headunit-http-{tick}-{n}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn exchange(addr: SocketAddr, body: &[u8]) -> Vec<u8> {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.write_all(body).unwrap();
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut out = Vec::new();
        stream.read_to_end(&mut out).unwrap();
        out
    }

    fn status(bytes: &[u8]) -> u16 {
        let text = String::from_utf8_lossy(bytes);
        text.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap()
    }

    fn multipart(name: &str, filename: &str, bytes: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(b"--bound\r\n");
        let head = format!(
            "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        );
        body.extend_from_slice(head.as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n--bound--\r\n");
        let mut req = format!(
            "POST /upload HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: multipart/form-data; boundary=bound\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        req.extend_from_slice(&body);
        req
    }

    #[test]
    fn upload_fetch_reject_and_overwrite() {
        let dir = scratch();
        let running = spawn(&dir, "127.0.0.1:0".parse().unwrap()).unwrap();
        assert_ne!(running.addr.port(), 8721);
        let page = exchange(running.addr, b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        let page = String::from_utf8(page).unwrap();
        assert!(page.starts_with("HTTP/1.1 200"));
        assert!(page.contains("Connection: close"));
        assert!(page.contains("name=\"apk\""));
        assert!(page.contains("action=\"/upload\""));
        assert!(page.contains("上传"));

        let saved = exchange(running.addr, &multipart("apk", "Demo.apk", b"one"));
        assert_eq!(status(&saved), 200);
        assert_eq!(fs::read(dir.join("Demo.apk")).unwrap(), b"one");
        assert_eq!(scan(&dir), vec![("Demo.apk".to_owned(), 3)]);

        let got = exchange(running.addr, b"GET /apk/Demo.apk HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        let mime = b"application/vnd.android.package-archive";
        assert!(got.windows(mime.len()).any(|window| window == mime));
        assert!(got.ends_with(b"one"));

        let replaced = exchange(running.addr, &multipart("apk", "Demo.apk", b"two!"));
        assert_eq!(status(&replaced), 200);
        assert_eq!(fs::read(dir.join("Demo.apk")).unwrap(), b"two!");

        let rejected = exchange(running.addr, &multipart("apk", "notes.txt", b"nope"));
        assert_eq!(status(&rejected), 400);
        assert!(!dir.join("notes.txt").exists());

        let missing = exchange(running.addr, b"GET /apk/missing.apk HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        assert_eq!(status(&missing), 404);
        let dot = exchange(running.addr, b"GET /apk/..%2Fsecret.apk HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        assert_eq!(status(&dot), 404);
        let slash = exchange(running.addr, b"GET /apk/a%5Cb.apk HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        assert_eq!(status(&slash), 404);
        let nul = exchange(running.addr, b"GET /apk/a%00.apk HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        assert_eq!(status(&nul), 404);

        let huge = b"POST /upload HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: multipart/form-data; boundary=bound\r\nContent-Length: 536870913\r\nConnection: close\r\n\r\n";
        let too_big = exchange(running.addr, huge);
        assert_eq!(status(&too_big), 413);

        let mut huge_head = Vec::from(&b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Pad: "[..]);
        huge_head.extend(std::iter::repeat(b'a').take(HEAD_CAP));
        huge_head.extend_from_slice(b"\r\n\r\n");
        let too_head = exchange(running.addr, &huge_head);
        assert_eq!(status(&too_head), 400);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn busy_bind_reports_the_error() {
        let dir = scratch();
        let hold = TcpListener::bind("127.0.0.1:0").unwrap();
        let err = match spawn(&dir, hold.local_addr().unwrap()) {
            Err(err) => err,
            Ok(_) => panic!("bind should fail while the port is held"),
        };
        assert!(!err.is_empty());
        assert!(!err.contains('\n'));
        let _ = fs::remove_dir_all(&dir);
    }
}
