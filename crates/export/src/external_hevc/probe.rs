//! Bounded real-driver probes and platform policy for external HEVC encoders.

use std::fs;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::{Backend, ChildGuard, TempDir, encoder_list, ffmpeg_executable, ffmpeg_process, output_args};
use crate::{BitrateMode, ExportSettings, HevcEncoder};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    backend: Backend,
    depth: u8,
    mode: BitrateMode,
    quality: u32,
}

type ProbeResult = std::result::Result<(), String>;

fn cache() -> &'static Mutex<Vec<(Key, ProbeResult)>> {
    static CACHE: OnceLock<Mutex<Vec<(Key, ProbeResult)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

pub(super) fn listed(codec: &str) -> bool {
    encoder_list().lines().any(|line| line.split_whitespace().nth(1) == Some(codec))
}

/// The kernel render nodes, Intel first on hybrid Intel/NVIDIA machines. References are kept
/// stable for the process so a selected VAAPI backend carries its exact tested device.
fn vaapi_devices() -> &'static [String] {
    static DEVICES: OnceLock<Vec<String>> = OnceLock::new();
    DEVICES.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return Vec::new();
        }
        let mut nodes: Vec<_> = fs::read_dir("/dev/dri")
            .into_iter()
            .flatten()
            .filter_map(std::result::Result::ok)
            .filter(|entry| {
                entry.file_name().to_str().is_some_and(|s| s.strip_prefix("renderD").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
            })
            .map(|entry| entry.path().to_string_lossy().into_owned())
            .take(32)
            .collect();
        nodes.sort_by_key(|path| {
            let name = std::path::Path::new(path).file_name().unwrap_or_default().to_string_lossy();
            let vendor = fs::read_to_string(format!("/sys/class/drm/{name}/device/vendor")).unwrap_or_default();
            (vendor.trim() != "0x8086", vendor.trim() == "0x10de", path.clone())
        });
        nodes
    })
}

pub(super) fn candidates(choice: HevcEncoder, linux: bool, devices: &'static [String]) -> Vec<Backend> {
    match choice {
        HevcEncoder::Platform => Vec::new(),
        HevcEncoder::IntelQsv => vec![Backend::IntelQsv],
        HevcEncoder::NvidiaNvenc => vec![Backend::NvidiaNvenc],
        HevcEncoder::Vaapi => devices.iter().map(|p| Backend::Vaapi(p.as_str())).collect(),
        HevcEncoder::Libx265 => vec![Backend::Libx265],
        HevcEncoder::Auto if linux => std::iter::once(Backend::NvidiaNvenc)
            .chain(devices.iter().map(|p| Backend::Vaapi(p.as_str())))
            .chain([Backend::IntelQsv, Backend::Libx265])
            .collect(),
        HevcEncoder::Auto => vec![Backend::IntelQsv, Backend::NvidiaNvenc, Backend::Libx265],
    }
}

pub(super) fn choices(settings: &ExportSettings) -> Vec<Backend> {
    candidates(settings.hevc_encoder, cfg!(target_os = "linux"), vaapi_devices())
}

/// The same colour conversion, depth, rate control and memory settings as the real export.
/// Each cache entry describes only an encoder probe; per-movie failures are not stored here.
pub(super) fn check(settings: &ExportSettings, backend: Backend) -> ProbeResult {
    if !listed(backend.codec()) {
        return Err(format!("the selected FFmpeg does not list {}", backend.codec()));
    }
    if backend == Backend::Libx265 {
        return Ok(());
    }
    let key = Key { backend, depth: settings.hevc_bit_depth, mode: settings.bitrate_mode, quality: settings.crf.to_bits() };
    let mut entries = cache().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, result)) = entries.iter().find(|(k, _)| *k == key) {
        return result.clone();
    }
    let result = run(settings, backend);
    // Bound a long-lived application's quality/depth combinations.
    if entries.len() >= 128 {
        let _ = entries.remove(0);
    }
    entries.push((key, result.clone()));
    result
}

fn run(settings: &ExportSettings, backend: Backend) -> ProbeResult {
    let binary = ffmpeg_executable().ok_or_else(|| "FFmpeg was not found".to_string())?;
    let work = TempDir::new().map_err(|e| e.to_string())?;
    let log = work.path("probe.log");
    let error = fs::File::create(&log).map_err(|e| e.to_string())?;
    let mut command = ffmpeg_process(binary);
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    if let Backend::Vaapi(device) = backend {
        command.args(["-vaapi_device", device]);
    }
    command.args(["-f", "lavfi", "-i", "testsrc2=size=640x360:rate=25", "-frames:v", "3"]);
    command.args(output_args(settings, backend, 4000, 8000));
    command.args(["-f", "null", "-"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(error));
    let mut child = ChildGuard(command.spawn().map_err(|e| e.to_string())?);
    let start = Instant::now();
    loop {
        match child.0.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                let detail = fs::read_to_string(&log).unwrap_or_default().trim().chars().take(1800).collect::<String>();
                return Err(if detail.is_empty() { format!("FFmpeg probe exited with {status}") } else { detail });
            }
            None if start.elapsed() >= Duration::from_secs(15) => return Err("driver probe exceeded 15 seconds".into()),
            None => std::thread::sleep(Duration::from_millis(40)),
        }
    }
}

pub(super) fn failure_summary(settings: &ExportSettings) -> String {
    choices(settings)
        .into_iter()
        .filter(|b| *b != Backend::Libx265)
        .filter_map(|b| check(settings, b).err().map(|reason| format!("{}: {reason}", b.label())))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_prefers_nvidia_then_each_render_node_before_qsv_and_cpu() {
        static NODES: OnceLock<Vec<String>> = OnceLock::new();
        let nodes = NODES.get_or_init(|| vec!["/dev/dri/renderD129".into(), "/dev/dri/renderD130".into()]);
        let choices = candidates(HevcEncoder::Auto, true, nodes);
        assert_eq!(choices[0], Backend::NvidiaNvenc);
        assert!(choices.iter().position(|b| *b == Backend::Vaapi(&nodes[1])).unwrap() < choices.iter().position(|b| *b == Backend::IntelQsv).unwrap());
        assert_eq!(choices.last(), Some(&Backend::Libx265));
    }

    #[test]
    fn windows_keeps_qsv_first_and_never_uses_vaapi() {
        let choices = candidates(HevcEncoder::Auto, false, &[]);
        assert_eq!(choices[0], Backend::IntelQsv);
        assert!(choices.contains(&Backend::NvidiaNvenc));
        assert!(!choices.iter().any(|b| matches!(b, Backend::Vaapi(_))));
    }

    #[test]
    fn manual_backend_never_changes_to_cpu() {
        assert_eq!(candidates(HevcEncoder::NvidiaNvenc, true, &[]), vec![Backend::NvidiaNvenc]);
        assert_eq!(candidates(HevcEncoder::IntelQsv, true, &[]), vec![Backend::IntelQsv]);
        assert!(candidates(HevcEncoder::Vaapi, false, &[]).is_empty());
    }
}
