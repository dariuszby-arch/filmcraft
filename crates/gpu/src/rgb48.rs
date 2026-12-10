//! Fused SDR readback. The accumulator has only 65,536 possible half-float codes:
//! tabulate the existing float -> SDR -> u16 math once, rather than widen an entire
//! RGBA frame and run that math again for every RGB sample of every export frame.

use rayon::prelude::*;

fn table() -> &'static [[u8; 2]] {
    static TABLE: std::sync::OnceLock<Vec<[u8; 2]>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let transfer = filmcraft_color::SdrTransfer::get();
        (0..=u16::MAX)
            .map(|code| {
                let v = super::f16_to_f32_fast(code);
                let encoded = transfer.encode(v.clamp(0.0, 1.0));
                ((encoded.clamp(0.0, 1.0) * 65535.0).round() as u16).to_le_bytes()
            })
            .collect()
    })
}

/// No float image or 8-bit intermediate. Bulk-copy mapped rows before indexing individual
/// samples: discrete and integrated drivers may expose uncached staging memory.
pub(crate) fn convert(bytes: &[u8], width: usize, height: usize, row: usize) -> Option<Vec<u8>> {
    let src_width = width.checked_mul(8)?;
    let dst_width = width.checked_mul(6)?;
    if width == 0 || height == 0 || row < src_width {
        return None;
    }
    let end = (height - 1).checked_mul(row)?.checked_add(src_width)?;
    if bytes.len() < end {
        return None;
    }
    let mut out = vec![0u8; dst_width.checked_mul(height)?];
    let chunk = dst_width.checked_mul(16)?;
    let lut = table();
    out.par_chunks_mut(chunk).enumerate().for_each(|(i, part)| {
        let mut line = Vec::with_capacity(src_width);
        for (dy, dst) in part.chunks_exact_mut(dst_width).enumerate() {
            let start = (i * 16 + dy) * row;
            super::copy_mapped(&bytes[start..start + src_width], &mut line);
            for (dst, src) in dst.as_chunks_mut::<6>().0.iter_mut().zip(line.as_chunks::<8>().0) {
                for channel in 0..3 {
                    let code = u16::from_le_bytes([src[channel * 2], src[channel * 2 + 1]]);
                    dst[channel * 2..channel * 2 + 2].copy_from_slice(&lut[code as usize]);
                }
            }
        }
    });
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fused_rgb48_matches_float_export_for_every_half_code_and_padded_rows() {
        let (w, h) = (257usize, 257usize);
        let row = (w * 8).div_ceil(256) * 256;
        let mut src = vec![0xAAu8; row * h];
        let mut expected = Vec::with_capacity(w * h * 6);
        let transfer = filmcraft_color::SdrTransfer::get();
        for y in 0..h {
            for x in 0..w {
                let code = (y * w + x) as u16;
                let channels = [code, code.wrapping_add(17), code.wrapping_mul(13), code.wrapping_add(32768)];
                for (k, code) in channels.into_iter().enumerate() {
                    let at = y * row + x * 8 + k * 2;
                    src[at..at + 2].copy_from_slice(&code.to_le_bytes());
                    if k < 3 {
                        // GPU4's two stages: half -> f32, then image_to_rgb48's transfer,
                        // clamp and rounding. Alpha is already premultiplied; ignore it.
                        let f = super::super::f16_to_f32(code);
                        let v = transfer.encode(f.clamp(0.0, 1.0));
                        expected.extend_from_slice(&((v.clamp(0.0, 1.0) * 65535.0).round() as u16).to_le_bytes());
                    }
                }
            }
        }
        for threads in [1, 2, 4] {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let out = pool.install(|| convert(&src, w, h, row)).unwrap();
            assert_eq!(out, expected);
            assert!(pool.install(|| convert(&src[..row * (h - 1) + w * 8 - 1], w, h, row)).is_none());
        }
        assert!(convert(&src, 0, h, row).is_none());
        assert!(convert(&src, w, 0, row).is_none());
        assert!(convert(&src, w, h, w * 8 - 1).is_none());
        assert!(convert(&src, usize::MAX, h, row).is_none());
    }
}
