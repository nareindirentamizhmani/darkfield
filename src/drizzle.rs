//! DrizzleIntegration (DrizzleIntegration doc + Fruchter & Hook 2002, PASP 114:144; SPEC "Drizzle integration").
//! Each input pixel is shrunk to a drop (side `drop_shrink`, input pixels), mapped to the reference grid, scaled by
//! `scale`, and its normalised value spread over the output pixels it covers with weight a·w (doc eq. 3/4):
//! I = Σ d·a·w / Σ a·w. CFA drizzle sends each mosaic pixel only to its own colour channel (doc §Bayer drizzle).
//! Streaming: one input frame at a time; the accumulator holds two f32 planes per output channel.
use crate::Image;
use rayon::prelude::*;

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kernel { #[default] Square, Circular, Gaussian, VarShape(f32 /* k ∈ {1,1.5,3,4,5,6} */) }

#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    /// Output pixels per reference pixel (doc default 2).
    pub scale: f64,
    /// Drop side in input pixels, (0, 1] (doc default 0.9).
    pub drop_shrink: f64,
    pub kernel: Kernel,
    /// Sub-pixel grid for the Circular/Gaussian/VarShape integrals (doc default 16).
    pub grid_size: usize,
    /// Fast drizzle (design after the DrizzlePac `turbo` kernel; doc: on by default in WBPP/FBPP).
    pub fast: bool,
    /// CFA drizzle when the frame carries a Cfa (PixInsight enableCFA default false; the batch sets it for OSC).
    pub cfa: bool,
    /// (k_low, k_high): driz_cr-style rejection against the integrated master (design; mirrors integrate's 4/3).
    pub reject: Option<(f32, f32)>,
    /// Clamp to [0, 1] instead of rescaling an out-of-range result (doc default: rescale).
    pub truncate: bool,
    /// x0, y0, x1, y1 (exclusive) in reference input pixels (doc: the ROI refers to the input image).
    pub roi: Option<[usize; 4]>,
}

impl Default for Params {
    fn default() -> Self {
        Self { scale: 2.0, drop_shrink: 0.9, kernel: Kernel::Square, grid_size: 16, fast: true, cfa: true, reject: Some((4.0, 3.0)), truncate: false, roi: None }
    }
}

/// One input frame: calibrated data BEFORE any interpolation (mosaic for OSC), its geometric mapping
/// input-pixel → reference-pixel (f64; pixel centres at integer coords, same as stack::warp),
/// global weight, and per-output-channel normalisation x' = (x·pre_scale − off)·fac + add.
pub struct Frame<'a> {
    pub data: &'a Image,
    pub map: &'a (dyn Fn(f64, f64) -> (f64, f64) + Sync),
    pub weight: f32,
    /// Multiplied into the raw sample BEFORE `norm` (batch: 1/transparency scale). 1.0 otherwise.
    pub pre_scale: f32,
    pub norm: Vec<(f32, f32, f32)>,
}

/// Rows per parallel output band: each band is a disjoint chunk, summed in a fixed order (deterministic).
const BAND: usize = 64;

pub struct Accumulator {
    p: Params,
    ref_w: usize,
    ref_h: usize,
    ch: usize,
    ow: usize,
    oh: usize,
    ox0: f64,
    oy0: f64,
    /// Row-interleaved planes: index (y·ch + c)·ow + x, so a band of output rows is one contiguous chunk.
    sum: Vec<f32>,
    wsum: Vec<f32>,
    frames: usize,
}

pub struct Output { pub image: Image, pub weight: Image /* [0,1] per channel */ }

fn out_rect(ref_w: usize, ref_h: usize, p: &Params) -> (usize, usize, usize, usize) {
    let s = p.scale;
    let [x0, y0, x1, y1] = p.roi.unwrap_or([0, 0, ref_w, ref_h]);
    let (ax, ay) = ((s * x0 as f64).floor() as usize, (s * y0 as f64).floor() as usize);
    let (bx, by) = ((s * x1 as f64).ceil() as usize, (s * y1 as f64).ceil() as usize);
    (ax, ay, bx.saturating_sub(ax), by.saturating_sub(ay))
}

/// Bytes the accumulator needs (for batch memory guard).
pub fn accumulator_bytes(ref_w: usize, ref_h: usize, channels: usize, p: &Params) -> usize {
    let (_, _, w, h) = out_rect(ref_w, ref_h, p);
    2 * channels * w * h * 4
}

/// Dither spread of a set of transforms (median |Δ| of reference-centre positions after removing the median), px.
pub fn dither_spread(maps: &[&(dyn Fn(f64, f64) -> (f64, f64) + Sync)], w: usize, h: usize) -> f64 {
    let pts: Vec<(f64, f64)> = maps.iter().map(|m| m(w as f64 / 2.0, h as f64 / 2.0)).filter(|p| p.0.is_finite() && p.1.is_finite()).collect();
    if pts.len() < 2 { return 0.0; }
    let med = |mut v: Vec<f64>| { v.sort_by(f64::total_cmp); let n = v.len(); if n % 2 == 1 { v[n / 2] } else { 0.5 * (v[n / 2 - 1] + v[n / 2]) } };
    let (mx, my) = (med(pts.iter().map(|p| p.0).collect()), med(pts.iter().map(|p| p.1).collect()));
    med(pts.iter().map(|p| (p.0 - mx).hypot(p.1 - my)).collect())
}

/// Kernel exponent k for V(d) = exp(−d^k/(k·σ^k)) (doc eq. 5); None for Square/Circular.
fn kernel_k(k: Kernel) -> Option<f64> {
    match k { Kernel::Gaussian => Some(2.0), Kernel::VarShape(k) => Some(k as f64), _ => None }
}

/// σ from the doc's "prescribed truncation error 0.025" read as V(r) = 0.025 at the drop radius r (design, U-D3):
/// r^k/(k·σ^k) = ln 40.
fn sigma_for(r: f64, k: f64) -> f64 { r / (k * 40f64.ln()).powf(1.0 / k) }

/// Area of a convex polygon clipped to the square [x0, x0+1]×[y0, y0+1] (Sutherland–Hodgman + shoelace).
fn clip_area(poly: &[(f64, f64)], x0: f64, y0: f64) -> f64 {
    let mut a = [(0.0, 0.0); 12];
    let mut b = [(0.0, 0.0); 12];
    let mut n = poly.len();
    a[..n].copy_from_slice(poly);
    // edges: x ≥ x0, x ≤ x0+1, y ≥ y0, y ≤ y0+1 as (axis, bound, keep-greater)
    for (axis, bound, ge) in [(0, x0, true), (0, x0 + 1.0, false), (1, y0, true), (1, y0 + 1.0, false)] {
        let inside = |p: (f64, f64)| { let v = if axis == 0 { p.0 } else { p.1 }; if ge { v >= bound } else { v <= bound } };
        let mut m = 0;
        for k in 0..n {
            let (p, q) = (a[k], a[(k + 1) % n]);
            let (ip, iq) = (inside(p), inside(q));
            if ip { b[m] = p; m += 1; }
            if ip != iq {
                let (pv, qv) = if axis == 0 { (p.0, q.0) } else { (p.1, q.1) };
                let t = (bound - pv) / (qv - pv);
                b[m] = (p.0 + t * (q.0 - p.0), p.1 + t * (q.1 - p.1));
                m += 1;
            }
        }
        n = m;
        a[..n].copy_from_slice(&b[..n]);
        if n == 0 { return 0.0; }
    }
    let mut s = 0.0;
    for k in 0..n { let (p, q) = (a[k], a[(k + 1) % n]); s += p.0 * q.1 - q.0 * p.1; }
    (0.5 * s).abs()
}

/// Jacobian of `map` at (x, y) by central differences: [du/dx, du/dy, dv/dx, dv/dy].
fn jac(map: &(dyn Fn(f64, f64) -> (f64, f64) + Sync), x: f64, y: f64) -> [f64; 4] {
    let e = 0.5;
    let (a, b) = (map(x + e, y), map(x - e, y));
    let (c, d) = (map(x, y + e), map(x, y - e));
    [(a.0 - b.0) / (2.0 * e), (c.0 - d.0) / (2.0 * e), (a.1 - b.1) / (2.0 * e), (c.1 - d.1) / (2.0 * e)]
}

/// Bilinear sample of plane `c` of `m` (NaN outside or on NaN).
fn bil(m: &Image, c: usize, x: f64, y: f64) -> f32 {
    let (w, h) = (m.width, m.height);
    if !(x >= 0.0 && y >= 0.0 && x <= (w - 1) as f64 && y <= (h - 1) as f64) { return f32::NAN; }
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
    let p = m.plane(c);
    let at = |x: usize, y: usize| p[y * w + x];
    (at(x0, y0) * (1.0 - fx) + at(x1, y0) * fx) * (1.0 - fy) + (at(x0, y1) * (1.0 - fx) + at(x1, y1) * fx) * fy
}

/// Per-frame geometry for drop coverage.
struct Geo<'a> {
    map: &'a (dyn Fn(f64, f64) -> (f64, f64) + Sync),
    s: f64, ox0: f64, oy0: f64, half: f64, kernel: Kernel, fast: bool, ow: usize, oh: usize,
    /// fast mode: drop side in output px and the input-unit length of one output px
    l: f64, unit: f64,
    /// exact Circular/Gaussian/VarShape: per-phase stencils (`stencils`)
    stencils: Vec<Vec<(i32, i32, f32)>>,
}

impl Geo<'_> {
    fn to_out(&self, u: f64, v: f64) -> (f64, f64) { (self.s * (u + 0.5) - 0.5 - self.ox0, self.s * (v + 0.5) - 0.5 - self.oy0) }
    fn in_bounds(&self, x: i64, y: i64) -> bool { x >= 0 && y >= 0 && (x as usize) < self.ow && (y as usize) < self.oh }

    /// Output pixels covered by the drop of input pixel (i, j): pushes (x, y, a) with a in output px².
    fn cover(&self, i: usize, j: usize, out: &mut Vec<(u32, u32, f32)>) {
        out.clear();
        let (cx, cy) = (self.map)(i as f64, j as f64);
        if !(cx.is_finite() && cy.is_finite()) { return; }
        let (xc, yc) = self.to_out(cx, cy);
        let r = self.half;
        let kk = kernel_k(self.kernel);
        let vfun = |d: f64| -> f64 {
            match kk { Some(k) => { if d > r { 0.0 } else { let sg = sigma_for(r, k); (-(d.powf(k)) / (k * sg.powf(k))).exp() } } None => if d <= r { 1.0 } else { 0.0 } }
        };
        if self.fast {
            let (l, h2) = (self.l, self.l / 2.0);
            if self.kernel == Kernel::Square {
                let (xa, xb, ya, yb) = (xc - h2, xc + h2, yc - h2, yc + h2);
                for y in (ya + 0.5).floor() as i64..=(yb + 0.5).floor() as i64 {
                    let oy = (yb.min(y as f64 + 0.5) - ya.max(y as f64 - 0.5)).max(0.0);
                    if oy <= 0.0 { continue; }
                    for x in (xa + 0.5).floor() as i64..=(xb + 0.5).floor() as i64 {
                        let ox = (xb.min(x as f64 + 0.5) - xa.max(x as f64 - 0.5)).max(0.0);
                        if ox > 0.0 && self.in_bounds(x, y) { out.push((x as u32, y as u32, (ox * oy) as f32)); }
                    }
                }
                return;
            }
            // value at output pixel centres only (cost independent of the kernel, as the doc requires)
            let total = std::f64::consts::FRAC_PI_4 * l * l;
            let mut vs = 0.0;
            for y in (yc - h2).ceil() as i64..=(yc + h2).floor() as i64 {
                for x in (xc - h2).ceil() as i64..=(xc + h2).floor() as i64 {
                    let v = if self.kernel == Kernel::Circular || kk.is_some() { vfun((x as f64 - xc).hypot(y as f64 - yc) * self.unit) } else { 1.0 };
                    if v > 0.0 { vs += v; if self.in_bounds(x, y) { out.push((x as u32, y as u32, v as f32)); } }
                }
            }
            if vs > 0.0 { for o in out.iter_mut() { o.2 = (o.2 as f64 * total / vs) as f32; } }
            else {
                // drop smaller than an output pixel and between centres: all of it to the containing pixel (design)
                let (x, y) = ((xc + 0.5).floor() as i64, (yc + 0.5).floor() as i64);
                if self.in_bounds(x, y) { out.push((x as u32, y as u32, total as f32)); }
            }
            return;
        }
        let corners = [(-r, -r), (r, -r), (r, r), (-r, r)].map(|(dx, dy)| { let (u, v) = (self.map)(i as f64 + dx, j as f64 + dy); self.to_out(u, v) });
        if corners.iter().any(|c| !(c.0.is_finite() && c.1.is_finite())) { return; }
        let (mut xa, mut xb, mut ya, mut yb) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for c in &corners { xa = xa.min(c.0); xb = xb.max(c.0); ya = ya.min(c.1); yb = yb.max(c.1); }
        let (px0, px1, py0, py1) = ((xa + 0.5).floor() as i64, (xb + 0.5).floor() as i64, (ya + 0.5).floor() as i64, (yb + 0.5).floor() as i64);
        if self.kernel == Kernel::Square {
            for y in py0..=py1 { for x in px0..=px1 {
                if !self.in_bounds(x, y) { continue; }
                let a = clip_area(&corners, x as f64 - 0.5, y as f64 - 0.5);
                if a > 0.0 { out.push((x as u32, y as u32, a as f32)); }
            }}
            return;
        }
        // Circular/Gaussian/VarShape: precomputed stencil for the centre's sub-pixel phase (see `stencils`)
        let (bx, by) = ((xc + 0.5).floor(), (yc + 0.5).floor());
        let q = |f: f64| (((f + 0.5) * PHASES as f64) as usize).min(PHASES - 1);
        for &(dx, dy, a) in &self.stencils[q(yc - by) * PHASES + q(xc - bx)] {
            let (x, y) = (bx as i64 + dx as i64, by as i64 + dy as i64);
            if self.in_bounds(x, y) { out.push((x as u32, y as u32, a)); }
        }
    }
}

/// Sub-pixel phases per axis for the kernel stencils (position quantised to 1/16 output px).
const PHASES: usize = 16;

/// Exact-mode Circular/Gaussian/VarShape coverage, one stencil per sub-pixel phase of the drop centre: the disc of
/// radius r (input px) through the frame-centre Jacobian `jo` (input → output px), integrated on the doc's
/// grid_size² sub-grid of each output pixel. Gaussian/VarShape are rescaled to the disc's area (same flux weight as
/// Circular; design). Square never uses this (exact polygon clipping per drop).
// ponytail: one Jacobian per frame and 1/16-px phase quantisation (made exact Gaussian 35 s → < 1 s per 16 MP frame);
// per-drop Jacobians only if strongly distorted fields need it.
fn stencils(kernel: Kernel, r: f64, grid: usize, jo: [f64; 4]) -> Vec<Vec<(i32, i32, f32)>> {
    let kk = kernel_k(kernel);
    let det = jo[0] * jo[3] - jo[1] * jo[2];
    if !(det.abs() > 1e-12) { return vec![vec![]; PHASES * PHASES]; }
    let (ia, ib, ic, id) = (jo[3] / det, -jo[1] / det, -jo[2] / det, jo[0] / det);
    let (ex, ey) = (r * (jo[0].abs() + jo[1].abs()), r * (jo[2].abs() + jo[3].abs()));
    let (rx, ry) = ((ex + 0.5).ceil() as i32, (ey + 0.5).ceil() as i32);
    let r2 = r * r;
    let v = |d2: f64| match kk { Some(k) => { let sg = sigma_for(r, k); (-(d2.sqrt().powf(k)) / (k * sg.powf(k))).exp() } None => 1.0 };
    let g = grid.max(1);
    let step = 1.0 / g as f64;
    (0..PHASES * PHASES).into_par_iter().map(|ph| {
        let (fx, fy) = (((ph % PHASES) as f64 + 0.5) / PHASES as f64 - 0.5, ((ph / PHASES) as f64 + 0.5) / PHASES as f64 - 0.5);
        let mut st = vec![];
        let mut tot = 0.0;
        for dy in -ry..=ry { for dx in -rx..=rx {
            let mut acc = 0.0;
            for sy in 0..g { for sx in 0..g {
                let (ox, oy) = (dx as f64 - 0.5 + (sx as f64 + 0.5) * step - fx, dy as f64 - 0.5 + (sy as f64 + 0.5) * step - fy);
                let (u, w) = (ia * ox + ib * oy, ic * ox + id * oy);
                let d2 = u * u + w * w;
                if d2 <= r2 { acc += v(d2); }
            }}
            if acc > 0.0 { let a = acc * step * step; tot += a; st.push((dx, dy, a)); }
        }}
        let k = if kk.is_some() && tot > 0.0 { std::f64::consts::PI * r2 * det.abs() / tot } else { 1.0 };
        st.into_iter().map(|(x, y, a)| (x, y, (a * k) as f32)).collect()
    }).collect()
}

impl Accumulator {
    pub fn new(ref_w: usize, ref_h: usize, channels: usize, p: &Params) -> R<Self> {
        if ref_w == 0 || ref_h == 0 || channels == 0 { return Err("drizzle: empty reference geometry".into()); }
        if !(p.scale.is_finite() && p.scale > 0.0 && p.scale <= 16.0) { return Err(format!("drizzle: scale {} outside (0, 16]", p.scale)); }
        if !(p.drop_shrink > 0.0 && p.drop_shrink <= 1.0) { return Err(format!("drizzle: drop shrink {} outside (0, 1]", p.drop_shrink)); }
        if p.grid_size == 0 || p.grid_size > 64 { return Err("drizzle: grid size must be 1..64".into()); }
        if let Kernel::VarShape(k) = p.kernel { if !(k.is_finite() && k > 0.0) { return Err("drizzle: VarShape k must be > 0".into()); } }
        if let Some((lo, hi)) = p.reject { if !(lo > 0.0 && hi > 0.0) { return Err("drizzle: rejection k must be > 0".into()); } }
        if let Some([x0, y0, x1, y1]) = p.roi { if !(x0 < x1 && y0 < y1 && x1 <= ref_w && y1 <= ref_h) { return Err("drizzle: ROI outside the reference".into()); } }
        let (ax, ay, ow, oh) = out_rect(ref_w, ref_h, p);
        let n = ow.checked_mul(oh).and_then(|v| v.checked_mul(channels)).ok_or("drizzle: output too large")?;
        Ok(Self { p: p.clone(), ref_w, ref_h, ch: channels, ow, oh, ox0: ax as f64, oy0: ay as f64, sum: vec![0.0; n], wsum: vec![0.0; n], frames: 0 })
    }

    pub fn output_size(&self) -> (usize, usize) { (self.ow, self.oh) }

    /// Splat one frame. `master` (reference geometry, `channels` planes, normalised space) enables rejection.
    /// Returns (pixels used, pixels rejected).
    pub fn add(&mut self, f: &Frame, master: Option<&Image>) -> R<(usize, usize)> {
        let d = f.data;
        let (w, h) = (d.width, d.height);
        if !(f.weight.is_finite() && f.weight >= 0.0) || !f.pre_scale.is_finite() { return Err("drizzle: weight and pre_scale must be finite, weight ≥ 0".into()); }
        if f.norm.len() != self.ch { return Err(format!("drizzle: {} normalisation triples for {} channels", f.norm.len(), self.ch)); }
        let cfa = if self.p.cfa && d.channels == 1 { d.cfa.as_ref() } else { None };
        if cfa.is_some() { if self.ch != 3 { return Err("drizzle: CFA drizzle needs 3 output channels".into()); } }
        else if d.channels != self.ch { return Err(format!("drizzle: frame has {} channels, accumulator {}", d.channels, self.ch)); }
        if f.weight == 0.0 || w == 0 || h == 0 { return Ok((0, 0)); }
        let n = w * h;
        let cin = d.channels;
        // (out channel, normalised value) for input sample (plane, index); None = unusable
        let route = |pl: usize, idx: usize| -> Option<(usize, f32)> {
            let v = d.data[pl * n + idx];
            if !v.is_finite() { return None; }
            let oc = match cfa { Some(c) => match c.at(idx % w, idx / w) { b'R' => 0, b'G' => 1, b'B' => 2, _ => return None }, None => pl };
            let (off, fac, add) = f.norm[oc];
            Some((oc, (v * f.pre_scale - off) * fac + add))
        };
        // rejection mask per input sample (driz_cr after the DrizzlePac Handbook §4.2.7)
        let mut rej = vec![false; 0];
        let reject = match (self.p.reject, master) { (Some(k), Some(m)) => Some((k, m)), _ => None };
        if let Some(((klo, khi), m)) = reject {
            if (m.width, m.height, m.channels) != (self.ref_w, self.ref_h, self.ch) { return Err("drizzle: master geometry differs from the accumulator".into()); }
            rej = self.reject_mask(f, m, &route, klo, khi);
        }
        let s = self.p.scale;
        let jc = jac(f.map, w as f64 / 2.0, h as f64 / 2.0);
        let det = (jc[0] * jc[3] - jc[1] * jc[2]).abs();
        if !det.is_finite() || det == 0.0 { return Err("drizzle: degenerate mapping at the frame centre".into()); }
        let half = self.p.drop_shrink / 2.0;
        let geo = Geo { map: f.map, s, ox0: self.ox0, oy0: self.oy0, half, kernel: self.p.kernel, fast: self.p.fast,
                        ow: self.ow, oh: self.oh, l: self.p.drop_shrink * s * det.sqrt(), unit: 1.0 / (s * det.sqrt()),
                        stencils: if self.p.fast || self.p.kernel == Kernel::Square { vec![] } else { stencils(self.p.kernel, half, self.p.grid_size, jc.map(|v| v * s)) } };
        // output-row span of each input row: mapped centres ± a margin of twice the centre Jacobian's drop extent
        let margin = s * half * 2.0 * (jc[2].abs() + jc[3].abs()) + 1.5;
        let spans: Vec<Option<(i64, i64)>> = (0..h).into_par_iter().map(|j| {
            let (mut lo, mut hi) = (f64::MAX, f64::MIN);
            for i in 0..w { let (_, v) = (f.map)(i as f64, j as f64); if v.is_finite() { let y = geo.to_out(0.0, v).1; lo = lo.min(y); hi = hi.max(y); } }
            (lo <= hi).then(|| ((lo - margin).floor() as i64, (hi + margin).ceil() as i64))
        }).collect();
        let nb = self.oh.div_ceil(BAND);
        let mut rows: Vec<Vec<usize>> = vec![vec![]; nb];
        for (j, sp) in spans.iter().enumerate() {
            let Some((a, b)) = *sp else { continue };
            if b < 0 || a >= self.oh as i64 { continue; }
            for band in (a.max(0) as usize / BAND)..=((b.min(self.oh as i64 - 1)) as usize / BAND) { rows[band].push(j); }
        }
        let chunk = BAND * self.ch * self.ow;
        let (ch, ow, wt) = (self.ch, self.ow, f.weight);
        self.sum.par_chunks_mut(chunk).zip(self.wsum.par_chunks_mut(chunk)).enumerate().for_each(|(band, (su, ws))| {
            let (y0, y1) = ((band * BAND) as u32, ((band + 1) * BAND) as u32);
            let mut cov = Vec::with_capacity(64);
            let mut vals: Vec<(usize, f32)> = Vec::with_capacity(cin);
            for &j in &rows[band] {
                for i in 0..w {
                    let idx = j * w + i;
                    vals.clear();
                    for pl in 0..cin {
                        let Some(v) = route(pl, idx) else { continue };
                        if !rej.is_empty() && rej[pl * n + idx] { continue; }
                        vals.push(v);
                    }
                    if vals.is_empty() { continue; }
                    geo.cover(i, j, &mut cov);
                    for &(x, y, a) in &cov {
                        if y < y0 || y >= y1 { continue; }
                        let aw = a * wt;
                        for &(oc, v) in &vals {
                            let k = (((y - y0) as usize) * ch + oc) * ow + x as usize;
                            su[k] += v * aw;
                            ws[k] += aw;
                        }
                    }
                }
            }
        });
        self.frames += 1;
        // counts over input samples (a sample whose drop misses the output still counts as used)
        let nrej = rej.iter().filter(|r| **r).count();
        let used = (0..cin * n).into_par_iter().filter(|&k| route(k / n, k % n).is_some()).count() - nrej;
        Ok((used, nrej))
    }

    /// driz_cr (DrizzlePac Handbook §4.2.7, "Remove Cosmic Rays with deriv, driz_cr"): flag |data − blot| >
    /// scale·deriv + SNR·noise, deriv = max |m − 4 neighbours| of the blotted master, then repeat on neighbours of
    /// flagged pixels with the second (lower) SNR/scale. Handbook defaults SNR 3.5 / 3.0 and scale 1.2 / 0.7; here SNR
    /// = (k_low, k_high) on each side and the second pass uses k·3.0/3.5. noise² = σ²·max(m, bg)/bg (Poisson-like
    /// growth from the background level bg = median(m), design), σ = 1.4826·MAD(d' − m) on a 1/16 subsample.
    fn reject_mask(&self, f: &Frame, m: &Image, route: &(dyn Fn(usize, usize) -> Option<(usize, f32)> + Sync), klo: f32, khi: f32) -> Vec<bool> {
        let d = f.data;
        let (w, h, cin) = (d.width, d.height, d.channels);
        let n = w * h;
        // blot: master value and derivative at each input sample, plus the sample's residual
        let blot: Vec<(f32, f32, f32, u8)> = (0..cin * n).into_par_iter().map(|k| {
            let (pl, idx) = (k / n, k % n);
            let Some((oc, v)) = route(pl, idx) else { return (f32::NAN, 0.0, 0.0, 0) };
            let (u, t) = (f.map)((idx % w) as f64, (idx / w) as f64);
            let mv = bil(m, oc, u, t);
            if !mv.is_finite() { return (f32::NAN, 0.0, 0.0, 0); }
            let der = [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)].iter().map(|(a, b)| (bil(m, oc, u + a, t + b) - mv).abs()).filter(|x| x.is_finite()).fold(0.0f32, f32::max);
            (mv, der, v - mv, oc as u8)
        }).collect();
        let mut sig = [0f32; 3];
        let mut bg = [0f32; 3];
        for c in 0..self.ch.min(3) {
            let res: Vec<f32> = blot.iter().step_by(16).filter(|b| b.0.is_finite() && b.3 as usize == c).map(|b| b.2).collect();
            let lv: Vec<f32> = blot.iter().step_by(16).filter(|b| b.0.is_finite() && b.3 as usize == c).map(|b| b.0).collect();
            sig[c] = crate::median_sigma(&res).1;
            bg[c] = crate::median(&lv);
        }
        let test = |b: &(f32, f32, f32, u8), snr_scale: f32, dscale: f32| -> bool {
            if !b.0.is_finite() { return false; }
            let c = (b.3 as usize).min(2);
            let (s, g) = (sig[c], bg[c]);
            if !(s > 0.0) { return false; }
            let noise = if g > 0.0 { s * (b.0.max(g) / g).sqrt() } else { s };
            let tol_hi = khi * snr_scale * noise + dscale * b.1;
            let tol_lo = klo * snr_scale * noise + dscale * b.1;
            b.2 > tol_hi || -b.2 > tol_lo
        };
        let first: Vec<bool> = blot.par_iter().map(|b| test(b, 1.0, 1.2)).collect();
        (0..cin * n).into_par_iter().map(|k| {
            if first[k] { return true; }
            let (pl, idx) = (k / n, k % n);
            let (x, y) = ((idx % w) as isize, (idx / w) as isize);
            let near = (-1..=1).any(|dy| (-1..=1).any(|dx| {
                let (xx, yy) = (x + dx, y + dy);
                (dx, dy) != (0, 0) && xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h && first[pl * n + yy as usize * w + xx as usize]
            }));
            near && test(&blot[k], 3.0 / 3.5, 0.7)
        }).collect()
    }

    pub fn finish(self) -> R<Output> { self.finish_mapped(None) }

    /// `finish` with a caller-given output mapping: Some((lo, hi)) maps v → (v − lo)/(hi − lo) clamped to [0, 1]
    /// instead of the doc's own min/max rescale. The batch passes its master's out-of-range mapping so the drizzled
    /// master has the same photometric scale and pedestal as the regular one (design choice).
    pub fn finish_mapped(self, map: Option<(f32, f32)>) -> R<Output> {
        let Accumulator { p, ch, ow, oh, sum, mut wsum, frames, .. } = self;
        if frames == 0 { return Err("drizzle: no frames added".into()); }
        let np = ow * oh;
        let at = |c: usize, i: usize| ((i / ow) * ch + c) * ow + i % ow;
        let mut image = Image::new(ow, oh, ch);
        image.data.par_chunks_mut(np.max(1)).enumerate().for_each(|(c, pl)| for (i, v) in pl.iter_mut().enumerate() {
            let k = at(c, i);
            *v = if wsum[k] > 0.0 { sum[k] / wsum[k] } else { f32::NAN };
        });
        drop(sum);
        // weight map: wsum / max(wsum) per channel (design reading of "normalized in the [0,1] range", U-D6)
        let mut weight = Image::new(ow, oh, ch);
        for c in 0..ch {
            let mx = (0..np).map(|i| wsum[at(c, i)]).fold(0f32, f32::max);
            let pl = &mut weight.data[c * np..(c + 1) * np];
            pl.par_iter_mut().enumerate().for_each(|(i, v)| *v = if mx > 0.0 { wsum[at(c, i)] / mx } else { 0.0 });
        }
        wsum.clear();
        wsum.shrink_to_fit();
        let (lo, hi) = image.data.iter().filter(|v| v.is_finite()).fold((f32::MAX, f32::MIN), |a, &v| (a.0.min(v), a.1.max(v)));
        if let Some((a, b)) = map.filter(|(a, b)| b > a) {
            image.data.par_iter_mut().for_each(|v| if v.is_finite() { *v = ((*v - a) / (b - a)).clamp(0.0, 1.0) });
        } else if lo <= hi && (lo < 0.0 || hi > 1.0) {
            if p.truncate { image.data.par_iter_mut().for_each(|v| if v.is_finite() { *v = v.clamp(0.0, 1.0) }); }
            else if hi > lo {
                // doc: off = "linear rescaling, preserving all the original data"; whole image, all channels
                image.data.par_iter_mut().for_each(|v| *v = (*v - lo) / (hi - lo));
                image.keywords.push(("DRIZRSCL".into(), format!("{lo} {hi}")));
            }
        }
        let cov = weight.data.iter().filter(|v| **v >= 0.1).count() as f64 / weight.data.len().max(1) as f64;
        let kname = match p.kernel { Kernel::Square => "SQUARE".to_string(), Kernel::Circular => "CIRCULAR".into(), Kernel::Gaussian => "GAUSSIAN".into(), Kernel::VarShape(k) => format!("VARSHAPE{k}") };
        image.keywords.extend([
            ("DRIZSCAL".to_string(), format!("{}", p.scale)), ("DRIZSHRK".into(), format!("{}", p.drop_shrink)), ("DRIZKERN".into(), kname),
            ("DRIZFAST".into(), if p.fast { "T".into() } else { "F".into() }), ("DRIZCFA".into(), if p.cfa { "T".into() } else { "F".into() }),
            ("NCOMBINE".into(), format!("{frames}")), ("DRIZCOV".into(), format!("{cov:.4}")),
        ]);
        Ok(Output { image, weight })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Cfa;

    fn lcg(seed: u32) -> impl FnMut() -> f32 { let mut s = seed; move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 } }
    fn p(scale: f64, shrink: f64, kernel: Kernel, fast: bool) -> Params { Params { scale, drop_shrink: shrink, kernel, fast, reject: None, ..Default::default() } }
    fn one(n: usize) -> Vec<(f32, f32, f32)> { vec![(0.0, 1.0, 0.0); n] }
    fn ident(x: f64, y: f64) -> (f64, f64) { (x, y) }
    /// Star field + gentle background, values ≈ [0.1, 0.6].
    fn field(w: usize, h: usize, dx: f64, dy: f64) -> Image {
        let mut img = Image::new(w, h, 1);
        let stars = [(12.3, 9.7, 0.3), (30.1, 20.4, 0.4), (45.6, 33.2, 0.25), (20.2, 40.5, 0.35), (50.5, 10.5, 0.3)];
        for y in 0..h { for x in 0..w {
            let (u, v) = (x as f64 + dx, y as f64 + dy);
            let mut s = 0.1 + 0.001 * u + 0.0005 * v;
            for &(sx, sy, a) in &stars { s += a * (-((u - sx).powi(2) + (v - sy).powi(2)) / (2.0 * 1.5f64.powi(2))).exp(); }
            img.data[y * w + x] = s as f32;
        }}
        img
    }
    fn run(frames: &[(&Image, &(dyn Fn(f64, f64) -> (f64, f64) + Sync), f32)], rw: usize, rh: usize, ch: usize, p: &Params, master: Option<&Image>) -> Output {
        let mut acc = Accumulator::new(rw, rh, ch, p).unwrap();
        for (d, m, wgt) in frames { acc.add(&Frame { data: d, map: *m, weight: *wgt, pre_scale: 1.0, norm: one(ch) }, master).unwrap(); }
        acc.finish().unwrap()
    }

    #[test]
    fn identity_scale1_shrink1_reproduces_input() {
        let img = field(40, 30, 0.0, 0.0);
        for fast in [false, true] {
            let o = run(&[(&img, &ident, 1.0)], 40, 30, 1, &p(1.0, 1.0, Kernel::Square, fast), None);
            assert_eq!((o.image.width, o.image.height), (40, 30));
            for (a, b) in o.image.data.iter().zip(&img.data) { assert!((a - b).abs() < 1e-6, "fast {fast}: {a} {b}"); }
            assert!(o.weight.data.iter().all(|v| (v - 1.0).abs() < 1e-6));
        }
    }

    #[test]
    fn flux_conserved_square_exact() {
        // Σ(sum) over the output = Σ d·w·(drop area in output px) for a rotated, shifted, scaled frame
        let img = field(48, 40, 0.0, 0.0);
        let (ang, s): (f64, f64) = (7f64.to_radians(), 1.5);
        let map = move |x: f64, y: f64| (x * ang.cos() - y * ang.sin() + 20.3, x * ang.sin() + y * ang.cos() + 5.7);
        let pp = p(s, 0.8, Kernel::Square, false);
        let mut acc = Accumulator::new(90, 80, 1, &pp).unwrap();
        acc.add(&Frame { data: &img, map: &map, weight: 2.0, pre_scale: 1.0, norm: one(1) }, None).unwrap();
        let got: f64 = acc.sum.iter().map(|v| *v as f64).sum();
        let want: f64 = img.data.iter().map(|v| *v as f64 * 2.0 * (0.8 * s).powi(2)).sum();
        assert!(((got - want) / want).abs() < 1e-5, "{got} vs {want}");
    }

    #[test]
    fn polygon_clip_area_unit_cases() {
        let sq = |x0: f64, y0: f64, s: f64| [(x0, y0), (x0 + s, y0), (x0 + s, y0 + s), (x0, y0 + s)];
        assert!((clip_area(&sq(0.2, 0.2, 0.5), 0.0, 0.0) - 0.25).abs() < 1e-12, "inside");
        assert!((clip_area(&sq(0.5, 0.0, 1.0), 0.0, 0.0) - 0.5).abs() < 1e-12, "half");
        assert!((clip_area(&sq(0.5, 0.5, 1.0), 0.0, 0.0) - 0.25).abs() < 1e-12, "corner");
        let r = std::f64::consts::FRAC_1_SQRT_2;
        let diamond = [(0.5, 0.5 - r), (0.5 + r, 0.5), (0.5, 0.5 + r), (0.5 - r, 0.5)];
        // unit square rotated 45° about the pixel centre: overlap = 1 − 4 corner triangles of leg (r − 0.5)·√2
        let leg = (r - 0.5) * 2f64.sqrt();
        assert!((clip_area(&diamond, 0.0, 0.0) - (1.0 - 2.0 * leg * leg)).abs() < 1e-12);
        assert_eq!(clip_area(&sq(2.0, 2.0, 1.0), 0.0, 0.0), 0.0);
    }

    #[test]
    fn scale2_output_size_and_centre_mapping() {
        let mut img = Image::new(10, 8, 1);
        img.data[3 * 10 + 4] = 1.0; // (4, 3)
        let o = run(&[(&img, &ident, 1.0)], 10, 8, 1, &p(2.0, 1.0, Kernel::Square, false), None);
        assert_eq!((o.image.width, o.image.height), (20, 16));
        // reference pixel (4,3) covers output [8,9]×[6,7]
        for (x, y) in [(8, 6), (9, 6), (8, 7), (9, 7)] { assert!((o.image.data[y * 20 + x] - 1.0).abs() < 1e-6); }
        assert_eq!(o.image.data[6 * 20 + 7], 0.0);
        let mut a = Accumulator::new(3, 3, 1, &p(1.5, 1.0, Kernel::Square, true)).unwrap();
        assert_eq!(a.output_size(), (5, 5));
        assert!(a.add(&Frame { data: &Image::new(3, 3, 1), map: &ident, weight: 1.0, pre_scale: 1.0, norm: one(1) }, None).is_ok());
    }

    #[test]
    fn dry_pixels_are_nan_and_weight_zero() {
        let img = field(16, 12, 0.0, 0.0);
        let o = run(&[(&img, &ident, 1.0)], 16, 12, 1, &p(2.0, 0.4, Kernel::Square, false), None);
        // drop of side 0.8 output px centred at 2i+0.5: covers [2i+0.1, 2i+0.9] → output pixels 2i (½) and 2i+1 (½)… so
        // shrink 0.4 at scale 2 wets every pixel; at scale 3 the middle pixels stay dry
        assert!(o.image.data.iter().all(|v| v.is_finite()));
        let o3 = run(&[(&img, &ident, 1.0)], 16, 12, 1, &p(3.0, 0.2, Kernel::Square, false), None);
        let dry: Vec<usize> = (0..o3.image.data.len()).filter(|&i| o3.weight.data[i] == 0.0).collect();
        assert!(!dry.is_empty());
        assert!(dry.iter().all(|&i| o3.image.data[i].is_nan()));
        assert!((0..o3.image.data.len()).filter(|i| !dry.contains(i)).all(|i| o3.image.data[i].is_finite()));
    }

    #[test]
    fn weight_map_in_unit_range() {
        let a = field(30, 24, 0.0, 0.0);
        let b = field(30, 24, 0.4, 0.3);
        let mb = |x: f64, y: f64| (x + 0.4, y + 0.3);
        let o = run(&[(&a, &ident, 1.0), (&b, &mb, 3.0)], 30, 24, 1, &p(2.0, 0.9, Kernel::Square, false), None);
        let mx = o.weight.data.iter().fold(0f32, |m, v| m.max(*v));
        assert!((mx - 1.0).abs() < 1e-6 && o.weight.data.iter().all(|v| (0.0..=1.0).contains(v)));
    }

    /// Bayer drizzle, the D6 scenario: an RGGB mosaic of a constant-per-channel scene at shifts (0,0),(1,0),(0,1),(1,1)
    /// fills every output pixel of every channel exactly once (scale 1, shrink 1).
    #[test]
    fn cfa_drizzle_four_shifts_recovers_rgb() {
        let (w, h) = (16, 12);
        let truth = |c: usize, x: f64, y: f64| (0.1 + 0.2 * c as f64 + 0.01 * x + 0.004 * y) as f32;
        let cfa = Cfa::bayer("RGGB").unwrap();
        let shifts = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
        let frames: Vec<Image> = shifts.iter().map(|&(dx, dy)| {
            let mut m = Image::new(w, h, 1);
            m.cfa = Some(cfa.clone());
            for y in 0..h { for x in 0..w {
                let c = match cfa.at(x, y) { b'R' => 0, b'G' => 1, _ => 2 };
                m.data[y * w + x] = truth(c, x as f64 + dx, y as f64 + dy);
            }}
            m
        }).collect();
        let maps: Vec<Box<dyn Fn(f64, f64) -> (f64, f64) + Sync>> = shifts.iter().map(|&(dx, dy)| Box::new(move |x: f64, y: f64| (x + dx, y + dy)) as _).collect();
        let fr: Vec<(&Image, &(dyn Fn(f64, f64) -> (f64, f64) + Sync), f32)> = frames.iter().zip(&maps).map(|(f, m)| (f, m.as_ref(), 1.0)).collect();
        let o = run(&fr, w + 1, h + 1, 3, &p(1.0, 1.0, Kernel::Square, false), None);
        let (ow, oh) = (w + 1, h + 1);
        for c in 0..3 { for y in 1..h { for x in 1..w {
            let v = o.image.data[c * ow * oh + y * ow + x];
            assert!((v - truth(c, x as f64, y as f64)).abs() < 1e-5, "c{c} ({x},{y}) {v}");
        }}}
    }

    #[test]
    fn cfa_drizzle_xtrans_pattern_channels() {
        let cfa = Cfa::parse("GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG", 6, 6).unwrap();
        let mut m = Image::new(12, 12, 1);
        for y in 0..12 { for x in 0..12 { m.data[y * 12 + x] = match cfa.at(x, y) { b'R' => 0.2, b'G' => 0.5, _ => 0.8 }; } }
        m.cfa = Some(cfa.clone());
        let o = run(&[(&m, &ident, 1.0)], 12, 12, 3, &p(1.0, 1.0, Kernel::Square, true), None);
        for y in 0..12 { for x in 0..12 {
            let c = match cfa.at(x, y) { b'R' => 0, b'G' => 1, _ => 2 };
            for cc in 0..3 {
                let v = o.image.data[cc * 144 + y * 12 + x];
                if cc == c { assert!((v - [0.2, 0.5, 0.8][c]).abs() < 1e-6); } else { assert!(v.is_nan()); }
            }
        }}
    }

    /// Aperture flux of the five stars (r = 5 px reference) in an output image.
    fn aperture(o: &Image, s: f64) -> f64 {
        let stars = [(12.3, 9.7), (30.1, 20.4), (45.6, 33.2), (20.2, 40.5), (50.5, 10.5)];
        let mut t = 0.0;
        for (sx, sy) in stars { for y in 0..o.height { for x in 0..o.width {
            let (u, v) = ((x as f64 + 0.5) / s - 0.5, (y as f64 + 0.5) / s - 0.5);
            if (u - sx).hypot(v - sy) < 5.0 { let val = o.data[y * o.width + x]; if val.is_finite() { t += (val as f64 - 0.1) / (s * s); } }
        }}}
        t
    }
    fn dithered(nf: usize) -> (Vec<Image>, Vec<(f64, f64)>) {
        let mut r = lcg(11);
        let sh: Vec<(f64, f64)> = (0..nf).map(|_| (r() as f64 * 3.0 - 1.5, r() as f64 * 3.0 - 1.5)).collect();
        (sh.iter().map(|&(dx, dy)| field(64, 52, dx, dy)).collect(), sh)
    }

    #[test]
    fn fast_vs_exact_square_close() {
        let (fr, sh) = dithered(8);
        let maps: Vec<Box<dyn Fn(f64, f64) -> (f64, f64) + Sync>> = sh.iter().map(|&(dx, dy)| Box::new(move |x: f64, y: f64| (x + dx, y + dy)) as _).collect();
        let f: Vec<_> = fr.iter().zip(&maps).map(|(a, m)| (a, m.as_ref(), 1.0)).collect();
        let ex = run(&f, 64, 52, 1, &p(2.0, 0.9, Kernel::Square, false), None).image;
        let fa = run(&f, 64, 52, 1, &p(2.0, 0.9, Kernel::Square, true), None).image;
        let (mut d2, mut s2, mut k) = (0.0, 0.0, 0);
        for (a, b) in ex.data.iter().zip(&fa.data) { if a.is_finite() && b.is_finite() { d2 += ((a - b) as f64).powi(2); s2 += (*a as f64).powi(2); k += 1; } }
        assert!(k > 0 && (d2 / s2).sqrt() < 0.02, "rms {}", (d2 / s2).sqrt());
        let (fe, ff) = (aperture(&ex, 2.0), aperture(&fa, 2.0));
        assert!(((fe - ff) / fe).abs() < 0.01, "aperture flux exact {fe} fast {ff}");
        // fast with a rotated frame: still identical in pure-shift... and kernels within 1.2× time is a bench item
        for kern in [Kernel::Circular, Kernel::Gaussian, Kernel::VarShape(3.0)] {
            let a = aperture(&run(&f, 64, 52, 1, &p(2.0, 0.9, kern, true), None).image, 2.0);
            let b = aperture(&run(&f, 64, 52, 1, &p(2.0, 0.9, kern, false), None).image, 2.0);
            assert!(((a - b) / b).abs() < 0.02 && ((a - fe) / fe).abs() < 0.03, "{kern:?}: fast {a} exact {b} square {fe}");
        }
    }

    #[test]
    fn gaussian_sigma_truncation_0025() {
        for k in [1.0, 1.5, 2.0, 3.0, 6.0] {
            let r = 0.45;
            let s = sigma_for(r, k);
            assert!(((-(r.powf(k)) / (k * s.powf(k))).exp() - 0.025).abs() < 1e-12);
        }
    }

    #[test]
    fn varshape_k2_equals_gaussian() {
        let (fr, sh) = dithered(3);
        let maps: Vec<Box<dyn Fn(f64, f64) -> (f64, f64) + Sync>> = sh.iter().map(|&(dx, dy)| Box::new(move |x: f64, y: f64| (x + dx, y + dy)) as _).collect();
        let f: Vec<_> = fr.iter().zip(&maps).map(|(a, m)| (a, m.as_ref(), 1.0)).collect();
        for fast in [true, false] {
            let a = run(&f, 64, 52, 1, &p(1.0, 0.9, Kernel::Gaussian, fast), None).image;
            let b = run(&f, 64, 52, 1, &p(1.0, 0.9, Kernel::VarShape(2.0), fast), None).image;
            assert!(a.data.iter().zip(&b.data).all(|(x, y)| x.to_bits() == y.to_bits()));
        }
    }

    fn rej_setup(hot: bool) -> (Vec<Image>, Vec<(f64, f64)>, Image) {
        let (mut fr, sh) = dithered(8);
        let mut r = lcg(5);
        for f in fr.iter_mut() { for v in f.data.iter_mut() { *v += 0.002 * (r() - 0.5); } }
        if hot { fr[3].data[20 * 64 + 25] = 0.95; for x in 0..64 { fr[5].data[30 * 64 + x] += 0.3; } } // hot pixel + satellite trail
        // master: the noiseless scene on the reference grid
        (fr, sh, field(64, 52, 0.0, 0.0))
    }

    #[test]
    fn rejection_removes_hot_pixel_keeps_clean() {
        let (fr, sh, master) = rej_setup(true);
        let maps: Vec<Box<dyn Fn(f64, f64) -> (f64, f64) + Sync>> = sh.iter().map(|&(dx, dy)| Box::new(move |x: f64, y: f64| (x + dx, y + dy)) as _).collect();
        let pr = Params { reject: Some((4.0, 3.0)), ..p(1.0, 0.9, Kernel::Square, true) };
        let mut acc = Accumulator::new(64, 52, 1, &pr).unwrap();
        let mut rejected = vec![];
        for (f, m) in fr.iter().zip(&maps) { rejected.push(acc.add(&Frame { data: f, map: m.as_ref(), weight: 1.0, pre_scale: 1.0, norm: one(1) }, Some(&master)).unwrap().1); }
        let o = acc.finish().unwrap().image;
        let clean = run(&fr.iter().zip(&maps).enumerate().filter(|(k, _)| *k != 3 && *k != 5).map(|(_, (a, m))| (a, m.as_ref(), 1.0)).collect::<Vec<_>>(), 64, 52, 1, &p(1.0, 0.9, Kernel::Square, true), None).image;
        // trail flux left (frame 5 row 30 → reference row 30 + dy5)
        let ty = (30.0 + sh[5].1).round() as usize;
        let left: f64 = (5..59).map(|x| (o.data[ty * 64 + x] - clean.data[ty * 64 + x]) as f64).sum::<f64>().abs();
        let trail = 0.3 * 54.0 / 8.0;
        assert!(left < 0.01 * trail, "trail flux left {left} of {trail}; rejected {rejected:?}");
        let n_clean: usize = rejected.iter().enumerate().filter(|(k, _)| *k != 3 && *k != 5).map(|(_, r)| *r).sum();
        assert!((n_clean as f64) < 0.001 * 6.0 * 64.0 * 52.0, "clean pixels rejected: {rejected:?}");
    }

    #[test]
    fn rejection_keeps_star_cores() {
        let (fr, sh, master) = rej_setup(false);
        let maps: Vec<Box<dyn Fn(f64, f64) -> (f64, f64) + Sync>> = sh.iter().map(|&(dx, dy)| Box::new(move |x: f64, y: f64| (x + dx, y + dy)) as _).collect();
        let f: Vec<_> = fr.iter().zip(&maps).map(|(a, m)| (a, m.as_ref(), 1.0)).collect();
        let on = run(&f, 64, 52, 1, &Params { reject: Some((4.0, 3.0)), ..p(2.0, 0.9, Kernel::Square, true) }, Some(&master)).image;
        let off = run(&f, 64, 52, 1, &p(2.0, 0.9, Kernel::Square, true), None).image;
        let (a, b) = (aperture(&on, 2.0), aperture(&off, 2.0));
        assert!(((a - b) / b).abs() < 0.005, "on {a} off {b}");
    }

    #[test]
    fn pre_scale_applied_before_norm() {
        let mut img = Image::new(8, 8, 1);
        img.data.fill(0.4); // transparency 2 (x/2 = 0.2), additive norm off 0.2 → 0.05 + add 0.1
        let mut acc = Accumulator::new(8, 8, 1, &p(1.0, 1.0, Kernel::Square, true)).unwrap();
        acc.add(&Frame { data: &img, map: &ident, weight: 1.0, pre_scale: 0.5, norm: vec![(0.15, 1.0, 0.1)] }, None).unwrap();
        let o = acc.finish().unwrap().image;
        assert!(o.data.iter().all(|v| (v - 0.15).abs() < 1e-6), "{}", o.data[0]);
    }

    #[test]
    fn fast_tiny_drop_goes_to_containing_pixel() {
        let mut img = Image::new(6, 6, 1);
        img.data.fill(0.5);
        // scale 0.5 & shrink 0.5: drop side 0.25 output px; Gaussian samples centres only → none inside
        let o = run(&[(&img, &|x: f64, y: f64| (x + 0.3, y + 0.2), 1.0)], 6, 6, 1, &p(0.5, 0.5, Kernel::Gaussian, true), None);
        assert_eq!((o.image.width, o.image.height), (3, 3));
        assert!(o.image.data.iter().all(|v| (v - 0.5).abs() < 1e-6));
    }

    #[test]
    fn roi_limits_output() {
        let img = field(40, 30, 0.0, 0.0);
        let pr = Params { roi: Some([10, 5, 20, 25]), ..p(2.0, 1.0, Kernel::Square, false) };
        let o = run(&[(&img, &ident, 1.0)], 40, 30, 1, &pr, None);
        assert_eq!((o.image.width, o.image.height), (20, 40));
        // output (0,0) = reference pixel (10,5)
        assert!((o.image.data[0] - img.data[5 * 40 + 10]).abs() < 1e-6);
        assert_eq!(accumulator_bytes(40, 30, 1, &pr), 2 * 20 * 40 * 4);
        assert!(Accumulator::new(40, 30, 1, &Params { roi: Some([10, 5, 50, 25]), ..pr }).is_err());
    }

    #[test]
    fn truncate_vs_rescale() {
        let mut img = Image::new(4, 4, 1);
        img.data = (0..16).map(|i| -0.2 + 0.1 * i as f32).collect(); // −0.2 … 1.3
        let r = run(&[(&img, &ident, 1.0)], 4, 4, 1, &p(1.0, 1.0, Kernel::Square, true), None).image;
        assert!((r.data[0] - 0.0).abs() < 1e-6 && (r.data[15] - 1.0).abs() < 1e-6 && (r.data[2] - 0.2 / 1.5).abs() < 1e-6);
        assert!(r.keyword("DRIZRSCL").is_some());
        let t = run(&[(&img, &ident, 1.0)], 4, 4, 1, &Params { truncate: true, ..p(1.0, 1.0, Kernel::Square, true) }, None).image;
        assert_eq!((t.data[0], t.data[15]), (0.0, 1.0));
        let mut acc = Accumulator::new(4, 4, 1, &p(1.0, 1.0, Kernel::Square, true)).unwrap();
        acc.add(&Frame { data: &img, map: &ident, weight: 1.0, pre_scale: 1.0, norm: one(1) }, None).unwrap();
        let m = acc.finish_mapped(Some((-0.1, 1.9))).unwrap().image;
        assert!((m.data[2] - 0.1 / 2.0).abs() < 1e-6 && m.data[0] == 0.0, "caller mapping");
        assert!((t.data[5] - 0.3).abs() < 1e-6);
    }

    #[test]
    fn deterministic_across_thread_counts() {
        let (fr, sh) = dithered(4);
        let maps: Vec<Box<dyn Fn(f64, f64) -> (f64, f64) + Sync>> = sh.iter().map(|&(dx, dy)| Box::new(move |x: f64, y: f64| (x * 1.01 + dx, y * 0.99 + dy + 0.01 * x)) as _).collect();
        let go = || { let f: Vec<_> = fr.iter().zip(&maps).map(|(a, m)| (a, m.as_ref(), 1.0)).collect(); run(&f, 64, 52, 1, &p(2.0, 0.7, Kernel::Square, false), None).image.data.iter().map(|v| v.to_bits()).collect::<Vec<u32>>() };
        let one_t = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap().install(go);
        let many = rayon::ThreadPoolBuilder::new().num_threads(8).build().unwrap().install(go);
        assert!(one_t == many);
    }

    #[test]
    fn nan_input_ignored() {
        let mut img = field(20, 20, 0.0, 0.0);
        img.data[5 * 20 + 5] = f32::NAN;
        let o = run(&[(&img, &ident, 1.0)], 20, 20, 1, &p(1.0, 1.0, Kernel::Square, true), None);
        assert!(o.image.data[5 * 20 + 5].is_nan() && o.weight.data[5 * 20 + 5] == 0.0);
        assert_eq!(o.image.data.iter().filter(|v| v.is_nan()).count(), 1);
        let mut acc = Accumulator::new(20, 20, 1, &p(1.0, 1.0, Kernel::Square, true)).unwrap();
        assert!(acc.add(&Frame { data: &img, map: &ident, weight: f32::NAN, pre_scale: 1.0, norm: one(1) }, None).is_err());
        assert!(acc.add(&Frame { data: &img, map: &ident, weight: 1.0, pre_scale: 1.0, norm: one(3) }, None).is_err());
        assert!(Accumulator::new(0, 1, 1, &Params::default()).is_err() && Accumulator::new(5, 5, 1, &Params { drop_shrink: 0.0, ..Default::default() }).is_err());
        assert!(Accumulator::new(5, 5, 1, &Params::default()).unwrap().finish().is_err(), "no frames");
    }

    #[test]
    fn accumulator_bytes_matches_allocation() {
        let pr = p(2.0, 0.9, Kernel::Square, true);
        let a = Accumulator::new(37, 21, 3, &pr).unwrap();
        assert_eq!(accumulator_bytes(37, 21, 3, &pr), (a.sum.len() + a.wsum.len()) * 4);
        assert_eq!(a.output_size(), (74, 42));
    }

    #[test]
    fn dither_spread_zero_for_identical_transforms() {
        let a = |x: f64, y: f64| (x + 1.0, y);
        let ms: Vec<&(dyn Fn(f64, f64) -> (f64, f64) + Sync)> = vec![&a, &a, &a];
        assert_eq!(dither_spread(&ms, 100, 80), 0.0);
        let (b, c) = (|x: f64, y: f64| (x + 3.0, y), |x: f64, y: f64| (x, y + 2.0));
        assert!(dither_spread(&[&a as &(dyn Fn(f64, f64) -> (f64, f64) + Sync), &b, &c], 100, 80) > 0.5);
    }
}
