//! CPU and thermal-zone lines from a sysfs root. Production passes `/sys`.
//! Tests pass a temp directory. Missing or non-integer files are skipped.

use std::fs;
use std::path::Path;

pub fn cpu_lines(root: &Path) -> Vec<String> {
    let cpu_root = root.join("devices/system/cpu");
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(&cpu_root) else {
        return vec!["cpu=unread".to_owned()];
    };
    for entry in entries.flatten() {
        let Some(index) = cpu_index(&entry.file_name().to_string_lossy()) else {
            continue;
        };
        let freq = entry.path().join("cpufreq");
        let Some(cur) = read_i64(&freq.join("scaling_cur_freq")) else {
            continue;
        };
        let Some(max) = read_i64(&freq.join("cpuinfo_max_freq")) else {
            continue;
        };
        found.push((index, cur, max));
    }
    found.sort_by_key(|(index, _, _)| *index);
    if found.is_empty() {
        vec!["cpu=unread".to_owned()]
    } else {
        found
            .into_iter()
            .map(|(index, cur, max)| format!("cpu={index}:{cur}/{max}"))
            .collect()
    }
}

pub fn zone_lines(root: &Path) -> Vec<String> {
    let zone_root = root.join("class/thermal");
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(&zone_root) else {
        return vec!["zone=unread".to_owned()];
    };
    for entry in entries.flatten() {
        let Some(index) = zone_index(&entry.file_name().to_string_lossy()) else {
            continue;
        };
        let Some(temp) = read_i64(&entry.path().join("temp")) else {
            continue;
        };
        let Some(kind) = read_zone_type(&entry.path().join("type")) else {
            continue;
        };
        found.push((index, kind, temp));
    }
    found.sort_by_key(|(index, _, _)| *index);
    if found.is_empty() {
        vec!["zone=unread".to_owned()]
    } else {
        found
            .into_iter()
            .map(|(_, kind, temp)| format!("zone={kind}:{temp}"))
            .collect()
    }
}

fn cpu_index(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("cpu")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

fn zone_index(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("thermal_zone")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

fn read_i64(path: &Path) -> Option<i64> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    text.parse().ok()
}

fn read_zone_type(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim();
    if text.is_empty() || text.bytes().any(|b| b == b'\n' || b == b'\r' || b == 0) {
        return None;
    }
    Some(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch() -> std::path::PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let tick = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("headunit-sys-{tick}-{n}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, text).unwrap();
    }

    #[test]
    fn cpu_lines_skip_junk_and_sort_by_index() {
        let root = scratch();
        let cpu = root.join("devices/system/cpu");
        write(&cpu.join("cpu1/cpufreq/scaling_cur_freq"), "1200000\n");
        write(&cpu.join("cpu1/cpufreq/cpuinfo_max_freq"), "1800000\n");
        write(&cpu.join("cpu0/cpufreq/scaling_cur_freq"), "800000\n");
        write(&cpu.join("cpu0/cpufreq/cpuinfo_max_freq"), "1800000\n");
        write(&cpu.join("cpu10/cpufreq/scaling_cur_freq"), "400000\n");
        write(&cpu.join("cpu10/cpufreq/cpuinfo_max_freq"), "900000\n");
        write(&cpu.join("cpu2/cpufreq/scaling_cur_freq"), "nope\n");
        write(&cpu.join("cpu2/cpufreq/cpuinfo_max_freq"), "1800000\n");
        write(&cpu.join("cpu3/cpufreq/scaling_cur_freq"), "1000\n");
        write(&cpu.join("cpufreq/scaling_cur_freq"), "1\n");
        write(&cpu.join("cpufreq/cpuinfo_max_freq"), "1\n");
        assert_eq!(
            cpu_lines(&root),
            vec![
                "cpu=0:800000/1800000".to_owned(),
                "cpu=1:1200000/1800000".to_owned(),
                "cpu=10:400000/900000".to_owned(),
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cpu_unread_when_nothing_parses() {
        let root = scratch();
        assert_eq!(cpu_lines(&root), vec!["cpu=unread".to_owned()]);
        fs::create_dir_all(root.join("devices/system/cpu/cpu0/cpufreq")).unwrap();
        assert_eq!(cpu_lines(&root), vec!["cpu=unread".to_owned()]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn zone_lines_skip_junk_and_keep_negative() {
        let root = scratch();
        let thermal = root.join("class/thermal");
        write(&thermal.join("thermal_zone1/temp"), "45123\n");
        write(&thermal.join("thermal_zone1/type"), "cpu-0\n");
        write(&thermal.join("thermal_zone0/temp"), "-1000\n");
        write(&thermal.join("thermal_zone0/type"), " battery \n");
        write(&thermal.join("thermal_zone2/temp"), "hot\n");
        write(&thermal.join("thermal_zone2/type"), "gpu\n");
        write(&thermal.join("thermal_zone3/temp"), "10\n");
        write(&thermal.join("cooling_device0/temp"), "10\n");
        write(&thermal.join("cooling_device0/type"), "fan\n");
        assert_eq!(
            zone_lines(&root),
            vec![
                "zone=battery:-1000".to_owned(),
                "zone=cpu-0:45123".to_owned(),
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn zone_unread_when_missing() {
        let root = scratch();
        assert_eq!(zone_lines(&root), vec!["zone=unread".to_owned()]);
        let _ = fs::remove_dir_all(&root);
    }
}
