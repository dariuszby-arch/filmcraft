# DW3 GPU2 export acceleration

The full SDR grading chain is eligible for the GPU effect stage: camera Input LUT,
Basic/Creative correction, Creative Look, wheels/curves, HSL Secondary within its
bounded GPU median radius, then Sharpen. The order and authored parameters are
preserved. HDR and malformed or unsupported operations retain CPU fallback.

Grading passes are adapted from upstream FilmCraft PR #5311. Warp Stabilizer and
NVDEC changes from that draft are excluded. CPU blur is adapted from PR #2043,
with the old transposed implementation retained only as a bit-identity test oracle.
GPU byte readback and native 16-bit-plane upload are ported from FilmCraft v0.21.0.

Main 10 uses the float compositor and RGB48, never the direct RGBA8 renderer.
Interpolated float SDR transfer tables accelerate RGB48 conversion;
values outside the unit interval retain the continuous transfer. Full CPU grading keeps its original continuous math. A dense test bounds
transfer error and verifies sub-10-bit gradients. The renderer-hook scenario guards
the separate float and byte export paths.

Builds use the workspace release profile (thin LTO, one codegen unit). GPU1 test
binaries used a faster build profile with LTO disabled; performance comparisons
must identify both the code and build settings.

The GPU backend is tested against CPU math with generated inputs. A physical Intel
Iris Xe / QSV benchmark and native Windows execution are separate requirements;
software Vulkan validation is not evidence of hardware speed. No 5x speedup is
assumed from shader eligibility alone.

## Reported hardware result

On 2026-12-05 the user reported that the same 10.08-second export dropped from
more than 360 seconds to 33 seconds: over 10.9x faster. This is a result for that
specific project and machine, separate from the software-Vulkan correctness
checks and CPU-only preparation benchmarks. See the [Polish test record](DW3_GPU2_WYNIK_TESTU_PL.md).
