//! Machine metrics, read straight from `/proc`.
//!
//! No monitoring dependency: the dashboard needs four numbers, and they are all plain text
//! files that have been stable for twenty years.

use std::path::Path;

use crate::error::{Error, Result};

/// Ticks per second on Linux, always 100 in practice.
const CLOCK_TICKS: f64 = 100.0;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostMetrics {
    pub load1: f32,
    pub load5: f32,
    pub load15: f32,
    pub mem_total_mib: u64,
    pub mem_available_mib: u64,
    pub disk_free_gib: u64,
    pub disk_total_gib: u64,
    pub game_pid: Option<u32>,
    pub game_rss_mib: Option<u64>,
    pub game_cpu_percent: Option<f32>,
}

/// `MemTotal` and `MemAvailable` in MiB. `MemAvailable` is the one that matters — free memory
/// is almost always small because Linux uses spare RAM for cache.
pub fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let mut total = None;
    let mut available = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(key), Some(value)) = (parts.next(), parts.next()) else {
            continue;
        };
        let kb: u64 = value.parse().ok()?;
        match key {
            "MemTotal:" => total = Some(kb),
            "MemAvailable:" => available = Some(kb),
            _ => {}
        }
    }
    Some((total? / 1024, available? / 1024))
}

pub fn parse_loadavg(text: &str) -> Option<(f32, f32, f32)> {
    let mut parts = text.split_whitespace();
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

/// CPU ticks (utime + stime) from `/proc/<pid>/stat`. The comm field can contain spaces and
/// brackets, so everything is counted from the closing bracket. utime is field 14 of the
/// whole line and stime 15; counting from after `(comm)` that is the 12th and 13th fields,
/// i.e. indices 11 and 12.
pub fn parse_proc_stat_cpu(stat: &str) -> Option<f64> {
    let after_comm = stat.rfind(')')?;
    let fields: Vec<&str> = stat[after_comm + 1..].split_whitespace().collect();
    let utime: f64 = fields.get(11)?.parse().ok()?;
    let stime: f64 = fields.get(12)?.parse().ok()?;
    Some(utime + stime)
}

/// Resident memory in MiB from `/proc/<pid>/status` (`VmRSS:  123456 kB`).
pub fn parse_vm_rss(status: &str) -> Option<u64> {
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: u64 = line
        .split_whitespace()
        .nth(1)?
        .parse()
        .map_err(|_| ())
        .ok()?;
    Some(kb / 1024)
}

/// Percentage of one core used between two samples.
pub fn cpu_percent(prev_ticks: f64, now_ticks: f64, elapsed_secs: f64) -> Option<f32> {
    if elapsed_secs <= 0.0 {
        return None;
    }
    let used = (now_ticks - prev_ticks).max(0.0) / CLOCK_TICKS;
    Some(((used / elapsed_secs) * 100.0) as f32)
}

pub fn read_loadavg() -> Option<(f32, f32, f32)> {
    parse_loadavg(&std::fs::read_to_string("/proc/loadavg").ok()?)
}

pub fn read_meminfo() -> Option<(u64, u64)> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

pub fn read_process_cpu(pid: u32) -> Option<f64> {
    parse_proc_stat_cpu(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

pub fn read_process_rss_mib(pid: u32) -> Option<u64> {
    parse_vm_rss(&std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?)
}

/// Free and total bytes on the filesystem holding `path`.
/// The tickrate a server was launched with, pulled out of a `/proc/<pid>/cmdline` buffer.
///
/// CS:GO has no console command for the tickrate — it is fixed by `-tickrate 128` at launch —
/// so when A2S is silent this is the only honest way to show the number people care about.
pub fn tickrate_from_cmdline(cmdline: &[u8]) -> Option<u32> {
    let args: Vec<&str> = cmdline
        .split(|byte| *byte == 0)
        .filter_map(|arg| std::str::from_utf8(arg).ok())
        .collect();
    args.windows(2).find_map(|pair| {
        let flag = pair[0].trim_start_matches('-');
        (flag == "tickrate")
            .then(|| pair[1].parse::<u32>().ok())
            .flatten()
    })
}

/// Find the tickrate of a running server by looking at the command lines in `/proc`.
pub fn tickrate_of_running_server() -> Option<u32> {
    let entries = std::fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let path = entry.path().join("cmdline");
        let cmdline = std::fs::read(&path).unwrap_or_default();
        if let Some(tickrate) = tickrate_from_cmdline(&cmdline) {
            return Some(tickrate);
        }
    }
    None
}

pub fn disk_usage(path: &Path) -> Result<(u64, u64)> {
    let stat = rustix::fs::statvfs(path)
        .map_err(|e| Error::Io(std::io::Error::new(e.kind(), e.to_string())))?;
    let block = stat.f_frsize as u64;
    Ok((stat.f_bavail as u64 * block, stat.f_blocks as u64 * block))
}

/// Everything the dashboard shows about the machine. `game_pid` is the container's main
/// process, if we know it.
pub fn collect(game_pid: Option<u32>, prev: Option<(f64, std::time::Instant)>) -> HostMetrics {
    let mut m = HostMetrics::default();
    if let Some((l1, l5, l15)) = read_loadavg() {
        m.load1 = l1;
        m.load5 = l5;
        m.load15 = l15;
    }
    if let Some((total, avail)) = read_meminfo() {
        m.mem_total_mib = total;
        m.mem_available_mib = avail;
    }
    const GIB: u64 = 1024 * 1024 * 1024;
    if let Ok((free, total)) = disk_usage(Path::new("/")) {
        m.disk_free_gib = free / GIB;
        m.disk_total_gib = total / GIB;
    }
    if let Some(pid) = game_pid {
        m.game_pid = Some(pid);
        m.game_rss_mib = read_process_rss_mib(pid);
        if let (Some(now_ticks), Some((prev_ticks, since))) = (read_process_cpu(pid), prev) {
            m.game_cpu_percent = cpu_percent(prev_ticks, now_ticks, since.elapsed().as_secs_f64());
        }
    }
    m
}
