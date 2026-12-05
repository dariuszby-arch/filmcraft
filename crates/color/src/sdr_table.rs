//! Interpolated float SDR transfer tables; no 8-bit image intermediate.
use crate::{linear_to_srgb, srgb_to_linear};
use std::sync::OnceLock;

pub struct SdrTransfer {
    encode: Vec<f32>,
    /// Higher density where the encode curve has its greatest curvature.
    encode_dark: Vec<f32>,
    decode: Vec<f32>,
}
impl SdrTransfer {
    pub fn get() -> &'static Self {
        static TABLE: OnceLock<SdrTransfer> = OnceLock::new();
        TABLE.get_or_init(|| Self {
            encode: (0..=65535).map(|k| linear_to_srgb(k as f32 / 65535.0)).collect(),
            encode_dark: (0..=4096).map(|k| linear_to_srgb(k as f32 * (0.01 / 4096.0))).collect(),
            decode: (0..=65535).map(|k| srgb_to_linear(k as f32 / 65535.0)).collect(),
        })
    }
    #[inline]
    fn sample(table: &[f32], v: f32, scale: f32) -> f32 {
        let p = v * scale;
        let i = (p as usize).min(table.len() - 2);
        table[i] + (table[i + 1] - table[i]) * (p - i as f32)
    }
    #[inline]
    pub fn encode(&self, v: f32) -> f32 {
        // Do not interpolate across the transfer's piecewise knee. Exact linear
        // shadows are cheaper than table loads, too.
        if v <= 0.00314 {
            return linear_to_srgb(v.max(0.0));
        }
        if v < 0.01 {
            return Self::sample(&self.encode_dark, v, 4096.0 / 0.01);
        }
        if v <= 1.0 { Self::sample(&self.encode, v, 65535.0) } else { linear_to_srgb(v.max(0.0)) }
    }
    #[inline]
    pub fn decode(&self, v: f32) -> f32 {
        if v <= 0.04047 {
            return srgb_to_linear(v);
        }
        if v <= 1.0 { Self::sample(&self.decode, v, 65535.0) } else { srgb_to_linear(v) }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn float_transfer_retains_fine_gradients_and_extended_values() {
        let t = SdrTransfer::get();
        for k in 0..65535 {
            let v = (k as f32 + 0.37) / 65535.0;
            assert!((t.encode(v) - linear_to_srgb(v)).abs() < 0.000002);
            assert!((t.decode(v) - srgb_to_linear(v)).abs() < 0.000002);
        }
        assert!(t.encode(0.40005) > t.encode(0.4));
        assert!(t.decode(0.40005) > t.decode(0.4));
        for v in [-0.1, 0.0, 1.0, 1.6] {
            assert!((t.encode(v) - linear_to_srgb(v.max(0.0))).abs() < 0.000002);
            assert!((t.decode(v) - srgb_to_linear(v)).abs() < 0.000002);
        }
    }

    #[test]
    fn dark_encode_does_not_smear_the_piecewise_knee() {
        let t = SdrTransfer::get();
        for k in 0..100_000 {
            let v = 0.0025 + k as f32 * (0.0075 / 100_000.0);
            assert!((t.encode(v) - linear_to_srgb(v)).abs() < 0.0000001);
        }
    }
}
