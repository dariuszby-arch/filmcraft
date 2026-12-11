//! Opt-in GPU colour conversion. This remains a RAM/pipe path, not zero-copy.
//! No libplacebo/FFmpeg code is linked or copied: the selected executable is probed.

use std::fs::{self, File};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{Backend, ChildGuard, ColorPath, TempDir, ffmpeg_command, output_args};
use crate::{ExportError, ExportSettings, HevcColorConversion};

const RESERVE_MIB: u64 = 128;
const HOST_RESERVE_KIB: u64 = 1024 * 1024;

pub(super) const FILTER: &str = "setparams=range=full:color_primaries=bt709:color_trc=bt709:colorspace=gbr,libplacebo=format=p010le:colorspace=bt709:range=tv:color_primaries=bt709:color_trc=bt709:peak_detect=0:tonemapping=clip:gamut_mode=clip:deband=0:sigmoid=0:dithering=none:apply_filmgrain=0:apply_dolbyvision=0";

fn text(path: &std::path::Path) -> String {
    let mut out = String::new();
    if let Ok(file) = File::open(path) {
        let _ = file.take(8192).read_to_string(&mut out);
    }
    out
}

/// Commands write to bounded-on-read files, so stderr cannot fill a pipe and deadlock a probe.
fn capture(mut command: Command, timeout: Duration, cancel: Option<&AtomicBool>) -> std::result::Result<String, String> {
    let dir = TempDir::new().map_err(|e| e.to_string())?;
    let out = dir.path("out");
    let err = dir.path("err");
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(File::create(&out).map_err(|e| e.to_string())?))
        .stderr(Stdio::from(File::create(&err).map_err(|e| e.to_string())?));
    let mut child = ChildGuard(command.spawn().map_err(|e| e.to_string())?);
    let start = Instant::now();
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err("conversion probe cancelled".into());
        }
        match child.0.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(text(&out)),
            Some(status) => return Err(format!("process exited with {status}: {}", text(&err).trim())),
            None if start.elapsed() >= timeout => return Err(format!("process exceeded {} seconds", timeout.as_secs())),
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Memory {
    total: u64,
    used: u64,
    free: u64,
}

fn parse_memory(text: &str) -> std::result::Result<Memory, String> {
    let rows: Vec<_> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if rows.len() != 1 {
        return Err("GPU colour conversion currently requires one identifiable NVIDIA card".into());
    }
    let values: Vec<_> = rows[0].split(',').map(str::trim).collect();
    let parse = |i| values.get(i).and_then(|v: &&str| v.parse::<u64>().ok()).ok_or_else(|| "NVIDIA memory telemetry is unavailable".to_string());
    let memory = Memory { total: parse(0)?, used: parse(1)?, free: parse(2)? };
    if values.len() != 3 || memory.total == 0 || memory.used > memory.total || memory.free > memory.total {
        return Err("NVIDIA memory telemetry is invalid".into());
    }
    Ok(memory)
}

fn read_memory() -> std::result::Result<Memory, String> {
    let mut command = Command::new("nvidia-smi");
    command.args(["--query-gpu=memory.total,memory.used,memory.free", "--format=csv,noheader,nounits"]);
    parse_memory(&capture(command, Duration::from_secs(2), None)?)
}

fn check_host_memory() -> std::result::Result<(), String> {
    let info = fs::read_to_string("/proc/meminfo").map_err(|e| format!("host memory telemetry is unavailable: {e}"))?;
    let available = info.lines().find_map(|line| line.strip_prefix("MemAvailable:")?.split_whitespace().next()?.parse::<u64>().ok());
    if available.is_some_and(|kib| kib >= HOST_RESERVE_KIB) { Ok(()) } else { Err("GPU colour conversion needs at least 1 GiB available host RAM".into()) }
}

pub(super) struct MemoryMonitor {
    next: Instant,
    first: bool,
    peak: u64,
    min_free: u64,
    total: u64,
}

impl MemoryMonitor {
    pub(super) fn start() -> std::result::Result<Self, String> {
        check_host_memory()?;
        let m = read_memory()?;
        let mut monitor = Self { next: Instant::now(), first: true, peak: 0, min_free: u64::MAX, total: m.total };
        monitor.observe(m)?;
        Ok(monitor)
    }

    fn observe(&mut self, m: Memory) -> std::result::Result<(), String> {
        self.peak = self.peak.max(m.used);
        self.min_free = self.min_free.min(m.free);
        let reserve = RESERVE_MIB.max(m.total / 16);
        if m.free < reserve {
            return Err(format!(
                "GPU colour conversion memory reserve reached: {} MiB free, {reserve} MiB required ({} / {} MiB used)",
                m.free, m.used, m.total
            ));
        }
        Ok(())
    }

    /// Check just after the first real frame and then once per second; these are sampled peaks.
    pub(super) fn check(&mut self) -> crate::Result<()> {
        if self.first || Instant::now() >= self.next {
            self.first = false;
            check_host_memory()
                .and_then(|()| read_memory())
                .and_then(|m| self.observe(m))
                .map_err(|e| ExportError::Encode(format!("GPU colour conversion: {e}")))?;
            self.next = Instant::now() + Duration::from_secs(1);
        }
        Ok(())
    }

    pub(super) fn log(&self) {
        log::info!(
            "HEVC GPU memory samples: peak_used={} MiB, min_free={} MiB, total={} MiB, reserve={} MiB; samples are not an exact peak measurement",
            self.peak,
            self.min_free,
            self.total,
            RESERVE_MIB.max(self.total / 16)
        );
    }
}

pub(super) fn select(settings: &ExportSettings, backend: Backend, dimensions: (u32, u32), cancel: &AtomicBool) -> std::result::Result<ColorPath, String> {
    if settings.hevc_color_conversion != HevcColorConversion::Vulkan {
        return Ok(ColorPath::Cpu);
    }
    if settings.hevc_bit_depth != 10 || backend != Backend::NvidiaNvenc {
        return Err("experimental GPU colour conversion currently requires external NVIDIA HEVC Main10".into());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("conversion probe cancelled".into());
    }
    let memory = MemoryMonitor::start()?;
    memory.log();
    let path = ColorPath::Vulkan(settings.hevc_vulkan_device.selector());
    let (w, h) = dimensions;
    let mut command = ffmpeg_command().map_err(|e| e.to_string())?;
    command.args(path.device_args());
    command
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=size={w}x{h}:rate=25,format=rgb48le"))
        .args(["-frames:v", "3"]);
    let mut args = output_args(settings, backend, 4000, 8000);
    path.configure_output(&mut args).map_err(|e| e.to_string())?;
    command.args(args).args(["-f", "null", "-"]);
    capture(command, Duration::from_secs(15), Some(cancel))?;
    log::info!("HEVC GPU colour conversion probe passed: device={}, {}x{}, Main10", settings.hevc_vulkan_device.selector(), w, h);
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_guard_rejects_unknown_cards_and_preserves_a_reserve() {
        for invalid in ["", "2048, N/A, 500", "2048, 1500, 548\n4096, 1000, 3096", "0,0,0", "2048,3000,0"] {
            assert!(parse_memory(invalid).is_err());
        }
        let m = parse_memory("2048, 1700, 348\n").unwrap();
        let mut monitor = MemoryMonitor { next: Instant::now(), first: true, peak: 0, min_free: u64::MAX, total: m.total };
        assert!(monitor.observe(m).is_ok());
        assert!(monitor.observe(Memory { total: 2048, used: 1980, free: 68 }).is_err());
        assert!(monitor.peak > m.used);
        assert!(monitor.min_free < m.free);
    }
}
