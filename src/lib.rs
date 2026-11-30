//! DarkField core: clean-room astro image processing. See SPEC.md.

/// Colour filter array matrix, anchored at stored pixel (0,0) (top-left), row-major, tiled.
/// Characters per XISF 1.0: 0 R G B W C M Y.
#[derive(Clone, Debug, PartialEq)]
pub struct Cfa {
    pub pattern: String,
    pub width: usize,
    pub height: usize,
}

impl Cfa {
    pub fn parse(pattern: &str, width: usize, height: usize) -> Result<Self, String> {
        let pattern = pattern.trim().to_ascii_uppercase();
        if width == 0 || height == 0 || pattern.len() != width * height || !pattern.bytes().all(|c| b"0RGBWCMY".contains(&c)) {
            return Err(format!("invalid CFA pattern {pattern:?} ({width}x{height})"));
        }
        Ok(Self { pattern, width, height })
    }
    pub fn bayer(p: &str) -> Result<Self, String> { Self::parse(p, 2, 2) }
    /// Filter character at stored pixel (x, y).
    pub fn at(&self, x: usize, y: usize) -> u8 {
        self.pattern.as_bytes()[(y % self.height) * self.width + x % self.width]
    }
}

/// Planar f32 image, nominal range [0,1]. NaN = no data.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub channels: usize,
    pub data: Vec<f32>,
    /// Set on single-channel raw mosaics from one-shot colour cameras.
    pub cfa: Option<Cfa>,
    /// Additive pedestal already present in `data`, in normalized [0,1] units (PEDESTAL keyword / 65535).
    pub pedestal: f32,
    /// Non-structural FITS keywords carried from the source file (name, value as text).
    /// Structural (NAXIS…) and DarkField-owned (BAYERPAT, ROWORDER, X/YBAYROFF, PEDESTAL) keys are excluded.
    pub keywords: Vec<(String, String)>,
}

impl Image {
    pub fn new(width: usize, height: usize, channels: usize) -> Self {
        Self { width, height, channels, data: vec![0.0; width * height * channels], cfa: None, pedestal: 0.0, keywords: vec![] }
    }
    pub fn plane(&self, c: usize) -> &[f32] {
        let n = self.width * self.height;
        &self.data[c * n..(c + 1) * n]
    }
    /// Keyword value by name (case-insensitive).
    pub fn keyword(&self, name: &str) -> Option<&str> {
        self.keywords.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    /// Channel-mean luminance plane.
    pub fn luminance(&self) -> Vec<f32> {
        let n = self.width * self.height;
        (0..n)
            .map(|i| (0..self.channels).map(|c| self.data[c * n + i]).sum::<f32>() / self.channels as f32)
            .collect()
    }
}

/// Median of finite values. NaN for empty input.
pub fn median(v: &[f32]) -> f32 {
    let mut s: Vec<f32> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if s.is_empty() {
        return f32::NAN;
    }
    let k = s.len() / 2;
    *s.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1
}

/// (median, 1.4826*MAD)
pub fn median_sigma(v: &[f32]) -> (f32, f32) {
    let med = median(v);
    let dev: Vec<f32> = v.iter().map(|x| (x - med).abs()).collect();
    (med, 1.4826 * median(&dev))
}
pub mod batch;
pub mod testdata;
pub mod color;
pub mod contrast;
pub mod cosmetic;
pub mod cr2;
pub mod debayer;
pub mod deconv;
pub mod denoise;
pub mod distortion;
pub mod drizzle;
pub mod edit;
pub mod fftreg;
pub mod fits_write;
pub mod fitstile;
pub mod geometry;
pub mod grade;
pub mod gradient;
pub mod integrate;
pub mod interp;
pub mod io;
pub mod localnorm;
pub mod mask;
pub mod mure;
pub mod narrowband;
pub mod ops;
pub mod pattern;
pub mod pixelmath;
pub mod process;
pub mod progress;
pub mod raster;
pub mod rawfmt;
pub mod runlog;
pub mod ser;
pub mod stack;
pub mod stretch;
pub mod synth;
pub mod text;
pub mod tgv;
pub mod weights_opt;
pub mod xisfcodec;
