//! Head-unit assistant. One [`Assistant`] owns the sample, the inbox, and
//! the favorites. Sysfs parsers and the HTTP server stay pure of the UI.

mod inbox;
mod sysfs;

#[cfg(target_os = "android")]
mod android;

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};

use inbox::Running;

const INBOX_PORT: u16 = 8721;

#[derive(Clone, Copy)]
struct Sample {
    at_ms: u64,
    rx: u64,
    tx: u64,
}

struct Apk {
    name: String,
    bytes: u64,
    path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Favorite {
    package: String,
    class_name: String,
    label: String,
}

enum Phase {
    Idle,
    Up { port: u16, ip: Option<String> },
    Down { reason: String },
}

/// Resource snapshot, LAN package inbox, and settings shortcuts.
///
/// Each method returns lines separated by `\n` with no trailing blank line.
/// `refresh` is memory, storage, net, ip, thermal, then cpu and zone lines.
#[class]
pub struct Assistant {
    sample: Option<Sample>,
    phase: Phase,
    dir: PathBuf,
    running: Option<Running>,
    favorites: Vec<Favorite>,
    labels: Vec<Favorite>,
}

#[class]
impl Assistant {
    /// Empty inbox and no sample yet.
    pub fn new() -> Self {
        Assistant::create(inbox_dir())
    }

    /// One snapshot. The first network sample in this process is `net=0/0`.
    pub fn refresh(&mut self) -> String {
        self.refresh_at(Path::new("/sys"))
    }

    /// Bind `0.0.0.0:8721`. A second call while up returns the same lines.
    pub fn start_inbox(&mut self) -> String {
        self.start_on(SocketAddr::from((Ipv4Addr::UNSPECIFIED, INBOX_PORT)))
    }

    /// Stop accept. Files stay. A second call returns the same idle lines.
    pub fn stop_inbox(&mut self) -> String {
        self.running.take();
        if !matches!(&self.phase, Phase::Idle) {
            self.phase = Phase::Idle;
        }
        self.status_lines()
    }

    /// Inbox lines for the current phase and the apk files on disk.
    pub fn inbox(&self) -> String {
        self.status_lines()
    }

    /// Open `http://127.0.0.1:8721/apk/<name>` in a viewer. `name` must be a stored apk.
    pub fn open_in_browser(&mut self, name: String) -> String {
        if !self.known_apk(&name) {
            return "error: unknown apk".into();
        }
        let url = format!("http://127.0.0.1:{INBOX_PORT}/apk/{}", encode_seg(&name));
        match open_view(&url) {
            Ok(()) => "ok".into(),
            Err(err) => format!("error: {}", one_line(&err)),
        }
    }

    /// Open one settings screen. Anything else does not start an intent.
    pub fn open_setting(&mut self, which: String) -> String {
        match which.as_str() {
            "overlay" | "accessibility" | "developer" | "apps" => match open_setting_screen(&which) {
                Ok(()) => "ok".into(),
                Err(err) => format!("error: {}", one_line(&err)),
            },
            _ => "error: unknown setting".into(),
        }
    }

    /// Empty keyword returns only favorites. Otherwise up to 80 activity hits.
    pub fn search(&mut self, keyword: String) -> String {
        if keyword.is_empty() {
            return match self.current_favorites() {
                Ok(items) => {
                    self.labels.clone_from(&items);
                    fav_lines(&items)
                }
                Err(err) => format!("error: {}", one_line(&err)),
            };
        }
        match query_activities(&keyword) {
            Ok(items) => {
                self.labels.clone_from(&items);
                hit_lines(&items)
            }
            Err(err) => format!("error: {}", one_line(&err)),
        }
    }

    /// Toggle `package/class`. A bad component does not write.
    pub fn favorite(&mut self, component: String) -> String {
        let Some((package, class_name)) = parse_component(&component) else {
            return "error: bad component".into();
        };
        let mut items = match self.current_favorites() {
            Ok(items) => items,
            Err(err) => return format!("error: {}", one_line(&err)),
        };
        if let Some(index) = items
            .iter()
            .position(|item| item.package == package && item.class_name == class_name)
        {
            items.remove(index);
        } else {
            let label = self
                .labels
                .iter()
                .find(|item| item.package == package && item.class_name == class_name)
                .map(|item| item.label.clone())
                .unwrap_or_else(|| class_name.clone());
            items.push(Favorite {
                package,
                class_name,
                label,
            });
        }
        match self.store_favorites(items) {
            Ok(()) => "ok".into(),
            Err(err) => format!("error: {}", one_line(&err)),
        }
    }

    /// `fav=` lines. Empty when nothing is stored.
    pub fn favorites(&self) -> String {
        match self.current_favorites() {
            Ok(items) => fav_lines(&items),
            Err(err) => format!("error: {}", one_line(&err)),
        }
    }

    /// Start `package/class` with `FLAG_ACTIVITY_NEW_TASK`.
    pub fn launch(&mut self, component: String) -> String {
        let Some((package, class_name)) = parse_component(&component) else {
            return "error: bad component".into();
        };
        match launch_component(&package, &class_name) {
            Ok(()) => "ok".into(),
            Err(err) => format!("error: {}", one_line(&err)),
        }
    }
}

impl Assistant {
    fn create(dir: PathBuf) -> Self {
        Assistant {
            sample: None,
            phase: Phase::Idle,
            dir,
            running: None,
            favorites: Vec::new(),
            labels: Vec::new(),
        }
    }

    fn refresh_at(&mut self, root: &Path) -> String {
        let mut lines = vec![
            metric("memory", read_memory()),
            metric("storage", read_storage()),
            self.net_metric(),
            ip_line(),
            metric("thermal", read_thermal()),
        ];
        lines.extend(sysfs::cpu_lines(root));
        lines.extend(sysfs::zone_lines(root));
        join(lines)
    }

    fn start_on(&mut self, addr: SocketAddr) -> String {
        if matches!(&self.phase, Phase::Up { .. }) {
            return self.status_lines();
        }
        match inbox::spawn(&self.dir, addr) {
            Ok(running) => {
                let port = running.addr.port();
                self.running = Some(running);
                self.phase = Phase::Up {
                    port,
                    ip: lan_ipv4(),
                };
            }
            Err(err) => {
                self.running = None;
                self.phase = Phase::Down {
                    reason: one_line(&err),
                };
            }
        }
        self.status_lines()
    }

    fn net_metric(&mut self) -> String {
        let now = match now_ms() {
            Ok(now) => now,
            Err(err) => return format!("net=error: {}", one_line(&err)),
        };
        let reading = read_traffic();
        net_from(&mut self.sample, now, reading)
    }

    fn status_lines(&self) -> String {
        let mut lines = Vec::new();
        match &self.phase {
            Phase::Idle => lines.push("state=idle".to_owned()),
            Phase::Up { port, ip } => {
                lines.push("state=up".to_owned());
                lines.push(format!("port={port}"));
                match ip {
                    Some(ip) => lines.push(format!("url=http://{ip}:{port}")),
                    None => lines.push("url=none".to_owned()),
                }
            }
            Phase::Down { reason } => {
                lines.push("state=down".to_owned());
                lines.push(format!("reason={reason}"));
            }
        }
        for apk in apks(&self.dir) {
            lines.push(format!("apk={}\t{}", apk.name, apk.bytes));
        }
        join(lines)
    }

    fn known_apk(&self, name: &str) -> bool {
        apks(&self.dir)
            .iter()
            .any(|apk| apk.name == name && apk.path.is_file())
    }

    fn current_favorites(&self) -> Result<Vec<Favorite>, String> {
        match nsh_core::data_dir() {
            Some(dir) => load_favorites(&dir.join("favorites.json")),
            None => Ok(self.favorites.clone()),
        }
    }

    fn store_favorites(&mut self, items: Vec<Favorite>) -> Result<(), String> {
        if let Some(dir) = nsh_core::data_dir() {
            fs::create_dir_all(&dir).map_err(|err| one_line(&err.to_string()))?;
            save_favorites(&dir.join("favorites.json"), &items)?;
        }
        self.favorites = items;
        Ok(())
    }
}

impl Drop for Assistant {
    fn drop(&mut self) {
        self.running.take();
    }
}

fn inbox_dir() -> PathBuf {
    nsh_core::data_dir()
        .map(|dir| dir.join("inbox"))
        .unwrap_or_else(|| std::env::temp_dir().join("headunit-inbox"))
}

fn apks(dir: &Path) -> Vec<Apk> {
    inbox::scan(dir)
        .into_iter()
        .map(|(name, bytes)| {
            let path = dir.join(&name);
            Apk { name, bytes, path }
        })
        .collect()
}

fn metric(key: &str, value: Result<String, String>) -> String {
    match value {
        Ok(value) => format!("{key}={value}"),
        Err(err) => format!("{key}=error: {}", one_line(&err)),
    }
}

fn ip_line() -> String {
    match lan_ipv4() {
        Some(ip) => format!("ip={ip}"),
        None => "ip=none".to_owned(),
    }
}

fn lan_ipv4() -> Option<String> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() => Some(ip.to_string()),
        _ => None,
    }
}

fn now_ms() -> Result<u64, String> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?;
    u64::try_from(elapsed.as_millis()).map_err(|_| "clock".to_owned())
}

fn net_from(sample: &mut Option<Sample>, now: u64, reading: Result<(u64, u64), String>) -> String {
    let (rx, tx) = match reading {
        Ok(totals) => totals,
        Err(err) => return format!("net=error: {}", one_line(&err)),
    };
    let line = if let Some(prev) = *sample {
        match rates(prev, now, rx, tx) {
            Ok((rx_bps, tx_bps)) => format!("net={rx_bps}/{tx_bps}"),
            Err(err) => format!("net=error: {}", one_line(&err)),
        }
    } else {
        "net=0/0".to_owned()
    };
    *sample = Some(Sample {
        at_ms: now,
        rx,
        tx,
    });
    line
}

fn rates(prev: Sample, now: u64, rx: u64, tx: u64) -> Result<(u64, u64), String> {
    if now < prev.at_ms {
        return Err("clock went backwards".into());
    }
    if rx < prev.rx || tx < prev.tx {
        return Err("counter went backwards".into());
    }
    let elapsed = now - prev.at_ms;
    if elapsed == 0 {
        return Ok((0, 0));
    }
    Ok((
        (rx - prev.rx).saturating_mul(1000) / elapsed,
        (tx - prev.tx).saturating_mul(1000) / elapsed,
    ))
}

fn join(lines: Vec<String>) -> String {
    lines
        .into_iter()
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn one_line(msg: &str) -> String {
    let mut out = String::new();
    for ch in msg.chars() {
        if ch == '\n' || ch == '\r' || ch == '\0' {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    let out = out.trim();
    if out.chars().count() > 400 {
        out.chars().take(400).collect()
    } else {
        out.to_owned()
    }
}

fn parse_component(text: &str) -> Option<(String, String)> {
    if text.contains('\0') || text.contains("..") || text.matches('/').count() != 1 {
        return None;
    }
    let (package, class_name) = text.split_once('/')?;
    if package.is_empty() || class_name.is_empty() {
        return None;
    }
    Some((package.to_owned(), class_name.to_owned()))
}

fn field(text: &str) -> String {
    text.replace(['\t', '\n', '\r', '\0'], " ")
}

fn fav_lines(items: &[Favorite]) -> String {
    join(
        items
            .iter()
            .map(|item| {
                format!(
                    "fav={}\t{}\t{}",
                    field(&item.package),
                    field(&item.class_name),
                    field(&item.label)
                )
            })
            .collect(),
    )
}

fn hit_lines(items: &[Favorite]) -> String {
    join(
        items
            .iter()
            .map(|item| {
                format!(
                    "hit={}\t{}\t{}",
                    field(&item.package),
                    field(&item.class_name),
                    field(&item.label)
                )
            })
            .collect(),
    )
}

fn load_favorites(path: &Path) -> Result<Vec<Favorite>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path).map_err(|err| one_line(&err.to_string()))?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&text).map_err(|err| one_line(&err.to_string()))
}

fn save_favorites(path: &Path, items: &[Favorite]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| one_line(&err.to_string()))?;
    }
    let text = serde_json::to_string(items).map_err(|err| one_line(&err.to_string()))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|err| one_line(&err.to_string()))?;
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(path);
        fs::rename(&tmp, path).map_err(|err| one_line(&err.to_string()))?;
    }
    Ok(())
}

fn encode_seg(name: &str) -> String {
    let mut out = String::new();
    for byte in name.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(not(target_os = "android"))]
fn read_memory() -> Result<String, String> {
    Err("jni unavailable".into())
}

#[cfg(target_os = "android")]
fn read_memory() -> Result<String, String> {
    android::memory_value()
}

#[cfg(not(target_os = "android"))]
fn read_storage() -> Result<String, String> {
    Err("jni unavailable".into())
}

#[cfg(target_os = "android")]
fn read_storage() -> Result<String, String> {
    android::storage_value()
}

#[cfg(not(target_os = "android"))]
fn read_traffic() -> Result<(u64, u64), String> {
    Err("jni unavailable".into())
}

#[cfg(target_os = "android")]
fn read_traffic() -> Result<(u64, u64), String> {
    android::traffic_totals()
}

#[cfg(not(target_os = "android"))]
fn read_thermal() -> Result<String, String> {
    Ok("unavailable".into())
}

#[cfg(target_os = "android")]
fn read_thermal() -> Result<String, String> {
    android::thermal_value()
}

#[cfg(not(target_os = "android"))]
fn open_view(_url: &str) -> Result<(), String> {
    Err("jni unavailable".into())
}

#[cfg(target_os = "android")]
fn open_view(url: &str) -> Result<(), String> {
    android::open_view(url)
}

#[cfg(not(target_os = "android"))]
fn open_setting_screen(_which: &str) -> Result<(), String> {
    Err("jni unavailable".into())
}

#[cfg(target_os = "android")]
fn open_setting_screen(which: &str) -> Result<(), String> {
    android::open_setting(which)
}

#[cfg(not(target_os = "android"))]
fn launch_component(_package: &str, _class_name: &str) -> Result<(), String> {
    Err("jni unavailable".into())
}

#[cfg(target_os = "android")]
fn launch_component(package: &str, class_name: &str) -> Result<(), String> {
    android::launch(package, class_name)
}

#[cfg(not(target_os = "android"))]
fn query_activities(_keyword: &str) -> Result<Vec<Favorite>, String> {
    Err("jni unavailable".into())
}

#[cfg(target_os = "android")]
fn query_activities(keyword: &str) -> Result<Vec<Favorite>, String> {
    android::query(keyword).map(|items| {
        items
            .into_iter()
            .map(|(package, class_name, label)| Favorite {
                package,
                class_name,
                label,
            })
            .collect()
    })
}

#[native_module("app-native")]
fn native(registry: &mut Registry) {
    registry.class::<Assistant>();
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::{AppDirs, EngineContext};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn scratch(label: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("headunit-{label}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rates_follow_the_elapsed_sample() {
        let mut sample = None;
        assert_eq!(net_from(&mut sample, 1_000, Ok((10, 20))), "net=0/0");
        assert_eq!(sample.as_ref().unwrap().rx, 10);
        assert_eq!(net_from(&mut sample, 2_000, Ok((1_010, 20))), "net=1000/0");
        let err = net_from(&mut sample, 3_000, Err("jni unavailable".into()));
        assert_eq!(err, "net=error: jni unavailable");
        assert_eq!(sample.as_ref().unwrap().at_ms, 2_000);
        assert_eq!(
            rates(
                Sample {
                    at_ms: 5,
                    rx: 1,
                    tx: 1
                },
                4,
                2,
                2
            )
            .unwrap_err(),
            "clock went backwards"
        );
    }

    #[test]
    fn refresh_lines_stay_legal() {
        let root = scratch("sys");
        let mut assistant = Assistant::create(scratch("box"));
        let text = assistant.refresh_at(&root);
        assert!(!text.ends_with('\n'));
        assert!(!text.contains("\n\n"));
        for line in text.lines() {
            assert!(
                line.starts_with("memory=")
                    || line.starts_with("storage=")
                    || line.starts_with("net=")
                    || line.starts_with("ip=")
                    || line.starts_with("thermal=")
                    || line.starts_with("cpu=")
                    || line.starts_with("zone="),
                "{line}"
            );
        }
        assert!(text.contains("cpu=unread"));
        assert!(text.contains("zone=unread"));
        assert!(text.contains("memory=error: jni unavailable"));
        assert!(text.contains("thermal=unavailable"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn favorite_toggles_and_rejects_a_bad_component() {
        let mut assistant = Assistant::create(scratch("mem"));
        assert_eq!(assistant.favorite("nope".into()), "error: bad component");
        assert_eq!(assistant.favorite("a/../b".into()), "error: bad component");
        assert_eq!(assistant.favorite("a/b/c".into()), "error: bad component");
        assert_eq!(assistant.favorite("/b".into()), "error: bad component");
        assert_eq!(assistant.favorite("a/".into()), "error: bad component");
        assert_eq!(assistant.favorites(), "");
        assert_eq!(assistant.favorite("com.app/com.app.Main".into()), "ok");
        assert_eq!(
            assistant.favorites(),
            "fav=com.app\tcom.app.Main\tcom.app.Main"
        );
        assert_eq!(
            assistant.search(String::new()),
            "fav=com.app\tcom.app.Main\tcom.app.Main"
        );
        assert_eq!(assistant.favorite("com.app/com.app.Main".into()), "ok");
        assert_eq!(assistant.favorites(), "");
        assert_eq!(
            assistant.search("setting".into()),
            "error: jni unavailable"
        );
        assert_eq!(assistant.open_setting("nope".into()), "error: unknown setting");
        assert_eq!(assistant.launch("a/b/c".into()), "error: bad component");
        assert_eq!(
            assistant.open_in_browser("missing.apk".into()),
            "error: unknown apk"
        );
    }

    #[test]
    fn favorites_round_trip_the_data_dir_file() {
        let dir = scratch("fav");
        let mut dirs = AppDirs::default();
        dirs.data_dir = Some(dir.clone());
        let ctx = EngineContext::default().with(dirs);
        let _guard = ctx.enter();
        let mut assistant = Assistant::create(dir.join("inbox"));
        assert_eq!(assistant.favorite("pkg/Cls".into()), "ok");
        let path = dir.join("favorites.json");
        let items: Vec<Favorite> = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(items[0].package, "pkg");
        assert_eq!(items[0].class_name, "Cls");
        assert_eq!(items[0].label, "Cls");
        let before = fs::read_to_string(&path).unwrap();
        assert_eq!(assistant.favorite("bad".into()), "error: bad component");
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        assert_eq!(assistant.favorite("pkg/Cls".into()), "ok");
        assert_eq!(assistant.favorites(), "");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inbox_start_is_idempotent_and_does_not_bind_8721() {
        let dir = scratch("in");
        let mut assistant = Assistant::create(dir.clone());
        assert_eq!(assistant.inbox(), "state=idle");
        let hold = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let down = assistant.start_on(hold.local_addr().unwrap());
        assert!(down.starts_with("state=down\nreason="), "{down}");
        assert!(!down.ends_with('\n'));
        let reason = down.lines().nth(1).unwrap();
        assert!(reason.len() > "reason=".len());
        assert_eq!(assistant.stop_inbox(), "state=idle");
        assert_eq!(assistant.stop_inbox(), "state=idle");
        drop(hold);

        let up = assistant.start_on("127.0.0.1:0".parse().unwrap());
        let port = assistant.running.as_ref().unwrap().addr.port();
        assert_ne!(port, INBOX_PORT);
        assert!(up.contains(&format!("port={port}")), "{up}");
        assert!(up.starts_with("state=up\n"));
        let again = assistant.start_on("127.0.0.1:9".parse().unwrap());
        assert_eq!(again, up);
        assert_eq!(assistant.running.as_ref().unwrap().addr.port(), port);

        fs::write(dir.join("b.apk"), b"bb").unwrap();
        fs::write(dir.join("a.apk"), b"a").unwrap();
        let listed = assistant.inbox();
        assert!(listed.contains("apk=a.apk\t1\napk=b.apk\t2"), "{listed}");
        assert_eq!(assistant.stop_inbox().lines().next(), Some("state=idle"));
        assert!(dir.join("a.apk").is_file());
        let _ = fs::remove_dir_all(&dir);
    }
}
