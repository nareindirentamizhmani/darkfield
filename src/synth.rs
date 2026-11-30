//! Synthetic star fields with known truth: shared test support for registration, photometry,
//! comet, HDR, debayer and B3E suites. Deterministic (own PRNG, no `rand`), GUI-free.
//! Pixel convention: pixel (i, j) is centred on integer coordinates (i, j), as in `stack::warp`.
//! Images are `counts / full_scale`; electrons = counts * gain.
use crate::{Cfa, Image};
use rayon::prelude::*;

/// xoshiro256** (Blackman/Vigna, public domain) seeded by SplitMix64.
#[derive(Clone, Debug)]
pub struct Rng { s: [u64; 4], spare: Option<f64> }

impl Rng {
    pub fn new(seed: u64) -> Rng {
        let mut z = seed;
        let mut next = || {
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^ (x >> 31)
        };
        Rng { s: [next(), next(), next(), next()], spare: None }
    }
    pub fn next_u64(&mut self) -> u64 {
        let r = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        r
    }
    /// Uniform in [0, 1).
    pub fn uniform(&mut self) -> f64 { (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64) }
    /// Standard normal (Box-Muller, spare cached).
    pub fn normal(&mut self) -> f64 {
        if let Some(z) = self.spare.take() { return z; }
        let (u1, u2) = (1.0 - self.uniform(), self.uniform());
        let r = (-2.0 * u1.ln()).sqrt();
        self.spare = Some(r * (std::f64::consts::TAU * u2).sin());
        r * (std::f64::consts::TAU * u2).cos()
    }
    /// Poisson count; Knuth below 30, rounded normal approximation above.
    pub fn poisson(&mut self, lambda: f64) -> f64 {
        if !(lambda > 0.0) { return 0.0; }
        if lambda > 30.0 { return (lambda + lambda.sqrt() * self.normal()).round().max(0.0); }
        let (l, mut k, mut p) = ((-lambda).exp(), 0.0, 1.0);
        loop {
            p *= self.uniform();
            if p <= l { return k; }
            k += 1.0;
        }
    }
}

/// Star profile. `fwhm` in pixels; `Elliptical` is a Moffat whose major axis (FWHM `fwhm`) lies at
/// `angle_deg` from +x and whose minor axis is `axis_ratio` (0..=1] times as wide.
#[derive(Clone, Copy, Debug)]
pub enum Profile { Gaussian { fwhm: f32 }, Moffat { fwhm: f32, beta: f32 }, Elliptical { fwhm: f32, beta: f32, axis_ratio: f32, angle_deg: f32 } }

/// Truth for one star: position, total flux (electrons) and magnitude (flux = 10^(-0.4 (mag - zp))).
#[derive(Clone, Debug)]
pub struct TrueStar { pub x: f32, pub y: f32, pub flux: f32, pub mag: f32 }

#[derive(Clone, Debug)]
pub struct Field {
    pub width: usize, pub height: usize, pub channels: usize,
    pub profile: Profile, pub n_stars: usize, pub mag_range: (f32, f32), pub zero_point_mag: f32,
    /// Sky in electrons per pixel.
    pub sky: f32,
    /// (fraction of sky added across the frame, direction in degrees): sky * (1 + amp * t), t in [-0.5, 0.5].
    pub gradient: Option<(f32, f32)>,
    /// Multiplicative falloff 1 - vignette * (r / r_corner)^2 on stars and sky.
    pub vignette: f32,
    pub read_noise: f32, pub gain: f32, pub seed: u64,
    /// Electron level at which pixels clip (applied to the noisy image only; `noise_free` is not clipped).
    pub saturation: Option<f32>,
    /// Per-channel star flux multiplier (sky stays neutral).
    pub colour: Option<[f32; 3]>,
    /// Minimum star separation in pixels (0 = none; O(n^2) rejection, for isolated-star tests).
    pub min_sep: f32,
    pub full_scale: f32, pub exptime: f32,
}

impl Default for Field {
    fn default() -> Self {
        Field { width: 256, height: 256, channels: 1, profile: Profile::Gaussian { fwhm: 3.0 }, n_stars: 40, mag_range: (12.0, 17.0),
            zero_point_mag: 25.0, sky: 500.0, gradient: None, vignette: 0.0, read_noise: 5.0, gain: 1.0, seed: 1, saturation: None,
            colour: None, min_sep: 0.0, full_scale: 65535.0, exptime: 60.0 }
    }
}

/// `image` is noisy; `noise_free` is the exact expectation (same units); `stars` the truth list.
pub struct Rendered { pub image: Image, pub stars: Vec<TrueStar>, pub noise_free: Image }

/// Absolute-error ~1.5e-7 erf (Abramowitz-Stegun 7.1.26). Pixel weights are erf differences, so
/// shared edges telescope and the plane sum is exact regardless of this error.
fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let y = 1.0 - (((((1.061_405_429 * t - 1.453_152_027) * t) + 1.421_413_741) * t - 0.284_496_736) * t + 0.254_829_592) * t * (-x * x).exp();
    y.copysign(x)
}

/// Pre-computed profile constants.
struct Prof { gauss: bool, sigma: f64, alpha: f64, beta: f64, q: f64, cs: f64, sn: f64, fwhm: f64, half: f64, norm: f64, r2max: f64 }

fn prep(p: Profile) -> Option<Prof> {
    let (fwhm, beta, q, ang) = match p {
        Profile::Gaussian { fwhm } => (fwhm, 0.0, 1.0, 0.0),
        Profile::Moffat { fwhm, beta } => (fwhm, beta, 1.0, 0.0),
        Profile::Elliptical { fwhm, beta, axis_ratio, angle_deg } => (fwhm, beta, axis_ratio, angle_deg),
    };
    let moffat = !matches!(p, Profile::Gaussian { .. });
    if !(fwhm.is_finite() && fwhm > 0.0) || (moffat && !(beta.is_finite() && beta > 1.0)) || !(q > 0.0 && q <= 1.0) || !ang.is_finite() { return None; }
    let (fwhm, beta, q, a) = (fwhm as f64, beta as f64, q as f64, (ang as f64).to_radians());
    if !moffat {
        let sigma = fwhm / 2.354_820_045;
        return Some(Prof { gauss: true, sigma, alpha: 0.0, beta: 0.0, q: 1.0, cs: 1.0, sn: 0.0, fwhm, half: 5.0 * sigma + 1.0, norm: 0.0, r2max: 0.0 });
    }
    let alpha = fwhm / (2.0 * (2f64.powf(1.0 / beta) - 1.0).sqrt());
    let r = 8.0 * fwhm; // truncation radius
    let norm = (beta - 1.0) / (std::f64::consts::PI * alpha * alpha * q) / (1.0 - (1.0 + r * r / (alpha * alpha)).powf(1.0 - beta));
    Some(Prof { gauss: false, sigma: 0.0, alpha, beta, q, cs: a.cos(), sn: a.sin(), fwhm, half: r + 1.0, norm, r2max: r * r })
}

impl Prof {
    fn density(&self, dx: f64, dy: f64) -> f64 {
        let (u, v) = (dx * self.cs + dy * self.sn, -dx * self.sn + dy * self.cs);
        let r2 = u * u + v * v / (self.q * self.q);
        if r2 > self.r2max { return 0.0; }
        self.norm * (1.0 + r2 / (self.alpha * self.alpha)).powf(-self.beta)
    }
    /// Pixel-integrated value at offset (dx, dy) of the pixel centre from the star: 5x5 supersample in the core.
    fn pixel(&self, dx: f64, dy: f64) -> f64 {
        if dx * dx + dy * dy > 4.0 * self.fwhm * self.fwhm { return self.density(dx, dy); }
        let mut s = 0.0;
        for j in 0..5 { for i in 0..5 { s += self.density(dx + (i as f64 + 0.5) / 5.0 - 0.5, dy + (j as f64 + 0.5) / 5.0 - 0.5); } }
        s / 25.0
    }
}

/// Add one star to the rows [y0, y0 + buf.len()/w) of a plane.
fn splat(buf: &mut [f32], w: usize, y0: usize, s: &TrueStar, p: &Prof) {
    if !(s.x.is_finite() && s.y.is_finite() && s.flux.is_finite()) { return; }
    let rows = buf.len() / w;
    let (x, y, flux) = (s.x as f64, s.y as f64, s.flux as f64);
    let xlo = ((x - p.half).floor().max(0.0)) as usize;
    let xhi = (x + p.half).ceil().min(w as f64 - 1.0);
    let ylo = (y - p.half).floor().max(y0 as f64);
    let yhi = (y + p.half).ceil().min((y0 + rows) as f64 - 1.0);
    if xhi < xlo as f64 || yhi < ylo { return; }
    let (xhi, ylo, yhi) = (xhi as usize, ylo as usize, yhi as usize);
    if p.gauss {
        let k = 1.0 / (p.sigma * std::f64::consts::SQRT_2);
        let wt = |i: usize, c: f64| 0.5 * (erf((i as f64 + 0.5 - c) * k) - erf((i as f64 - 0.5 - c) * k));
        let wx: Vec<f64> = (xlo..=xhi).map(|i| wt(i, x)).collect();
        for j in ylo..=yhi {
            let wy = wt(j, y);
            let row = &mut buf[(j - y0) * w..(j - y0 + 1) * w];
            for (i, wxi) in (xlo..=xhi).zip(&wx) { row[i] += (flux * wxi * wy) as f32; }
        }
    } else {
        for j in ylo..=yhi {
            let row = &mut buf[(j - y0) * w..(j - y0 + 1) * w];
            for i in xlo..=xhi { row[i] += (flux * p.pixel(i as f64 - x, j as f64 - y)) as f32; }
        }
    }
}

/// Noise-free, pixel-integrated render of `stars` (flux in whatever unit the caller uses; the plane sums
/// to the total flux of in-frame stars). Single channel, no keywords. An invalid profile (fwhm <= 0,
/// beta <= 1, axis_ratio outside (0,1]) or zero size gives an all-zero image. Parallel over 32-row bands.
pub fn render_stars(w: usize, h: usize, stars: &[TrueStar], p: Profile) -> Image {
    let mut img = Image::new(w, h, 1);
    let Some(pr) = prep(p) else { return img };
    if w == 0 || h == 0 { return img; }
    const BAND: usize = 32;
    img.data.par_chunks_mut(w * BAND).enumerate().for_each(|(b, buf)| {
        let y0 = b * BAND;
        let y1 = y0 + buf.len() / w;
        for s in stars {
            if s.y.is_finite() && (s.y as f64 + pr.half) >= y0 as f64 && (s.y as f64 - pr.half) <= y1 as f64 { splat(buf, w, y0, s, &pr); }
        }
    });
    img
}

fn set_kw(img: &mut Image, k: &str, v: String) {
    img.keywords.retain(|(n, _)| !n.eq_ignore_ascii_case(k));
    img.keywords.push((k.into(), v));
}

/// Seconds-resolution ISO-8601 from a Julian date (Hinnant civil-from-days).
fn jd_to_iso(jd: f64) -> String {
    let secs = ((jd - 2_440_587.5) * 86400.0).round() as i64;
    let (days, sod) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", sod / 3600, sod / 60 % 60, sod % 60)
}

fn check(f: &Field) -> Result<(), String> {
    if f.width == 0 || f.height == 0 || f.channels == 0 { return Err("synth: empty field".into()); }
    if !(f.gain > 0.0 && f.full_scale > 0.0) || !f.gain.is_finite() || !f.full_scale.is_finite() { return Err("synth: gain and full_scale must be positive".into()); }
    if !(f.read_noise >= 0.0 && f.sky >= 0.0 && f.sky.is_finite() && f.read_noise.is_finite()) { return Err("synth: sky and read_noise must be finite and >= 0".into()); }
    if prep(f.profile).is_none() { return Err("synth: invalid profile".into()); }
    if !(f.mag_range.0.is_finite() && f.mag_range.1.is_finite() && f.mag_range.0 <= f.mag_range.1) { return Err("synth: bad mag_range".into()); }
    Ok(())
}

/// Draw the star list: uniform positions, magnitudes with a 0.4/mag power-law luminosity function
/// (design choice: brighter stars rarer), optional minimum separation.
fn draw_stars(f: &Field, rng: &mut Rng) -> Vec<TrueStar> {
    let (a, b) = (10f64.powf(0.4 * f.mag_range.0 as f64), 10f64.powf(0.4 * f.mag_range.1 as f64));
    let mut v: Vec<TrueStar> = Vec::with_capacity(f.n_stars);
    for _ in 0..f.n_stars {
        for _try in 0..50 {
            let (x, y) = (rng.uniform() as f32 * f.width as f32 - 0.5, rng.uniform() as f32 * f.height as f32 - 0.5);
            let mag = ((a + rng.uniform() * (b - a)).log10() / 0.4) as f32;
            if f.min_sep > 0.0 && v.iter().any(|s| (s.x - x).hypot(s.y - y) < f.min_sep) { continue; }
            v.push(TrueStar { x, y, flux: 10f32.powf(-0.4 * (mag - f.zero_point_mag)), mag });
            break;
        }
    }
    v
}

/// Expected (noise-free) image in normalised units: stars + sky, gradient and vignette applied.
fn build(f: &Field, stars: &[TrueStar]) -> Image {
    let (w, h) = (f.width, f.height);
    let mono = render_stars(w, h, stars, f.profile);
    let mut img = Image::new(w, h, f.channels);
    let (cx, cy) = ((w as f32 - 1.0) / 2.0, (h as f32 - 1.0) / 2.0);
    let r2max = (cx * cx + cy * cy).max(1e-6);
    let grad = f.gradient.map(|(amp, ang)| { let a = ang.to_radians(); (amp, a.cos(), a.sin(), w as f32 * a.cos().abs() + h as f32 * a.sin().abs()) });
    let k = 1.0 / (f.gain * f.full_scale);
    img.data.par_chunks_mut(w).enumerate().for_each(|(row, line)| {
        let (c, y) = (row / h, row % h);
        let col = f.colour.map_or(1.0, |m| m[c.min(2)]);
        for (x, o) in line.iter_mut().enumerate() {
            let (dx, dy) = (x as f32 - cx, y as f32 - cy);
            let sky = f.sky * grad.map_or(1.0, |(amp, cs, sn, span)| 1.0 + amp * (dx * cs + dy * sn) / span.max(1e-6));
            let vig = (1.0 - f.vignette * (dx * dx + dy * dy) / r2max).max(0.0);
            *o = (mono.data[y * w + x] * col + sky) * vig * k;
        }
    });
    set_kw(&mut img, "EXPTIME", f.exptime.to_string());
    set_kw(&mut img, "GAIN", f.gain.to_string());
    img
}

/// Poisson + read noise on a normalised image: e = v * full_scale * gain, noisy e = Poisson(e) + N(0, read),
/// back to v. Row-parallel with per-row seeds, so the result is deterministic for a seed. NaN passes through.
pub fn add_noise(img: &mut Image, gain: f32, read: f32, full_scale: f32, rng: &mut Rng) {
    if img.width == 0 || !(gain > 0.0 && full_scale > 0.0) { return; }
    let base = rng.next_u64();
    let (g, fs, rd) = (gain as f64, full_scale as f64, read as f64);
    img.data.par_chunks_mut(img.width).enumerate().for_each(|(row, line)| {
        let mut r = Rng::new(base ^ (row as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        for v in line {
            if !v.is_finite() { continue; }
            let e = (*v as f64 * fs * g).max(0.0);
            *v = ((r.poisson(e) + rd * r.normal()) / (g * fs)) as f32;
        }
    });
}

/// Truth: `stars` (positions, electron flux, mag) and `noise_free` (the exact expectation). `image` has
/// noise, `saturation` and a hard clip at 1.0 applied; keywords EXPTIME and GAIN are set.
pub fn render(f: &Field) -> Result<Rendered, String> {
    check(f)?;
    let mut rng = Rng::new(f.seed);
    let stars = draw_stars(f, &mut rng);
    let noise_free = build(f, &stars);
    let image = finish(f, &noise_free, &mut rng);
    Ok(Rendered { image, stars, noise_free })
}

fn finish(f: &Field, nf: &Image, rng: &mut Rng) -> Image {
    let mut img = nf.clone();
    add_noise(&mut img, f.gain, f.read_noise, f.full_scale, rng);
    let cap = f.saturation.map_or(1.0, |s| (s / (f.gain * f.full_scale)).min(1.0));
    img.data.iter_mut().for_each(|v| if *v > cap { *v = cap });
    img
}

/// Truth for registration: frame point p maps to frame-0 point `scale * R(rot) (p - c) + c + (dx, dy)`,
/// c = ((w-1)/2, (h-1)/2). R is the standard rotation (x' = x cos - y sin), as in `stack::Transform`.
#[derive(Clone, Copy, Debug)]
pub struct Shift { pub dx: f64, pub dy: f64, pub rot_deg: f64, pub scale: f64 }

/// `n` frames of the same star list (frame 0 = reference, zero shift), each translated by up to
/// `max_shift` px (and rotated by up to 2 degrees if `rot`) and independently noised. Sky, gradient and
/// vignette stay detector-fixed. DATE-OBS advances 60 s per frame.
pub fn dithered_sequence(base: &Field, n: usize, max_shift: f32, rot: bool, seed: u64) -> (Vec<Image>, Vec<Shift>) {
    if check(base).is_err() || n == 0 { return (vec![], vec![]); }
    let mut rng = Rng::new(base.seed);
    let stars = draw_stars(base, &mut rng);
    let mut r = Rng::new(seed);
    let (cx, cy) = ((base.width as f64 - 1.0) / 2.0, (base.height as f64 - 1.0) / 2.0);
    let (mut imgs, mut shifts) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for k in 0..n {
        let s = if k == 0 { Shift { dx: 0.0, dy: 0.0, rot_deg: 0.0, scale: 1.0 } } else {
            let m = max_shift as f64;
            Shift { dx: (r.uniform() * 2.0 - 1.0) * m, dy: (r.uniform() * 2.0 - 1.0) * m, rot_deg: if rot { (r.uniform() * 2.0 - 1.0) * 2.0 } else { 0.0 }, scale: 1.0 }
        };
        let (c, sn) = ((-s.rot_deg).to_radians().cos(), (-s.rot_deg).to_radians().sin());
        // invert: p_k = R(-rot) (p0 - c - d) / scale + c
        let moved: Vec<TrueStar> = stars.iter().map(|t| {
            let (u, v) = (t.x as f64 - cx - s.dx, t.y as f64 - cy - s.dy);
            TrueStar { x: ((c * u - sn * v) / s.scale + cx) as f32, y: ((sn * u + c * v) / s.scale + cy) as f32, ..t.clone() }
        }).collect();
        let nf = build(base, &moved);
        let mut img = finish(base, &nf, &mut Rng::new(base.seed ^ (k as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03)));
        set_kw(&mut img, "DATE-OBS", jd_to_iso(2_460_000.5 + k as f64 * 60.0 / 86400.0));
        imgs.push(img);
        shifts.push(s);
    }
    (imgs, shifts)
}

/// Hot pixels (set to 1.0), cold pixels (0.0), and full hot rows (1.0), all channels. Returns the image and
/// the (x, y) of every defective pixel, hot-row pixels included, sorted and de-duplicated.
pub fn with_defects(img: &Image, hot: usize, cold: usize, hot_rows: &[usize], seed: u64) -> (Image, Vec<(usize, usize)>) {
    let mut out = img.clone();
    let (w, h) = (img.width, img.height);
    if w == 0 || h == 0 { return (out, vec![]); }
    let mut rng = Rng::new(seed);
    let mut list = vec![];
    let mut put = |out: &mut Image, x: usize, y: usize, v: f32| {
        for c in 0..out.channels { out.data[c * w * h + y * w + x] = v; }
        list.push((x, y));
    };
    for &y in hot_rows.iter().filter(|&&y| y < h) { for x in 0..w { put(&mut out, x, y, 1.0); } }
    for (n, v) in [(hot, 1.0), (cold, 0.0)] {
        for _ in 0..n.min(w * h) {
            let (x, y) = ((rng.uniform() * w as f64) as usize % w, (rng.uniform() * h as f64) as usize % h);
            put(&mut out, x, y, v);
        }
    }
    list.sort_unstable();
    list.dedup();
    (out, list)
}

/// Comet truth: nucleus path (first to last frame, linear), coma FWHM (px), tail length (px) and direction
/// (degrees from +x toward +y). `peak` is the nucleus brightness in normalised image units; the tail starts at 30% of it.
pub struct Comet { pub path: ((f32, f32), (f32, f32)), pub coma_fwhm: f32, pub tail_len: f32, pub tail_angle: f32, pub peak: f32 }

/// `n` frames of the base star field (fixed on the sky, same stars each frame) with a moving comet added
/// before noise. Returns images (DATE-OBS = t0 + i dt), the true nucleus position per frame and the JD per frame.
pub fn comet_sequence(base: &Field, c: &Comet, n: usize, t0_jd: f64, dt_s: f64) -> (Vec<Image>, Vec<(f32, f32)>, Vec<f64>) {
    if check(base).is_err() || n == 0 { return (vec![], vec![], vec![]); }
    let mut rng = Rng::new(base.seed);
    let stars = draw_stars(base, &mut rng);
    let sky = build(base, &stars);
    let (w, h) = (base.width, base.height);
    let sg = (c.coma_fwhm.max(0.1) / 2.354_82) as f64;
    let (ta, tl) = ((c.tail_angle as f64).to_radians(), c.tail_len.max(0.0) as f64);
    let (tx, ty) = (ta.cos(), ta.sin());
    let (mut imgs, mut pos, mut jds) = (vec![], vec![], vec![]);
    for k in 0..n {
        let f = if n > 1 { k as f32 / (n - 1) as f32 } else { 0.0 };
        let (nx, ny) = (c.path.0.0 + (c.path.1.0 - c.path.0.0) * f, c.path.0.1 + (c.path.1.1 - c.path.0.1) * f);
        let mut nf = sky.clone();
        let reach = (tl + 5.0 * sg) as f32 + 2.0;
        let (x0, x1) = ((nx - reach).floor().max(0.0) as usize, ((nx + reach).ceil().max(0.0) as usize).min(w - 1));
        let (y0, y1) = ((ny - reach).floor().max(0.0) as usize, ((ny + reach).ceil().max(0.0) as usize).min(h - 1));
        for y in y0..=y1 { for x in x0..=x1 {
            let (dx, dy) = (x as f64 - nx as f64, y as f64 - ny as f64);
            let mut v = c.peak as f64 * (-(dx * dx + dy * dy) / (2.0 * sg * sg)).exp();
            let (t, off) = (dx * tx + dy * ty, -dx * ty + dy * tx); // along / across the tail
            if t > 0.0 && t < tl {
                let wd = sg * (1.0 + 2.0 * t / tl);
                v += 0.3 * c.peak as f64 * (-3.0 * t / tl).exp() * (-(off * off) / (2.0 * wd * wd)).exp();
            }
            for ch in 0..nf.channels { nf.data[ch * w * h + y * w + x] += v as f32; }
        } }
        let jd = t0_jd + k as f64 * dt_s / 86400.0;
        let mut img = finish(base, &nf, &mut Rng::new(base.seed ^ (k as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03)));
        set_kw(&mut img, "DATE-OBS", jd_to_iso(jd));
        imgs.push(img);
        pos.push((nx, ny));
        jds.push(jd);
    }
    (imgs, pos, jds)
}

/// Add a straight satellite trail from `p0` to `p1` (Gaussian cross-section, FWHM `width` px, additive
/// `peak` in normalised units, all channels). The input is not modified.
pub fn with_trail(img: &Image, p0: (f32, f32), p1: (f32, f32), width: f32, peak: f32) -> Image {
    let mut out = img.clone();
    let (w, h) = (img.width, img.height);
    if w == 0 || h == 0 || !(width > 0.0) { return out; }
    let sg = width as f64 / 2.354_82;
    let (ax, ay, bx, by) = (p0.0 as f64, p0.1 as f64, p1.0 as f64, p1.1 as f64);
    let (ex, ey) = (bx - ax, by - ay);
    let len2 = (ex * ex + ey * ey).max(1e-12);
    let m = 5.0 * sg + 1.0;
    let (x0, x1) = ((ax.min(bx) - m).floor().max(0.0) as usize, ((ax.max(bx) + m).ceil().max(0.0) as usize).min(w - 1));
    let (y0, y1) = ((ay.min(by) - m).floor().max(0.0) as usize, ((ay.max(by) + m).ceil().max(0.0) as usize).min(h - 1));
    for y in y0..=y1 { for x in x0..=x1 {
        let t = (((x as f64 - ax) * ex + (y as f64 - ay) * ey) / len2).clamp(0.0, 1.0);
        let d2 = (x as f64 - ax - t * ex).powi(2) + (y as f64 - ay - t * ey).powi(2);
        let v = (peak as f64 * (-d2 / (2.0 * sg * sg)).exp()) as f32;
        for c in 0..out.channels { out.data[c * w * h + y * w + x] += v; }
    } }
    out
}

/// Truth: the third image, the linear noise-free scene scaled so its maximum is `scene_peak` (> 1 means
/// beyond one frame's range). Long = truth (clipped at 1.0, noised), short = truth / `ratio` (the exposure
/// ratio; noised, so lower SNR). Pick `scene_peak / ratio < 1` for an unsaturated short frame.
/// EXPTIME: short 1, long `ratio`.
pub fn hdr_pair(scene_peak: f32, ratio: f32, base: &Field) -> (Image, Image, Image) {
    let empty = || Image::new(base.width, base.height, base.channels.max(1));
    if check(base).is_err() || !(scene_peak > 0.0 && ratio > 0.0) { return (empty(), empty(), empty()); }
    let mut rng = Rng::new(base.seed);
    let stars = draw_stars(base, &mut rng);
    let mut truth = build(base, &stars);
    let mx = truth.data.iter().cloned().fold(0.0f32, f32::max).max(1e-12);
    truth.data.iter_mut().for_each(|v| *v *= scene_peak / mx);
    let noisy = |scale: f32, rng: &mut Rng, exp: f32| {
        let mut i = truth.clone();
        i.data.iter_mut().for_each(|v| *v *= scale);
        add_noise(&mut i, base.gain, base.read_noise, base.full_scale, rng);
        i.data.iter_mut().for_each(|v| *v = v.min(1.0));
        set_kw(&mut i, "EXPTIME", exp.to_string());
        i
    };
    let long = noisy(1.0, &mut rng, ratio);
    let short = noisy(1.0 / ratio, &mut rng, 1.0);
    (short, long, truth)
}

/// Single-channel mosaic of an RGB image, CFA set. `pattern` is a 2x2 string such as "RGGB"; an invalid
/// pattern falls back to RGGB (ponytail: silent fallback, signature fixed by RECONCILE). Non-3-channel
/// input uses channel 0 for every site. Keywords carried.
pub fn bayer_mosaic(rgb: &Image, pattern: &str) -> Image {
    let cfa = Cfa::bayer(pattern).unwrap_or_else(|_| Cfa::bayer("RGGB").unwrap());
    let (w, h) = (rgb.width, rgb.height);
    let mut out = Image::new(w, h, 1);
    out.keywords = rgb.keywords.clone();
    out.pedestal = rgb.pedestal;
    for y in 0..h { for x in 0..w {
        let c = match cfa.at(x, y) { b'R' => 0, b'G' => 1, b'B' => 2, _ => 0 };
        let c = if rgb.channels == 3 { c } else { 0 };
        out.data[y * w + x] = rgb.data[c * w * h + y * w + x];
    } }
    out.cfa = Some(cfa);
    out
}

fn planck(l_nm: f64, t: f64) -> f64 {
    let l = l_nm * 1e-9;
    1.0 / (l.powi(5) * ((1.438_777e-2 / (l * t)).exp() - 1.0))
}

/// Two bands of the same stars, one per entry of `temp_k`, laid out on a grid (3 px FWHM Gaussians, no
/// noise, no sky). Star i's flux in each band is proportional to Planck spectral radiance (per unit
/// wavelength) at that band's wavelength; each band is then scaled so its stars' total flux is 0.5 (normalised
/// units), so ratios between stars in one band, divided between bands, equal the Planck ratio exactly:
/// (F1_i / F1_j) / (F2_i / F2_j) = (B(l1,Ti)/B(l1,Tj)) / (B(l2,Ti)/B(l2,Tj)). Positions: `grid_positions`.
pub fn blackbody_pair(w: usize, h: usize, temp_k: &[f32], l1_nm: f32, l2_nm: f32) -> (Image, Image) {
    let n = temp_k.len();
    if n == 0 || w == 0 || h == 0 || temp_k.iter().any(|t| !(*t > 0.0)) || !(l1_nm > 0.0 && l2_nm > 0.0) { return (Image::new(w, h, 1), Image::new(w, h, 1)); }
    let pos = grid_positions(w, h, n);
    let band = |l: f32| {
        let f: Vec<f64> = temp_k.iter().map(|&t| planck(l as f64, t as f64)).collect();
        let tot: f64 = f.iter().sum();
        let stars: Vec<TrueStar> = f.iter().zip(&pos).map(|(f, &(x, y))| TrueStar { x, y, flux: (0.5 * f / tot) as f32, mag: 0.0 }).collect();
        render_stars(w, h, &stars, Profile::Gaussian { fwhm: 3.0 })
    };
    (band(l1_nm), band(l2_nm))
}

/// Star positions used by `blackbody_pair`: row-major cells of an ceil(sqrt(n))-wide grid, cell centres.
pub fn grid_positions(w: usize, h: usize, n: usize) -> Vec<(f32, f32)> {
    let cols = (n as f64).sqrt().ceil().max(1.0) as usize;
    let rows = n.div_ceil(cols).max(1);
    (0..n).map(|i| (((i % cols) as f32 + 0.5) * w as f32 / cols as f32 - 0.5, ((i / cols) as f32 + 0.5) * h as f32 / rows as f32 - 0.5)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet(w: usize, h: usize, n: usize) -> Field { Field { width: w, height: h, n_stars: n, sky: 0.0, read_noise: 0.0, ..Field::default() } }

    fn centroid(img: &Image, cx: usize, cy: usize, r: usize, bg: f32) -> (f64, f64) {
        let (mut s, mut sx, mut sy) = (0.0, 0.0, 0.0);
        for y in cy - r..=cy + r { for x in cx - r..=cx + r {
            let v = (img.data[y * img.width + x] - bg) as f64;
            s += v; sx += v * x as f64; sy += v * y as f64;
        } }
        (sx / s, sy / s)
    }

    #[test]
    fn rng_deterministic_and_seed_sensitive() {
        let (mut a, mut b, mut c) = (Rng::new(7), Rng::new(7), Rng::new(8));
        let (x, y, z) = (a.next_u64(), b.next_u64(), c.next_u64());
        assert_eq!(x, y);
        assert_ne!(x, z);
    }

    #[test]
    fn rng_normal_mean_var() {
        let mut r = Rng::new(3);
        let v: Vec<f64> = (0..200_000).map(|_| r.normal()).collect();
        let m = v.iter().sum::<f64>() / v.len() as f64;
        let var = v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64;
        assert!(m.abs() < 0.01 && (var - 1.0).abs() < 0.02, "{m} {var}");
        let p: f64 = (0..100_000).map(|_| r.poisson(4.0)).sum::<f64>() / 100_000.0;
        assert!((p - 4.0).abs() < 0.05, "{p}");
    }

    #[test]
    fn gaussian_integral_equals_flux() {
        let s = [TrueStar { x: 40.3, y: 35.7, flux: 12345.0, mag: 0.0 }];
        let img = render_stars(80, 70, &s, Profile::Gaussian { fwhm: 3.2 });
        let sum: f64 = img.data.iter().map(|&v| v as f64).sum();
        assert!((sum / 12345.0 - 1.0).abs() < 1e-4, "{sum}");
    }

    #[test]
    fn moffat_integral_within_0_5pct_with_truncation() {
        let s = [TrueStar { x: 100.3, y: 98.7, flux: 1000.0, mag: 0.0 }];
        for p in [Profile::Moffat { fwhm: 3.0, beta: 2.5 }, Profile::Elliptical { fwhm: 3.5, beta: 3.0, axis_ratio: 0.7, angle_deg: 30.0 }] {
            let sum: f64 = render_stars(200, 200, &s, p).data.iter().map(|&v| v as f64).sum();
            assert!((sum / 1000.0 - 1.0).abs() < 0.005, "{p:?} {sum}");
        }
    }

    #[test]
    fn centroid_matches_truth() {
        for (x, y) in [(20.3, 17.7), (20.5, 20.0), (19.85, 21.25)] {
            for p in [Profile::Gaussian { fwhm: 3.0 }, Profile::Moffat { fwhm: 3.0, beta: 2.5 }] {
                let img = render_stars(41, 41, &[TrueStar { x, y, flux: 1e4, mag: 0.0 }], p);
                let (cx, cy) = centroid(&img, 20, 20, 20, 0.0);
                assert!((cx - x as f64).abs() < 0.02 && (cy - y as f64).abs() < 0.02, "{p:?} {cx} {cy}");
            }
        }
    }

    #[test]
    fn noise_matches_model() {
        let f = Field { width: 316, height: 316, n_stars: 0, sky: 1000.0, read_noise: 5.0, ..Field::default() };
        let r = render(&f).unwrap();
        let v: Vec<f64> = r.image.data.iter().map(|&x| x as f64 * 65535.0).collect();
        let m = v.iter().sum::<f64>() / v.len() as f64;
        let var = v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64;
        assert!((m - 1000.0).abs() < 1.0, "{m}");
        assert!((var / 1025.0 - 1.0).abs() < 0.05, "{var}"); // Poisson 1000 + read 5^2
    }

    #[test]
    fn sequence_truth_roundtrip() {
        let base = (1..).map(|seed| Field { width: 160, height: 160, n_stars: 1, mag_range: (12.0, 12.1), sky: 200.0, read_noise: 2.0, seed, ..Field::default() })
            .find(|f| { let s = &render(f).unwrap().stars[0]; (50.0..110.0).contains(&s.x) && (50.0..110.0).contains(&s.y) }).unwrap();
        let (imgs, sh) = dithered_sequence(&base, 4, 6.0, true, 5);
        assert_eq!((imgs.len(), sh.len()), (4, 4));
        let r0 = &imgs[0];
        let t = &render(&base).unwrap().stars[0];
        let (sx, sy) = (t.x.round() as usize, t.y.round() as usize);
        let c0 = centroid(r0, sx, sy, 9, 200.0 / 65535.0);
        for k in 1..4 {
            let s = sh[k];
            let (a, b) = (s.rot_deg.to_radians().cos() * s.scale, s.rot_deg.to_radians().sin() * s.scale);
            let (cx, cy) = (79.5, 79.5);
            let t = crate::stack::Transform { h: [a, -b, cx + s.dx - a * cx + b * cy, b, a, cy + s.dy - b * cx - a * cy, 0.0, 0.0, 1.0] };
            let w = crate::stack::warp(&imgs[k], &t, crate::stack::Interp::Bicubic);
            let c = centroid(&w, sx, sy, 9, 200.0 / 65535.0);
            assert!((c.0 - c0.0).abs() < 0.05 && (c.1 - c0.1).abs() < 0.05, "frame {k}: {c:?} vs {c0:?}");
        }
    }

    #[test]
    fn comet_sequence_has_dateobs_and_truth_track() {
        let base = Field { width: 128, height: 96, n_stars: 0, sky: 100.0, read_noise: 1.0, ..Field::default() };
        let c = Comet { path: ((30.0, 40.0), (90.0, 55.0)), coma_fwhm: 5.0, tail_len: 25.0, tail_angle: 0.0, peak: 0.3 };
        let (imgs, pos, jd) = comet_sequence(&base, &c, 5, 2_460_000.5, 30.0);
        assert_eq!((imgs.len(), pos.len(), jd.len()), (5, 5, 5));
        assert!(imgs[0].keyword("DATE-OBS").unwrap().starts_with("2023-02-25T00:00:00"), "{:?}", imgs[0].keyword("DATE-OBS"));
        assert!(imgs[2].keyword("DATE-OBS").unwrap().starts_with("2023-02-25T00:01:00"));
        assert_eq!(pos[4], (90.0, 55.0));
        for (im, &(x, y)) in imgs.iter().zip(&pos) {
            let (i, _) = im.data.iter().enumerate().fold((0, f32::MIN), |a, (i, &v)| if v > a.1 { (i, v) } else { a });
            assert!(((i % 128) as f32 - x).abs() <= 1.5 && ((i / 128) as f32 - y).abs() <= 1.5, "peak {} {} vs {x} {y}", i % 128, i / 128);
        }
        // tail extends along +x
        let im = &imgs[0];
        assert!(im.data[40 * 128 + 45] > im.data[40 * 128 + 15]);
    }

    #[test]
    fn hdr_pair_long_clips_at_one_and_short_does_not() {
        let base = Field { n_stars: 20, sky: 100.0, ..Field::default() };
        let (short, long, truth) = hdr_pair(8.0, 16.0, &base);
        let mx = |i: &Image| i.data.iter().cloned().fold(f32::MIN, f32::max);
        assert_eq!(mx(&long), 1.0);
        assert!(mx(&short) < 1.0 && mx(&short) > 0.3);
        assert!((mx(&truth) - 8.0).abs() < 1e-4);
    }

    #[test]
    fn bayer_mosaic_roundtrips_through_debayer_within_noise() {
        let mut rgb = Image::new(32, 32, 3);
        for (c, v) in [0.2f32, 0.5, 0.8].iter().enumerate() { rgb.data[c * 1024..(c + 1) * 1024].fill(*v); }
        for pat in ["RGGB", "BGGR", "GRBG", "GBRG"] {
            let m = bayer_mosaic(&rgb, pat);
            assert_eq!(m.cfa.as_ref().unwrap().pattern, pat);
            let d = crate::process::debayer(&m, m.cfa.as_ref().unwrap()).unwrap();
            for c in 0..3 { assert!((d.data[c * 1024 + 16 * 32 + 16] - [0.2, 0.5, 0.8][c]).abs() < 1e-6, "{pat} ch{c}"); }
        }
        assert_eq!(bayer_mosaic(&rgb, "RGGB").data[0], 0.2); // R at (0,0)
    }

    #[test]
    fn blackbody_pair_ratio_matches_planck() {
        let (a, b) = blackbody_pair(64, 64, &[3500.0, 6000.0, 9000.0], 450.0, 650.0);
        let pos = grid_positions(64, 64, 3);
        let sum = |im: &Image, i: usize| -> f64 {
            let (cx, cy) = (pos[i].0.round() as usize, pos[i].1.round() as usize);
            (cy - 6..=cy + 6).flat_map(|y| (cx - 6..=cx + 6).map(move |x| (x, y))).map(|(x, y)| im.data[y * 64 + x] as f64).sum()
        };
        let (r_hot, r_cool) = (sum(&a, 2) / sum(&b, 2), sum(&a, 0) / sum(&b, 0));
        let want = (planck(450.0, 9000.0) / planck(650.0, 9000.0)) / (planck(450.0, 3500.0) / planck(650.0, 3500.0));
        assert!(((r_hot / r_cool) / want - 1.0).abs() < 0.01, "{} vs {want}", r_hot / r_cool);
        assert!(r_hot > r_cool); // hotter = bluer
    }

    #[test]
    fn defects_listed_match_image() {
        let mut flat = Image::new(40, 30, 2);
        flat.data.fill(0.4);
        let (out, list) = with_defects(&flat, 5, 3, &[7], 9);
        for c in 0..2 { for y in 0..30 { for x in 0..40 {
            let v = out.data[c * 1200 + y * 40 + x];
            assert_eq!(v != 0.4, list.binary_search(&(x, y)).is_ok(), "({x},{y})");
        } } }
        assert!(list.len() >= 40);
    }

    #[test]
    fn trail_adds_light_along_segment_only() {
        let img = Image::new(64, 64, 1);
        let t = with_trail(&img, (5.0, 5.0), (60.0, 50.0), 3.0, 0.5);
        assert!(t.data[27 * 64 + 32] > 0.45 && t.data[60 * 64 + 5] == 0.0 && img.data[27 * 64 + 32] == 0.0);
    }

    #[test]
    fn same_seed_same_pixels() {
        let f = Field { colour: Some([1.0, 0.8, 0.6]), channels: 3, gradient: Some((0.2, 30.0)), vignette: 0.3, ..Field::default() };
        let (a, b) = (render(&f).unwrap(), render(&f).unwrap());
        assert_eq!(a.image.data, b.image.data);
        assert_eq!(a.stars.len(), 40);
        assert_ne!(a.image.data, render(&Field { seed: 2, ..f }).unwrap().image.data);
    }

    #[test]
    fn degenerate_sizes_and_profiles() {
        assert!(render(&Field { width: 0, ..Field::default() }).is_err());
        assert!(render(&Field { channels: 0, ..Field::default() }).is_err());
        assert!(render(&Field { profile: Profile::Moffat { fwhm: 3.0, beta: 0.5 }, ..Field::default() }).is_err());
        assert!(render(&Field { width: 1, height: 1, ..Field::default() }).is_ok());
        assert_eq!(render_stars(0, 0, &[], Profile::Gaussian { fwhm: 2.0 }).data.len(), 0);
        let nan = TrueStar { x: f32::NAN, y: 1.0, flux: 1.0, mag: 0.0 };
        assert!(render_stars(8, 8, &[nan], Profile::Gaussian { fwhm: 2.0 }).data.iter().all(|v| *v == 0.0));
        assert!(dithered_sequence(&Field { width: 0, ..Field::default() }, 3, 1.0, false, 1).0.is_empty());
        assert!(hdr_pair(2.0, 4.0, &Field { height: 0, ..Field::default() }).0.data.is_empty());
        assert!(with_defects(&Image::new(0, 0, 1), 3, 3, &[1], 1).1.is_empty());
    }

    #[test]
    fn min_sep_and_saturation() {
        let f = Field { n_stars: 30, min_sep: 20.0, ..Field::default() };
        let r = render(&f).unwrap();
        for (i, a) in r.stars.iter().enumerate() { for b in &r.stars[..i] { assert!((a.x - b.x).hypot(a.y - b.y) >= 20.0); } }
        let s = render(&Field { saturation: Some(3000.0), n_stars: 10, mag_range: (10.0, 11.0), ..Field::default() }).unwrap();
        let cap = 3000.0 / 65535.0;
        assert!(s.image.data.iter().all(|&v| v <= cap + 1e-9) && s.image.data.iter().any(|&v| v == cap));
        let _ = quiet(8, 8, 1);
    }

    #[test]
    #[ignore]
    fn render_4k_3000_stars_under_1s() {
        let f = Field { width: 4096, height: 4096, n_stars: 3000, profile: Profile::Moffat { fwhm: 3.0, beta: 2.5 }, ..Field::default() };
        let t = std::time::Instant::now();
        let r = render(&f).unwrap();
        let e = t.elapsed().as_secs_f32();
        assert_eq!(r.stars.len(), 3000);
        assert!(e < 1.0, "{e}s");
    }
}
