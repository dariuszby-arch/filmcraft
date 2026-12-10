# DW3 GPU3: MX Linux HEVC on NVIDIA and Intel

GPU2's external HEVC exporter selected Intel QSV or CPU x265. On an MX Linux
hybrid laptop that left NVIDIA NVENC and Intel VAAPI unused for HEVC encoding,
even though native NVDEC/VAAPI decoding and GPU effect rendering already existed.

GPU3 adds explicit NVIDIA NVENC and Linux VAAPI choices. Auto tries NVIDIA NVENC,
each kernel render node (Intel first), Intel QSV, then CPU x265 on Linux. Windows
keeps QSV first, followed by NVENC and CPU. Manual selections report a failed
driver probe instead of silently changing encoders. Probes encode three frames
with the selected depth and rate/quality settings; each has a 15-second deadline.
VAAPI exports reuse the exact render node that passed the probe. Auto retries
another encoder if the actual video encoder fails after a successful probe;
cancellation, source errors, audio errors and explicit choices are not retried.

NVENC uses eight surfaces, no lookahead and no HEVC B-frames for the GTX 1050
Mobile 2 GiB. This serial FFmpeg pipeline creates one effect compositor instead
of up to four unused compositors. These are memory reductions, not a guarantee
that every 4K effect stack fits into 2 GiB. Main 10 retains float rendering and
RGB48 input, p010 hardware upload, hvc1 and limited-range BT.709 signalling.
Quality values of hardware encoders are not numerically equivalent to x265 CRF.

Enable "Composite on the GPU when available" to request effect rendering on
the GPU. Encoder selection and compositor adapter selection are independent.
The existing NVDEC/VAAPI decoder registration remains unchanged. This export
path still reads rendered frames through RAM before FFmpeg encoding; it is not
a zero-copy decode/render/encode pipeline. SDR is required for external HEVC on
HDR sequences, as in GPU2.

Also implements the recorded DW preferences: automatic update checks default
to off, an ordinary persistent General setting allows opt-in, and the header
Discord button is removed. Existing profiles missing the new setting default
to off. GPU2's grading, denoise and Windows QSV encoding parameters are retained.

## Validation boundaries

The Windows GPU2 result (over six minutes to 33 seconds for a 10.08-second
project) was reported by the user. It is the confirmed base, not a measurement
of GPU3 on Linux. The build host has no physical NVIDIA/Intel encoder. Driver
compatibility and speed must be verified on the target laptop. Software GUI
and CPU fallback checks cannot establish GPU throughput.

The export suite has a pre-existing failure in
`settings_tests::h265_is_a_format_that_needs_a_registered_encoder` when FFmpeg
provides HEVC: that test expects CRF validation to fail although GPU2 already
accepts it. The identical failure was reproduced with the unmodified GPU2 test
binary. The test is retained, without skips or weakened assertions.
