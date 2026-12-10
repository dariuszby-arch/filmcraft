# DW3 GPU5: exact RGB48 readback and measured Linux export stages

The reported MX test is a 622-frame, 3840x2160/25 HEVC Main10 Rec.709 source with
no authored effects. A source-only FFmpeg NVDEC/NVENC null-output test completed
in 6.600 seconds (96 fps). A diagnostic adding hardware download and RGB48/P010
conversions was stopped at 475 frames (8.3 fps); it has no final benchmark time.
GPU4's corresponding editor feed recorded render=140.417s and pipe=122.748s,
with overlapping stages. These tests are not equivalent complete exports.

## Change

On Linux, eligible Main10 SDR GPU frames now map the same Rgba16Float accumulator
and convert its half codes directly to the existing little-endian RGB48 bytes.
A once-per-process table evaluates the previous float/SDR/u16 math for all 65,536
possible half codes. Cached bulk row copies and bounded parallel 16-row chunks
avoid per-sample reads from potentially uncached mapped memory. No shader,
colour matrix, chroma filter, transfer, quantisation or FFmpeg input format changes.
The intermediate RGBA f32 frame (16 bytes/pixel) and a second conversion traversal
are eliminated. GPU-to-host accumulator readback is still 8 bytes/pixel: this is
not a zero-copy or direct-P010 implementation.

The fast path needs unchanged render/output geometry and no export overlays,
alpha, HDR output or enabled limiter. GPU-authored grading/effects remain eligible;
unsupported plans, renderer declines, malformed lengths/dimensions and all required
postprocessing retain the previous float path. Windows does not invoke this new
entry point and retains its previous QSV preference and float/readback/pipe path.

`HEVC FFmpeg selected` logs the chosen binary and version. `HEVC Linux stages`
adds output dimensions/rate, feed wall time, Render/Convert counters, direct-RGB48
frame count and decoder calls/time/seeks/hardware-fallback counts. Process counters
include concurrent jobs/preview activity. Debug logs separate planning/source
requests, preparation, composite/readback and fused readback conversion.

## Reproduction and limits

`./scripts/dw3-gpu5-ffmpeg8-mx.sh --prepare` downloads a pinned, SHA256-checked
third-party FFmpeg 8.1 binary privately. It does not replace system packages or
drivers. Use `--launch path/to/GPU5.AppImage` to select it through the existing
FILMCRAFT_FFMPEG override; `--launch-debug` enables detailed timings. Use
`--test-new path/to/Main10.mp4` with editor export/playback stopped to run the
same 25-second direct/round-trip benchmarks, ending normally rather than suspending.

The tested binary reports minimum NVENC driver 570.0 and requires GLIBC <=2.28;
its runtime initialization and real encoder performance still require the user's
GTX1050/580 driver. Modern NVIDIA codec APIs have different driver requirements;
version number alone does not establish hardware compatibility.

Local CPU-only FFmpeg conversion test: one generated 4K RGB48 frame looped 32 times,
four filter threads, explicit full RGB -> limited BT709 Lanczos -> P010, raw output
written to /dev/null. Initial single-run wall times: FFmpeg5.1.9=3.029s, 7.1.6=1.650s,
pinned8.1=1.704s. Three alternating follow-up runs (median): 5.1.9=3.698s,
7.1.6=1.959s, pinned8.1=2.775s. The newer build is not always the fastest;
these shared-host observations are not a controlled hardware performance guarantee.
Reproduce with scripts/bench_main10_ffmpeg.py --ffmpeg /path/to/ffmpeg (repeat
for each executable) --output results.json. This includes raw input/output overhead, not NVENC or PCIe.
A standalone synthetic conversion prototype was about 7-12x faster than separate
half->f32->RGB48 stages in that isolated CPU workload. It is not an editor speedup
claim. The production exhaustive test checks identical RGB48 bytes for every half
code (NaN/Inf included), channel combinations, padded/partial rows and 1/2/4 workers.

A planar RGB experiment was rejected: although faster, it changed chroma results.
Upstream PR4828 explores 8-bit NV12/RGB8 GPU conversion; it is unmerged and does not
provide this Main10 path, so it was not merged into DW. A full P010 GPU resolve
remains a separate precision/chroma-parity task, rather than an 8-bit shortcut.
