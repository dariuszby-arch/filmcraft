# DW3 GPU4: bounded Linux HEVC frame feeding

GPU3's external HEVC path rendered and converted a frame, then blocked in
`write_all` to FFmpeg before preparing the next frame. The native desktop export
already owns a background worker and independent source decoders; it is not
advanced by the window's redraw or VSync. A sleeping GUI thread therefore does
not establish that export has a frame-pacing sleep. Driver probes poll only at
startup; GPU readback waits for the required submission with a deadline.

On Linux, GPU4 keeps rendering on that same export worker (and its configured
Rayon pool), while one scoped I/O thread writes the preceding frame. A zero-slot
rendezvous bounds ownership to two host byte buffers: the frame being written
and the next one being prepared. There is still one GPU compositor, not an extra
queue of GPU textures. Ordering, frame times, RGB48 precision, AAC and final
container publication are unchanged. EOF reaches FFmpeg when the joined writer
drops stdin. A render error/cancellation aborts the process before joining the
writer, so a failed producer does not strand a thread in its pipe write. Writer
errors retain their encoder details for the existing Auto retry policy.

The Linux float readback conversion additionally widens large half-float frames
in independent 16-row chunks on the existing Rayon pool, instead of widening all
4K pixels serially. Each chunk retains the cached bulk row copy before scalar
half conversion. The math is unchanged, including subnormals, infinities and NaN
payloads; a missing final row still declines the frame. Small buffers keep the
serial path. Windows keeps its serial HEVC feed and readback conversion; QSV
settings and backend preference are unchanged.

## Diagnosing the next export

The Linux log records `HEVC Linux feed` with frame count and accumulated render,
pipe-write, receiver wait and producer backpressure times. Render and write now
overlap; do not sum these times to estimate elapsed wall time. Live progress
reports pipe time and waiting for rendered frames. A warning explicitly says
when hardware encoding is active while GPU effect rendering is disabled.

For detailed readback timings use `RUST_LOG=warn,filmcraft*=info,filmcraft_gpu=debug,filmcraft_export=debug`.
Debug records identify GPU map wait versus half-to-float conversion and frames
that decline to CPU rendering. The existing startup log identifies the actual
export rendering adapter/backend. Keep `Hardware decoding: Auto` and enable
`Composite on the GPU when available` when testing hardware effects.

This remains a RAM/RGB48 FFmpeg path. It does not import NVDEC surfaces into the
compositor or remove FFmpeg's RGB-to-P010 conversion. An editor with LUTs and a
timeline cannot be replaced with a plain source-file transcode without changing
its result. No physical NVIDIA/Intel speedup is inferred from low encoder usage,
from a pipe wait, or from the software-only build host.
