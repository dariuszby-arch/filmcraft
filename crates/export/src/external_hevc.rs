//! Optional native-desktop HEVC export through an external FFmpeg executable.
//!
//! Unlike an H.264 intermediate/transcode, the rendered frames are streamed
//! directly to FFmpeg (RGBA8 for Main, RGB48 for Main 10). FilmCraft's audio
//! exporter produces a separate m4a that is copied into the final container.
//! No FFmpeg dependency is linked into the Rust binary.

use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use filmcraft_project::{ItemId, Project};
use filmcraft_render::SourceProvider;

use crate::pipeline::Pipeline;
use crate::{Arc, BitrateMode, ExportError, ExportSettings, Format, HevcEncoder, Progress, Report, Result, export_range, frame_span};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Backend {
    IntelQsv,
    NvidiaNvenc,
    Vaapi(&'static str),
    Libx265,
}
impl Backend {
    fn label(self) -> &'static str {
        match self {
            Self::IntelQsv => "Intel Quick Sync (FFmpeg)",
            Self::NvidiaNvenc => "NVIDIA NVENC (FFmpeg)",
            Self::Vaapi(_) => "VAAPI (FFmpeg)",
            Self::Libx265 => "CPU libx265 (FFmpeg)",
        }
    }

    fn codec(self) -> &'static str {
        match self {
            Self::IntelQsv => "hevc_qsv",
            Self::NvidiaNvenc => "hevc_nvenc",
            Self::Vaapi(_) => "hevc_vaapi",
            Self::Libx265 => "libx265",
        }
    }

    fn hardware(self) -> bool {
        self != Self::Libx265
    }
}

#[cfg(target_os = "linux")]
mod feed;
mod probe;
#[cfg(target_os = "linux")]
mod vulkan;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColorPath {
    Cpu,
    #[cfg(target_os = "linux")]
    Vulkan(&'static str),
}

impl ColorPath {
    fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU colour conversion",
            #[cfg(target_os = "linux")]
            Self::Vulkan(_) => "GPU colour conversion (experimental)",
        }
    }

    fn is_gpu(self) -> bool {
        !matches!(self, Self::Cpu)
    }

    #[cfg(target_os = "linux")]
    fn device_args(self) -> Vec<String> {
        match self {
            Self::Cpu => Vec::new(),
            Self::Vulkan(device) => vec!["-init_hw_device".into(), format!("vulkan=fc_vk:{device}"), "-filter_hw_device".into(), "fc_vk".into()],
        }
    }

    #[cfg(target_os = "linux")]
    fn configure_output(self, args: &mut [String]) -> Result<()> {
        if matches!(self, Self::Vulkan(_)) {
            let index = args
                .iter()
                .position(|v| v == "-vf")
                .and_then(|i| i.checked_add(1))
                .ok_or_else(|| ExportError::Unsupported("GPU colour conversion needs a video filter".into()))?;
            let filter = args.get_mut(index).ok_or_else(|| ExportError::Unsupported("Missing colour conversion filter".into()))?;
            *filter = vulkan::FILTER.into();
        }
        Ok(())
    }
}

fn retry_color(color: ColorPath, video_pending: bool, cancelled: bool, error: &ExportError) -> bool {
    color.is_gpu() && video_pending && !cancelled && matches!(error, ExportError::Encode(_))
}

/// Run FFmpeg without a visible console on Windows. FilmCraft is a GUI app;
/// CREATE_NO_WINDOW suppresses the transient and long-lived console windows
/// for version checks, encoder probes, video encoding, and audio/video remuxing.
/// It does not change pipe handling, logs, progress, or cancellation.
fn ffmpeg_process(path: &Path) -> Command {
    let command = Command::new(path);
    #[cfg(windows)]
    let mut command = command;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Resolve FFmpeg once. An explicit override is useful for portable Windows builds;
/// a sibling `ffmpeg.exe` also works when FFmpeg is not on the system PATH.
fn ffmpeg_executable() -> Option<&'static Path> {
    static BINARY: OnceLock<Option<PathBuf>> = OnceLock::new();
    BINARY
        .get_or_init(|| {
            let mut candidates = Vec::new();
            if let Some(explicit) = std::env::var_os("FILMCRAFT_FFMPEG") {
                candidates.push(PathBuf::from(explicit));
            }
            if let Ok(exe) = std::env::current_exe()
                && let Some(folder) = exe.parent()
            {
                candidates.push(folder.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }));
                candidates.push(folder.join(if cfg!(windows) { "ffmpeg/bin/ffmpeg.exe" } else { "ffmpeg/bin/ffmpeg" }));
            }
            candidates.push(PathBuf::from("ffmpeg"));
            candidates.into_iter().find(|path| {
                let Ok(out) = ffmpeg_process(path).arg("-version").output() else { return false };
                if !out.status.success() {
                    return false;
                }
                log::info!(
                    "HEVC FFmpeg selected: {} ({})",
                    path.display(),
                    String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("version not reported")
                );
                true
            })
        })
        .as_deref()
}

fn ffmpeg_command() -> Result<Command> {
    let binary = ffmpeg_executable()
        .ok_or_else(|| ExportError::Unsupported("FFmpeg not found. Install it on PATH, place ffmpeg.exe beside FilmCraft, or set FILMCRAFT_FFMPEG".into()))?;
    Ok(ffmpeg_process(binary))
}

fn encoder_list() -> &'static str {
    static ENCODERS: OnceLock<String> = OnceLock::new();
    ENCODERS.get_or_init(|| {
        ffmpeg_executable()
            .and_then(|bin| ffmpeg_process(bin).args(["-hide_banner", "-encoders"]).output().ok())
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default()
    })
}

pub(crate) fn has_x265() -> bool {
    probe::listed("libx265")
}

pub(crate) fn available() -> bool {
    // The menu reflects FFmpeg support. A real driver probe is run with the selected
    // depth and quality/rate mode when starting an export, not on the GUI thread.
    has_x265() || ["hevc_nvenc", "hevc_vaapi", "hevc_qsv"].iter().any(|name| probe::listed(name))
}

/// `None` keeps the existing native platform encoder. Explicit choices never change backend.
pub(crate) fn select(settings: &ExportSettings) -> Result<Option<Backend>> {
    select_excluding(settings, &[])
}

fn choose_with(
    settings: &ExportSettings,
    candidates: Vec<Backend>,
    excluded: &[Backend],
    mut check: impl FnMut(Backend) -> std::result::Result<(), String>,
) -> Result<Option<Backend>> {
    let mut failures = Vec::new();
    for backend in candidates.into_iter().filter(|b| !excluded.contains(b)) {
        match check(backend) {
            Ok(()) => {
                log::info!("HEVC encoder probe passed: {} ({}-bit)", backend.label(), settings.hevc_bit_depth);
                return Ok(Some(backend));
            }
            Err(reason) => {
                log::info!("HEVC encoder declined: {}: {reason}", backend.label());
                failures.push(format!("{}: {reason}", backend.label()));
            }
        }
    }
    if settings.hevc_encoder == HevcEncoder::Auto {
        Ok(None)
    } else {
        let reason = if failures.is_empty() { "no render device is available for this backend on this system".into() } else { failures.join("; ") };
        Err(ExportError::Unsupported(format!("Selected HEVC encoder is unavailable: {reason}")))
    }
}

fn select_excluding(settings: &ExportSettings, excluded: &[Backend]) -> Result<Option<Backend>> {
    if settings.hevc_encoder == HevcEncoder::Platform || (cfg!(target_os = "macos") && settings.hevc_encoder == HevcEncoder::Auto) {
        return Ok(None);
    }
    choose_with(settings, probe::choices(settings), excluded, |b| probe::check(settings, b))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("filmcraft-hevc-{}-{stamp}-{id}", std::process::id()));
        fs::create_dir(&path).map_err(|e| ExportError::Io(format!("{}: {e}", path.display())))?;
        Ok(Self(path))
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// An unfinished FFmpeg process must not survive cancellation or a failed frame render.
struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn arg_string(v: impl ToString) -> String {
    v.to_string()
}

fn encoding_args(settings: &ExportSettings, backend: Backend, width: u32, height: u32, fps: &str, bitrate: u32, max_bitrate: u32) -> Vec<String> {
    let mut args: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-y",
        "-f",
        "rawvideo",
        "-pixel_format",
        if settings.hevc_bit_depth == 10 { "rgb48le" } else { "rgba" },
        "-video_size",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    args.push(format!("{width}x{height}"));
    args.extend(["-framerate".into(), fps.into(), "-i".into(), "pipe:0".into()]);
    if let Backend::Vaapi(device) = backend {
        args.splice(0..0, ["-vaapi_device".into(), device.into()]);
    }
    args.extend(output_args(settings, backend, bitrate, max_bitrate));
    args
}

fn output_args(settings: &ExportSettings, backend: Backend, bitrate: u32, max_bitrate: u32) -> Vec<String> {
    let mut args = Vec::new();
    let pixel_format = match (backend, settings.hevc_bit_depth) {
        (Backend::Libx265, 10) => "yuv420p10le",
        (Backend::Libx265, _) => "yuv420p",
        (_, 10) => "p010le",
        _ => "nv12",
    };
    // RGB48 / RGBA remain full-range input; make limited-range BT.709 explicit for TV playback.
    let mut vf = format!("scale=in_range=pc:out_range=tv:out_color_matrix=bt709:flags=lanczos,format={pixel_format}");
    if matches!(backend, Backend::Vaapi(_)) {
        vf.push_str(",hwupload");
    }
    args.extend(["-vf".into(), vf, "-c:v".into(), backend.codec().into()]);
    args.extend(["-profile:v".into(), if settings.hevc_bit_depth == 10 { "main10".into() } else { "main".into() }]);
    if backend == Backend::NvidiaNvenc {
        // Conservative buffers for Pascal / GTX 1050 2 GiB; its HEVC engine has no B-frames.
        args.extend(["-preset", "p4", "-surfaces", "8", "-rc-lookahead", "0", "-bf", "0"].map(str::to_string));
    }
    args.extend(rate_args(settings, backend, bitrate, max_bitrate));
    if backend == Backend::Libx265 {
        args.extend(["-preset".into(), "medium".into(), "-x265-params".into(), "colorprim=bt709:transfer=bt709:colormatrix=bt709:range=limited".into()]);
    }
    args.extend(
        [
            "-color_range",
            "tv",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-colorspace",
            "bt709",
            "-bsf:v",
            "hevc_metadata=colour_primaries=1:transfer_characteristics=1:matrix_coefficients=1:video_full_range_flag=0",
            "-tag:v",
            "hvc1",
            "-an",
            "-movflags",
            "+faststart",
        ]
        .map(str::to_string),
    );
    args
}

fn rate_args(settings: &ExportSettings, backend: Backend, bitrate: u32, max_bitrate: u32) -> Vec<String> {
    let mut args = Vec::new();
    if settings.bitrate_mode == BitrateMode::Crf {
        match backend {
            Backend::IntelQsv => args.extend(["-global_quality".into(), arg_string(settings.crf)]),
            Backend::NvidiaNvenc => args.extend(["-rc".into(), "vbr".into(), "-cq".into(), arg_string(settings.crf), "-b:v".into(), "0".into()]),
            Backend::Vaapi(_) => args.extend(["-rc_mode".into(), "CQP".into(), "-qp".into(), arg_string(settings.crf.round().clamp(0.0, 51.0) as u8)]),
            Backend::Libx265 => args.extend(["-crf".into(), arg_string(settings.crf)]),
        }
    } else if matches!(settings.bitrate_mode, BitrateMode::Cbr | BitrateMode::Vbr1Pass) {
        let cbr = settings.bitrate_mode == BitrateMode::Cbr;
        match backend {
            Backend::NvidiaNvenc => args.extend(["-rc".into(), if cbr { "cbr".into() } else { "vbr".into() }]),
            Backend::Vaapi(_) => args.extend(["-rc_mode".into(), if cbr { "CBR".into() } else { "VBR".into() }]),
            _ => {}
        }
        let ceiling = if cbr { bitrate } else { max_bitrate };
        args.extend([
            "-b:v".into(),
            format!("{bitrate}k"),
            "-maxrate".into(),
            format!("{ceiling}k"),
            "-bufsize".into(),
            format!("{}k", ceiling.saturating_mul(2)),
        ]);
        if cbr {
            args.extend(["-minrate".into(), format!("{bitrate}k")]);
        }
    }
    args
}

fn run_command(mut command: Command, detail: &str) -> Result<()> {
    let result = command.output().map_err(|e| ExportError::Io(format!("FFmpeg ({detail}): {e}")))?;
    if !result.status.success() {
        let msg = String::from_utf8_lossy(&result.stderr);
        return Err(ExportError::Encode(format!("FFmpeg ({detail}): {}", msg.trim())));
    }
    Ok(())
}

fn save_output(from: &Path, settings: &ExportSettings) -> Result<u64> {
    let mut source = File::open(from).map_err(|e| ExportError::Io(e.to_string()))?;
    let mut dest = if let Some(file) = &settings.output_file {
        file.try_clone().map_err(|e| ExportError::Io(e.to_string()))?
    } else {
        File::create(&settings.path).map_err(|e| ExportError::Io(format!("{}: {e}", settings.path)))?
    };
    dest.set_len(0).map_err(|e| ExportError::Io(e.to_string()))?;
    dest.seek(SeekFrom::Start(0)).map_err(|e| ExportError::Io(e.to_string()))?;
    let size = std::io::copy(&mut source, &mut dest).map_err(|e| ExportError::Io(e.to_string()))?;
    dest.flush().map_err(|e| ExportError::Io(e.to_string()))?;
    Ok(size)
}

fn retryable(settings: &ExportSettings, backend: Backend, error: &ExportError) -> bool {
    settings.hevc_encoder == HevcEncoder::Auto
        && backend.hardware()
        && matches!(error, ExportError::Encode(text) if text.starts_with("FFmpeg input pipe:") || text.starts_with("FFmpeg HEVC:"))
}

pub(crate) fn export_with_fallback(
    project: &Arc<Project>,
    seq: ItemId,
    settings: &ExportSettings,
    sources: &dyn SourceProvider,
    progress: &Progress,
    initial: Backend,
) -> Result<Report> {
    let mut backend = initial;
    let mut failed = Vec::new();
    let mut warnings = Vec::new();
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        match export(project, seq, settings, sources, progress, backend) {
            Ok(mut report) => {
                report.warnings.splice(0..0, warnings);
                return Ok(report);
            }
            Err(error) if retryable(settings, backend, &error) => {
                let why = format!("{} failed; Auto is trying another encoder: {error}", backend.label());
                log::warn!("{why}");
                warnings.push(why.clone());
                failed.push(backend);
                progress.set_status(why);
                if progress.cancel.load(Ordering::Relaxed) {
                    return Err(ExportError::Cancelled);
                }
                backend = select_excluding(settings, &failed)?.ok_or(error)?;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Colour fallback stays on the same encoder, including explicit NVENC selections.
pub(crate) fn export(
    project: &Arc<Project>,
    seq: ItemId,
    settings: &ExportSettings,
    sources: &dyn SourceProvider,
    progress: &Progress,
    backend: Backend,
) -> Result<Report> {
    let wall = std::time::Instant::now();
    let mut warnings = Vec::new();
    #[cfg(target_os = "linux")]
    let color = if settings.hevc_color_conversion == crate::HevcColorConversion::Vulkan {
        let sequence = project.sequence(seq).ok_or(ExportError::NoSequence)?;
        let resolved = settings.resolve(sequence.settings.width, sequence.settings.height, sequence.settings.frame_rate, sequence.settings.sample_rate);
        match vulkan::select(settings, backend, (resolved.width, resolved.height), &progress.cancel) {
            Ok(color) => color,
            Err(reason) => {
                if progress.cancel.load(Ordering::Relaxed) {
                    return Err(ExportError::Cancelled);
                }
                let why = format!("GPU colour conversion unavailable; using CPU colour conversion with {}: {reason}", backend.label());
                log::warn!("{why}");
                warnings.push(why);
                ColorPath::Cpu
            }
        }
    } else {
        ColorPath::Cpu
    };
    #[cfg(not(target_os = "linux"))]
    let color = {
        if settings.hevc_color_conversion == crate::HevcColorConversion::Vulkan {
            warnings.push("GPU colour conversion is only available on Linux; using CPU colour conversion".into());
        }
        ColorPath::Cpu
    };
    log::info!("HEVC colour conversion: requested={:?}, selected={}, device={:?}", settings.hevc_color_conversion, color.label(), settings.hevc_vulkan_device);
    let video_pending = std::cell::Cell::new(true);
    let result = export_attempt(project, seq, settings, sources, progress, backend, (color, &video_pending));
    let mut report = match result {
        Err(error) if retry_color(color, video_pending.get(), progress.cancel.load(Ordering::Relaxed), &error) => {
            let why = format!("GPU colour conversion failed; retrying CPU colour conversion with {}: {error}", backend.label());
            log::warn!("{why}");
            progress.set_status(why.clone());
            warnings.push(why);
            video_pending.set(true);
            export_attempt(project, seq, settings, sources, progress, backend, (ColorPath::Cpu, &video_pending))?
        }
        other => other?,
    };
    report.warnings.splice(0..0, warnings);
    report.seconds = wall.elapsed().as_secs_f64();
    report.render_fps = report.frames as f64 / report.seconds.max(1e-6);
    if !settings.part_of_batch {
        progress.set_status(format!("HEVC export completed in {:.1}s", report.seconds));
    }
    log::info!("HEVC export wall time including colour setup/retry: {:.3}s", report.seconds);
    Ok(report)
}

fn export_attempt(
    project: &Arc<Project>,
    seq: ItemId,
    settings: &ExportSettings,
    sources: &dyn SourceProvider,
    progress: &Progress,
    backend: Backend,
    (color, video_pending): (ColorPath, &std::cell::Cell<bool>),
) -> Result<Report> {
    log::info!("HEVC colour conversion attempt: selected={}, encoder={}", color.label(), backend.label());
    if settings.has_audio() && settings.audio_codec() != crate::AudioCodec::Aac {
        return Err(ExportError::Unsupported("FFmpeg HEVC export currently supports AAC audio only; choose AAC in Audio settings".into()));
    }
    if settings.sink.is_some() {
        return Err(ExportError::Unsupported("external FFmpeg HEVC export cannot write to the in-memory output sink".into()));
    }
    if settings.bitrate_mode == BitrateMode::Vbr2Pass {
        return Err(ExportError::Unsupported("external HEVC currently supports CRF, CBR and single-pass VBR, not two-pass VBR".into()));
    }
    if settings.pixel_aspect.is_some_and(|(n, d)| n != d) {
        return Err(ExportError::Unsupported("external HEVC requires square pixels".into()));
    }
    // Main 10 uses RGB48 from the float compositor; 8-bit Main keeps the original RGBA8 path.
    // Precision previously lost when decoding an 8-bit source is not recoverable.
    if project.sequence(seq).is_some_and(|q| q.settings.color.working.is_hdr()) && !settings.sdr {
        return Err(ExportError::Unsupported("FFmpeg HEVC currently exports SDR BT.709 only; enable SDR export for this HDR sequence".into()));
    }
    let started = std::time::Instant::now();
    let range = export_range(project, seq, settings)?;
    let pipeline = Pipeline::new_serial(project.clone(), seq, settings, false)?;
    if pipeline.w % 2 != 0 || pipeline.h % 2 != 0 {
        return Err(ExportError::Unsupported("HEVC 4:2:0 requires even frame dimensions".into()));
    }
    let (f0, f1) = frame_span(pipeline.rate, range);
    let frames = u64::try_from(f1 - f0).unwrap_or(0);
    let resolved = project.sequence(seq).ok_or(ExportError::NoSequence)?;
    let bitrate = settings.resolve(resolved.settings.width, resolved.settings.height, resolved.settings.frame_rate, resolved.settings.sample_rate);
    let fps = format!("{}/{}", pipeline.rate.num, pipeline.rate.den);
    let dir = TempDir::new()?;
    let video = dir.path("video.mp4");
    let video_log = dir.path("video.log");
    let mut command = ffmpeg_command()?;
    let args = encoding_args(settings, backend, pipeline.w, pipeline.h, &fps, bitrate.target_kbps, bitrate.max_kbps);
    #[cfg(target_os = "linux")]
    let args = {
        let mut args = args;
        let global = color.device_args();
        args.splice(0..0, global);
        color.configure_output(&mut args)?;
        args
    };
    command.args(args);
    command.arg(&video);
    command.stdin(Stdio::piped()).stdout(Stdio::null());
    command.stderr(Stdio::from(File::create(&video_log).map_err(|e| ExportError::Io(e.to_string()))?));
    let mut process = ChildGuard(command.spawn().map_err(|e| ExportError::Io(format!("could not start FFmpeg: {e}")))?);
    let mut input = process.0.stdin.take().ok_or_else(|| ExportError::Io("FFmpeg stdin is unavailable".into()))?;
    crate::note_stage(crate::Stage::Setup, started.elapsed());
    let mut warnings = Vec::new();
    if settings.hevc_encoder == HevcEncoder::Auto && backend == Backend::Libx265 {
        warnings.push(format!("This export uses CPU libx265 after hardware encoder probes: {}", probe::failure_summary(settings)));
    }
    if settings.gpu_rendering == crate::GpuRendering::Auto && !pipeline.gpu_effect_stage_available() {
        warnings.push("GPU rendering was requested, but no GPU effect stage is available; grading uses the CPU".into());
    }
    #[cfg(target_os = "linux")]
    if backend.hardware() && settings.gpu_rendering == crate::GpuRendering::Off {
        warnings.push("Hardware video encoding is active, but GPU effect rendering is disabled in this export".into());
    }
    for warning in &warnings {
        log::warn!("{warning}");
    }
    if !settings.part_of_batch {
        progress.total.store(frames.saturating_add(u64::from(settings.include_audio)), Ordering::Relaxed);
        progress.done.store(0, Ordering::Relaxed);
        let effects = if pipeline.gpu_effect_stage_available() { "GPU effect stage ready" } else { "CPU effects" };
        progress.set_status(format!("Encoding {} frames (HEVC {}-bit / {} / {effects})", frames, settings.hevc_bit_depth, backend.label()));
    }
    #[cfg(target_os = "linux")]
    {
        let feed_started = std::time::Instant::now();
        let decode_before = filmcraft_codecs::gop_stats();
        let hw_before = filmcraft_codecs::hw::hw_stats();
        let stages_before = crate::stage_times();
        let mut memory = if color.is_gpu() {
            Some(vulkan::MemoryMonitor::start().map_err(|why| ExportError::Encode(format!("GPU colour conversion: {why}")))?)
        } else {
            None
        };
        let label = format!("{} / HEVC {}-bit / {}", backend.label(), settings.hevc_bit_depth, color.label());
        let input_log = &video_log;
        let stats = feed::run(
            f0..f1,
            progress,
            &label,
            |f| {
                let frame = if settings.hevc_bit_depth == 10 {
                    pipeline.frame_rgb48(f, sources)
                } else {
                    crate::timed(crate::Stage::Render, || pipeline.frame(f, sources).0)
                };
                if filmcraft_media::pending::take() {
                    return Err(ExportError::Io("source media is pending; external FFmpeg requires a local ready source".into()));
                }
                if let Some(memory) = memory.as_mut() {
                    memory.check()?;
                }
                Ok(frame)
            },
            move |bytes| {
                input.write_all(bytes).map_err(|e| {
                    let detail = fs::read_to_string(input_log).unwrap_or_default();
                    ExportError::Encode(format!("FFmpeg input pipe: {e}; {}", detail.trim()))
                })
            },
            || {
                let _ = process.0.kill();
            },
        )?;
        log::info!(
            "HEVC Linux feed: frames={}, render={:.3}s, pipe={:.3}s, waiting_for_frame={:.3}s, backpressure={:.3}s; at most two host frames, one compositor",
            stats.frames,
            stats.render.as_secs_f64(),
            stats.pipe.as_secs_f64(),
            stats.waiting_for_frame.as_secs_f64(),
            stats.backpressure.as_secs_f64()
        );
        if let Some(memory) = &memory {
            memory.log();
        }
        let decoded = filmcraft_codecs::gop_stats() - decode_before;
        let hw_after = filmcraft_codecs::hw::hw_stats();
        let stage_seconds = |stage| {
            let before = stages_before.iter().find(|(s, _)| *s == stage).map_or(0, |(_, ns)| *ns);
            let after = crate::stage_times().into_iter().find(|(s, _)| *s == stage).map_or(0, |(_, ns)| ns);
            after.saturating_sub(before) as f64 / 1e9
        };
        log::info!(
            "HEVC Linux stages: output={}x{}@{}; feed_wall={:.3}s, render={:.3}s, cpu_rgb48={:.3}s, direct_rgb48_frames={}; process_decode={:.3}s, samples={}, frames={}, seeks={}, hw_frames={}, hw_fallbacks={}; process counters include concurrent jobs",
            pipeline.w,
            pipeline.h,
            fps,
            feed_started.elapsed().as_secs_f64(),
            stage_seconds(crate::Stage::Render),
            stage_seconds(crate::Stage::Convert),
            pipeline.rgb48_direct_frames(),
            decoded.decode_ns as f64 / 1e9,
            decoded.decoded,
            decoded.frames,
            decoded.seeks,
            hw_after.frames.saturating_sub(hw_before.frames),
            hw_after.fallbacks.saturating_sub(hw_before.fallbacks)
        );
    }
    #[cfg(not(target_os = "linux"))]
    for f in f0..f1 {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let rgba =
            if settings.hevc_bit_depth == 10 { pipeline.frame_rgb48(f, sources) } else { crate::timed(crate::Stage::Render, || pipeline.frame(f, sources).0) };
        if filmcraft_media::pending::take() {
            return Err(ExportError::Io("source media is pending; external FFmpeg requires a local ready source".into()));
        }
        crate::timed(crate::Stage::Encode, || input.write_all(&rgba)).map_err(|e| {
            let detail = fs::read_to_string(&video_log).unwrap_or_default();
            ExportError::Encode(format!("FFmpeg input pipe: {e}; {}", detail.trim()))
        })?;
        progress.done.fetch_add(1, Ordering::Relaxed);
    }
    #[cfg(not(target_os = "linux"))]
    drop(input);
    let status = crate::timed(crate::Stage::Finish, || process.0.wait()).map_err(|e| ExportError::Io(e.to_string()))?;
    if !status.success() {
        let why = fs::read_to_string(&video_log).unwrap_or_else(|_| "no encoder error details".into());
        return Err(ExportError::Encode(format!("FFmpeg HEVC: {}", why.trim())));
    }
    // From here on audio, mux and output failures must never trigger a colour-conversion retry.
    video_pending.set(false);
    if backend.hardware() {
        crate::note_hw_encode_session();
        for _ in 0..frames {
            crate::note_hw_encode_frame();
        }
    }
    // The FilmCraft audio path performs the same sequence mix, loudness processing and AAC
    // encode as its regular MP4 export. Remuxing is stream-copy: no second lossy encode.
    let completed = if settings.include_audio {
        progress.set_status("Encoding audio for HEVC");
        let audio = dir.path("audio.m4a");
        let mut audio_settings = settings.clone();
        audio_settings.format = Format::Aac;
        audio_settings.path = audio.to_string_lossy().into_owned();
        audio_settings.sink = None;
        audio_settings.output_file = None;
        let audio_progress = Progress::default();
        super::run::export_here(project, seq, &audio_settings, sources, &audio_progress)?;
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        progress.set_status("Multiplexing HEVC video and AAC audio");
        let joined = dir.path(if settings.extension() == "mov" { "output.mov" } else { "output.mp4" });
        let mut mux = ffmpeg_command()?;
        mux.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
            .arg(&video)
            .arg("-i")
            .arg(&audio)
            .args(["-map", "0:v:0", "-map", "1:a:0", "-c", "copy", "-movflags", "+faststart"])
            .arg(&joined);
        run_command(mux, "audio/video mux")?;
        joined
    } else {
        video
    };
    if progress.cancel.load(Ordering::Relaxed) {
        return Err(ExportError::Cancelled);
    }
    let bytes = save_output(&completed, settings)?;
    let seconds = started.elapsed().as_secs_f64();
    if !settings.part_of_batch {
        progress.done.store(progress.total.load(Ordering::Relaxed), Ordering::Relaxed);
        progress.finished.store(true, Ordering::Relaxed);
        progress.set_status(format!("HEVC export completed in {seconds:.1}s"));
    }
    Ok(Report {
        path: settings.path.clone(),
        frames,
        seconds,
        bytes,
        render_fps: frames as f64 / seconds.max(1e-6),
        extra_files: Vec::new(),
        encoder: Some(backend.label().into()),
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nvidia_main10_keeps_precision_and_uses_nvenc_quality() {
        let s = ExportSettings { format: Format::Hevc, hevc_bit_depth: 10, bitrate_mode: BitrateMode::Crf, ..Default::default() };
        let args = encoding_args(&s, Backend::NvidiaNvenc, 3840, 2160, "25/1", 80000, 100000);
        assert!(args.windows(2).any(|w| w == ["-c:v", "hevc_nvenc"]));
        assert!(args.windows(2).any(|w| w == ["-pixel_format", "rgb48le"]));
        assert!(args.windows(2).any(|w| w == ["-profile:v", "main10"]));
        assert!(args.windows(2).any(|w| w == ["-tag:v", "hvc1"]));
        assert!(args.iter().any(|a| a.contains("format=p010le")));
        assert!(args.iter().any(|a| a == "-cq"));
        assert!(!args.iter().any(|a| a == "-crf" || a == "-global_quality"));
    }

    #[test]
    fn vaapi_uses_the_probed_device_and_uploads_converted_frames() {
        let mut s = ExportSettings { format: Format::Hevc, hevc_bit_depth: 10, bitrate_mode: BitrateMode::Crf, ..Default::default() };
        let args = encoding_args(&s, Backend::Vaapi("/dev/dri/renderD129"), 3840, 2160, "25/1", 80000, 100000);
        let device = args.iter().position(|a| a == "-vaapi_device").unwrap();
        assert_eq!(args[device + 1], "/dev/dri/renderD129");
        assert!(device < args.iter().position(|a| a == "-i").unwrap());
        assert!(args.iter().any(|a| a.ends_with("format=p010le,hwupload")));
        assert!(args.windows(2).any(|w| w == ["-rc_mode", "CQP"]));
        s.bitrate_mode = BitrateMode::Cbr;
        let args = encoding_args(&s, Backend::Vaapi("/dev/dri/renderD129"), 3840, 2160, "25/1", 80000, 100000);
        assert!(args.windows(2).any(|w| w == ["-rc_mode", "CBR"]));
        assert!(args.windows(2).any(|w| w == ["-b:v", "80000k"]));
        assert!(!args.iter().any(|a| a == "-qp"));
    }

    #[test]
    fn auto_falls_through_failed_drivers_but_does_not_retry_excluded_backend() {
        let s = ExportSettings::default();
        let mut tried = Vec::new();
        let b = choose_with(&s, vec![Backend::NvidiaNvenc, Backend::IntelQsv, Backend::Libx265], &[], |b| {
            tried.push(b);
            if b == Backend::NvidiaNvenc { Err("driver missing".into()) } else { Ok(()) }
        })
        .unwrap();
        assert_eq!(b, Some(Backend::IntelQsv));
        assert_eq!(tried, vec![Backend::NvidiaNvenc, Backend::IntelQsv]);
        tried.clear();
        let b = choose_with(&s, vec![Backend::NvidiaNvenc, Backend::IntelQsv, Backend::Libx265], &[Backend::NvidiaNvenc, Backend::IntelQsv], |b| {
            tried.push(b);
            Ok(())
        })
        .unwrap();
        assert_eq!(b, Some(Backend::Libx265));
        assert_eq!(tried, vec![Backend::Libx265]);
    }

    #[test]
    fn explicit_driver_failure_is_not_reported_as_cpu_success() {
        let s = ExportSettings { hevc_encoder: HevcEncoder::NvidiaNvenc, ..Default::default() };
        let choices = probe::candidates(s.hevc_encoder, true, &[]);
        let mut tried = Vec::new();
        let err = choose_with(&s, choices, &[], |b| {
            tried.push(b);
            Err("session rejected".into())
        })
        .unwrap_err();
        assert!(err.to_string().contains("session rejected"));
        assert_eq!(tried, vec![Backend::NvidiaNvenc]);
    }

    #[test]
    fn cancellation_and_source_or_audio_errors_never_restart_encoding() {
        let mut s = ExportSettings::default();
        assert!(retryable(&s, Backend::NvidiaNvenc, &ExportError::Encode("FFmpeg HEVC: encoder failed".into())));
        assert!(!retryable(&s, Backend::Libx265, &ExportError::Encode("FFmpeg HEVC: encoder failed".into())));
        assert!(!retryable(&s, Backend::NvidiaNvenc, &ExportError::Cancelled));
        assert!(!retryable(&s, Backend::NvidiaNvenc, &ExportError::Io("source missing".into())));
        assert!(!retryable(&s, Backend::NvidiaNvenc, &ExportError::Encode("AAC encoder failed".into())));
        s.hevc_encoder = HevcEncoder::NvidiaNvenc;
        assert!(!retryable(&s, Backend::NvidiaNvenc, &ExportError::Encode("FFmpeg HEVC: encoder failed".into())));
    }

    #[test]
    fn ffmpeg_command_respects_hevc_depth_and_mode() {
        let mut s = ExportSettings { format: Format::Hevc, ..Default::default() };
        s.hevc_bit_depth = 10;
        s.bitrate_mode = BitrateMode::Crf;
        let args = encoding_args(&s, Backend::IntelQsv, 3840, 2160, "24000/1001", 20000, 30000);
        assert!(args.windows(2).any(|w| w[0] == "-c:v" && w[1] == "hevc_qsv"));
        assert!(args.windows(2).any(|w| w[0] == "-profile:v" && w[1] == "main10"));
        assert!(args.iter().any(|a| a.contains("format=p010le")));
        assert!(args.windows(2).any(|w| w[0] == "-pixel_format" && w[1] == "rgb48le"));
        assert!(args.windows(2).any(|w| w[0] == "-global_quality" && w[1] == "23"));
        assert!(!args.iter().any(|a| a == "-b:v"));
        s.hevc_bit_depth = 8;
        s.bitrate_mode = BitrateMode::Vbr1Pass;
        let args = encoding_args(&s, Backend::Libx265, 1920, 1080, "25/1", 5000, 8000);
        assert!(args.iter().any(|a| a.contains("format=yuv420p")));
        assert!(args.windows(2).any(|w| w[0] == "-profile:v" && w[1] == "main"));
        assert!(args.windows(2).any(|w| w[0] == "-pixel_format" && w[1] == "rgba"));
        assert!(args.windows(2).any(|w| w[0] == "-b:v" && w[1] == "5000k"));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod color_tests {
    use super::*;

    #[test]
    fn color_retry_does_not_retry_source_audio_or_cancelled_exports() {
        let error = ExportError::Encode("filter initialization failed".into());
        let gpu = ColorPath::Vulkan("NVIDIA");
        assert!(retry_color(gpu, true, false, &error));
        assert!(!retry_color(ColorPath::Cpu, true, false, &error));
        assert!(!retry_color(gpu, false, false, &error));
        assert!(!retry_color(gpu, true, true, &error));
        assert!(!retry_color(gpu, true, false, &ExportError::Cancelled));
        assert!(!retry_color(gpu, true, false, &ExportError::Io("source offline".into())));
    }

    #[test]
    fn gpu_conversion_replaces_only_the_color_stage_and_keeps_manual_nvenc() {
        let s = ExportSettings { format: Format::Hevc, hevc_bit_depth: 10, hevc_encoder: HevcEncoder::NvidiaNvenc, ..Default::default() };
        let reference = output_args(&s, Backend::NvidiaNvenc, 20_000, 30_000);
        let mut gpu = reference.clone();
        ColorPath::Vulkan("Intel").configure_output(&mut gpu).unwrap();
        assert_eq!(gpu.len(), reference.len());
        let stage = reference.iter().position(|v| v == "-vf").unwrap() + 1;
        for (i, (a, b)) in reference.iter().zip(&gpu).enumerate() {
            if i != stage {
                assert_eq!(a, b);
            }
        }
        assert!(!gpu[stage].contains("scale="));
        assert!(!gpu[stage].contains("lut="));
        assert!(gpu[stage].contains("format=p010le"));
        assert!(gpu.windows(2).any(|w| w == ["-c:v", "hevc_nvenc"]));
        assert!(gpu.windows(2).any(|w| w == ["-profile:v", "main10"]));
        assert!(gpu.windows(2).any(|w| w == ["-tag:v", "hvc1"]));
        assert_eq!(ColorPath::Vulkan("Intel").device_args()[1], "vulkan=fc_vk:Intel");
        assert!(
            !retryable(&s, Backend::NvidiaNvenc, &ExportError::Encode("FFmpeg HEVC: encoder failed".into())),
            "manual encoding must not turn into CPU encoding"
        );
    }
}
