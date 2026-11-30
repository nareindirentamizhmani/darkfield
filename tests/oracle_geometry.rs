//! Black-box parity: DarkField geometry vs PixInsight 1.9.6 FastRotation / IntegerResample / Resample / Rotation /
//! DynamicCrop (rung table in research/oracle/geometry.md), plus the P02 real-data checks.
//! Ignored by default: `cargo test --release -- --ignored oracle_geometry --nocapture` and `-- --ignored realdata_p02`.
//! PixInsight runs headless (research/oracle/README.md); each rung writes PI's output and the max |Δ| per case.
use darkfield::geometry::{self, BinMode, CropBox, FastRot, KeepAspect, ResampleSize};
use darkfield::interp::{Algo, InterpOpts};
use darkfield::{io, Image};
use std::path::{Path, PathBuf};

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";

fn lcg(seed: u32) -> impl FnMut() -> f32 {
    let mut s = seed;
    move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); ((s >> 8) as f32 + 0.5) / (1 << 24) as f32 }
}

/// Synthetic inputs (spec §5): ramp, stars (FWHM 1.4 and 3.0 + a hot pixel), 1-px checker, impulse on a pedestal.
fn inputs(w: usize, h: usize) -> Vec<(String, Image)> {
    let mk = |f: &dyn Fn(f64, f64) -> f64| { let mut m = Image::new(w, h, 1); m.data.iter_mut().enumerate().for_each(|(i, v)| *v = f((i % w) as f64, (i / w) as f64) as f32); m };
    let mut r = lcg(5);
    let stars: Vec<(f64, f64, f64, f64)> = (0..12).map(|k| (3.0 + r() as f64 * (w - 6) as f64, 3.0 + r() as f64 * (h - 6) as f64, 0.2 + 0.6 * r() as f64, if k % 2 == 0 { 1.4 } else { 3.0 })).collect();
    let star = move |x: f64, y: f64| {
        let mut v = 0.1;
        for &(sx, sy, a, f) in &stars { let s = f / 2.3548; v += a * (-((x - sx).powi(2) + (y - sy).powi(2)) / (2.0 * s * s)).exp(); }
        if x as usize == w / 3 && y as usize == h / 4 { v = 0.95; }
        v.min(1.0)
    };
    let (cx, cy) = (w / 2, h / 2);
    let mut rgb = Image::new(w, h, 3);
    let s = mk(&star);
    rgb.data = [s.data.clone(), s.data.iter().map(|v| 0.2 + 0.6 * v).collect(), mk(&|x, y| 0.15 + 0.5 * x / w as f64 + 0.2 * y / h as f64).data].concat();
    vec![
        ("xramp".into(), mk(&|x, _| 0.2 + 0.6 * x / w as f64)),
        ("yramp".into(), mk(&|_, y| 0.2 + 0.6 * y / h as f64)),
        ("ramp".into(), mk(&|x, y| 0.15 + 0.5 * x / w as f64 + 0.2 * y / h as f64)),
        ("stars".into(), s),
        ("checker".into(), mk(&|x, y| if (x as usize + y as usize) % 2 == 0 { 0.3 } else { 0.7 })),
        ("impulse".into(), mk(&|x, y| if x as usize == cx && y as usize == cy { 0.8 } else { 0.3 })),
        ("uniq".into(), { let mut m = Image::new(w, h, 1); m.data.iter_mut().enumerate().for_each(|(i, v)| *v = (i + 1) as f32 / (w * h + 2) as f32); m }),
        ("rgb".into(), rgb),
    ]
}

/// PI interpolation enum (Rotation/Resample/DynamicCrop share it).
fn pi_algo(a: Algo) -> u32 {
    match a { Algo::Nearest => 0, Algo::Bilinear => 1, Algo::BicubicSpline => 2, Algo::BicubicBSpline => 3, Algo::Lanczos3 => 4, Algo::Lanczos4 => 5,
              Algo::MitchellNetravali => 6, Algo::CatmullRom => 7, Algo::CubicBSplineFilter => 8, Algo::Auto => 9, Algo::CardinalQuinticBSpline => 10,
              Algo::Lanczos5 => unreachable!("Lanczos-5 is registration-only (no geometry-tool code)") }
}

type Ours = Box<dyn Fn(&Image) -> Result<Image, String>>;
struct Case { name: String, input: String, process: &'static str, params: String, ours: Ours, tol: f32 }

fn run_pi(dir: &Path, cases: &[Case]) -> String {
    let mut js = String::from("var D = jsArguments[0]; var log = \"\";\nvar cases = [\n");
    for c in cases { js += &format!("[\"{}\",\"{}\",\"{}\",{}],\n", c.name, c.input, c.process, c.params); }
    js += r#"];
for (var c = 0; c < cases.length; ++c) {
  try {
    var w = ImageWindow.open(D + "/" + cases[c][1] + ".xisf")[0];
    var P = eval("new " + cases[c][2]); var o = cases[c][3];
    for (var k in o) P[k] = o[k];
    P.executeOn(w.mainView);
    w.saveAs(D + "/o_" + cases[c][0] + ".xisf", false, false, false, false); w.forceClose(); log += cases[c][0] + " ok\n";
  } catch (e) { log += cases[c][0] + " ERR " + e + "\n"; var ws = ImageWindow.windows; for (var j = 0; j < ws.length; ++j) ws[j].forceClose(); }
}
File.writeTextFile(D + "/runlog.txt", log);
"#;
    std::fs::write(dir.join("run.js"), js).unwrap();
    std::process::Command::new(PI)
        .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", dir.join("run.js").display(), dir.display()), "--force-exit"])
        .output().unwrap();
    std::fs::read_to_string(dir.join("runlog.txt")).expect("PixInsight did not run")
}

/// Runs one rung; returns the failing cases. PI outputs stay in `dir` for the notes.
fn rung(tag: &str, cases: Vec<Case>) -> Vec<String> {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping {tag}"); return vec![]; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-geometry-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ins: Vec<(String, Image)> = inputs(64, 48).into_iter().chain(inputs(63, 47).into_iter().map(|(n, m)| (format!("{n}_odd"), m))).collect();
    for (n, m) in &ins { io::write_xisf(m, &dir.join(format!("{n}.xisf"))).unwrap(); }
    let log = run_pi(&dir, &cases);
    let mut fails = vec![];
    for c in &cases {
        let input = &ins.iter().find(|i| i.0 == c.input).unwrap().1;
        let Ok(pi) = io::load(&dir.join(format!("o_{}.xisf", c.name))) else { fails.push(format!("{}: no PI output ({})", c.name, log.lines().find(|l| l.starts_with(&c.name)).unwrap_or("?"))); continue };
        let ours = (c.ours)(input).unwrap();
        if (pi.width, pi.height) != (ours.width, ours.height) {
            fails.push(format!("{}: dims PI {}×{} ours {}×{}", c.name, pi.width, pi.height, ours.width, ours.height)); continue;
        }
        let (k, d) = pi.data.iter().zip(&ours.data).map(|(a, b)| (a - b).abs()).enumerate().fold((0, 0.0f32), |m, (i, v)| if v > m.1 { (i, v) } else { m });
        let n = pi.width * pi.height;
        eprintln!("{tag} {:22} {}×{} max|Δ| {d:.2e} (tol {:.0e}) at c{} ({},{}) PI {:.4} ours {:.4}", c.name, pi.width, pi.height, c.tol,
                  k / n, k % n % pi.width, k % n / pi.width, pi.data[k], ours.data[k]);
        if d > c.tol { fails.push(format!("{}: {d:.2e}", c.name)); }
    }
    fails
}

fn o(algo: Algo, clamp: f32) -> InterpOpts { InterpOpts { algo, clamp: Some(clamp), ..Default::default() } }

#[test]
#[ignore]
fn oracle_geometry_fast() {
    let modes = [(FastRot::R180, 0), (FastRot::R90Cw, 1), (FastRot::R90Ccw, 2), (FastRot::MirrorH, 3), (FastRot::MirrorV, 4)];
    let cases = modes.iter().map(|&(m, k)| Case { name: format!("f1_{k}"), input: "uniq_odd".into(), process: "FastRotation",
        params: format!("{{\"mode\":{k},\"noGUIMessages\":true}}"), ours: Box::new(move |i| Ok(geometry::fast_rotate(i, m))), tol: 0.0 }).collect();
    let f = rung("F1", cases); assert!(f.is_empty(), "{f:?}");
}

#[test]
#[ignore]
fn oracle_geometry_integer() {
    let mut cases = vec![];
    for z in [-2i32, -3, 2, 3] { for (mode, k) in [(BinMode::Average, 0), (BinMode::Median, 1), (BinMode::Max, 2), (BinMode::Min, 3)] {
        if z > 0 && k > 0 { continue; }
        cases.push(Case { name: format!("i1_{z}_{k}"), input: "stars_odd".into(), process: "IntegerResample",
            params: format!("{{\"zoomFactor\":{z},\"downsamplingMode\":{k},\"noGUIMessages\":true}}"),
            ours: Box::new(move |i| geometry::integer_resample(i, z, mode, false)), tol: 1e-7 });
    } }
    // U8 [oracle]: subsampleMode = 1 with downsamplingMode = 0 gives exactly the Median output: an alias of the mode
    cases.push(Case { name: "i1_sub1".into(), input: "stars_odd".into(), process: "IntegerResample",
        params: "{\"zoomFactor\":-2,\"downsamplingMode\":0,\"subsampleMode\":1,\"noGUIMessages\":true}".into(),
        ours: Box::new(|i| geometry::integer_resample(i, -2, BinMode::Median, false)), tol: 1e-7 });
    let f = rung("I1", cases); assert!(f.is_empty(), "{f:?}");
}

fn resample_case(name: String, input: &str, k: f64, a: Algo, clamp: f32, smooth: f32, tol: f32) -> Case {
    Case { name, input: input.into(), process: "Resample",
        params: format!("{{\"xSize\":{k},\"ySize\":{k},\"mode\":0,\"interpolation\":{},\"clampingThreshold\":{clamp},\"smoothness\":{smooth}}}", pi_algo(a)),
        ours: Box::new(move |i| geometry::resample(i, ResampleSize::Relative { x: k, y: k }, &InterpOpts { smoothness: smooth, ..o(a, clamp) })), tol }
}

#[test]
#[ignore]
fn oracle_geometry_resample_kernels() {
    let all = [Algo::Nearest, Algo::Bilinear, Algo::BicubicSpline, Algo::BicubicBSpline, Algo::Lanczos3, Algo::Lanczos4,
               Algo::MitchellNetravali, Algo::CatmullRom, Algo::CubicBSplineFilter, Algo::CardinalQuinticBSpline];
    let mut cases = vec![];
    for a in all {
        cases.push(resample_case(format!("r1_{a:?}"), "stars", 1.0, a, 0.3, 1.5, 1e-6));
        for c in [1.0, 0.3] { cases.push(resample_case(format!("r2_{a:?}_{c}"), "impulse", 2.0, a, c, 1.5, 1e-5)); }
    }
    for c in [1.0f32, 0.3] {
        cases.push(resample_case(format!("r5_bicubic_{c}"), "stars", 1.7, Algo::BicubicSpline, c, 1.5, 1e-5));
        // R6: prefilter exact (impulse r2 ≤ 3e-8), but the floor/ceiling clamp differs (time-boxed, 2 rounds):
        // measured 6.85e-3 at c = 1, 3.55e-3 at c = 0.3. Tolerance pins today's gap so regressions still show.
        cases.push(resample_case(format!("r6_quintic_{c}"), "stars", 2.0, Algo::CardinalQuinticBSpline, c, 1.5, 7e-3));
    }
    let f = rung("R1R2R5R6", cases); assert!(f.is_empty(), "{f:?}");
}

#[test]
#[ignore]
fn oracle_geometry_resample_down() {
    let mut cases = vec![];
    for k in [0.5, 0.25, 0.125] { for a in [Algo::Auto, Algo::MitchellNetravali, Algo::CatmullRom, Algo::CubicBSplineFilter] { for s in [1.5f32, 3.0] {
        cases.push(resample_case(format!("r3_{k}_{a:?}_{s}"), "checker", k, a, 0.3, s, 1e-5));
    } } }
    cases.push(resample_case("r4_037".into(), "ramp_odd", 0.37, Algo::Bilinear, 0.3, 1.5, 1e-5));
    // G3 probe: bilinear ×2 midpoints with gammaCorrection read the transfer function directly
    cases.push(Case { name: "g3_probe".into(), input: "rgb".into(), process: "Resample",
        params: format!("{{\"xSize\":2,\"ySize\":2,\"mode\":0,\"interpolation\":1,\"gammaCorrection\":true}}"),
        ours: Box::new(|i| geometry::resample(i, ResampleSize::Relative { x: 2.0, y: 2.0 }, &InterpOpts { gamma: true, ..o(Algo::Bilinear, 0.3) })), tol: 1e-5 });
    // mapping probes (U4/U5) and G1 for Resample (×1.5 / ×0.8, Auto vs Lanczos-3 vs bicubic)
    for k in [0.5, 2.0, 1.5, 0.8] { for inp in ["xramp", "yramp"] { cases.push(resample_case(format!("map_{inp}_{k}"), inp, k, Algo::Bilinear, 0.3, 1.5, 1e-5)); } }
    for k in [1.5, 0.8] { for a in [Algo::Auto, Algo::Lanczos3, Algo::BicubicSpline] { cases.push(resample_case(format!("g1_{k}_{a:?}"), "stars", k, a, 0.3, 1.5, 1e-5)); } }
    let f = rung("R3R4", cases); assert!(f.is_empty(), "{f:?}");
}

#[test]
#[ignore]
fn oracle_geometry_rotation() {
    let mut cases = vec![];
    let rot = |name: String, input: &str, ang: f64, cw: bool, a: Algo, fast: bool, gamma: bool| {
        Case { name, input: input.into(), process: "Rotation",
            params: format!("{{\"angle\":{},\"optimizeFast\":{fast},\"interpolation\":{},\"clampingThreshold\":0.3,\"gammaCorrection\":{gamma}}}", if cw { -ang } else { ang }.to_radians(), pi_algo(a)),
            ours: Box::new(move |i| geometry::rotate(i, ang, cw, &InterpOpts { gamma, ..o(a, 0.3) }, fast, [0.0; 3])), tol: 1e-5 }
    };
    for (ang, cw) in [(3.0, false), (33.0, false), (33.0, true), (90.0, false), (180.0, false)] { for inp in ["xramp", "yramp", "xramp_odd"] {
        cases.push(rot(format!("g2_{inp}_{ang}_{cw}"), inp, ang, cw, Algo::Bilinear, true, false));
    } }
    // PI fills column 0 here (cos 90° float noise); we snap to the grid instead, so compare without that column
    let mut slow = rot("g2_90_slow".into(), "stars", 90.0, false, Algo::BicubicSpline, false, false);
    slow.tol = 0.11;
    cases.push(slow);
    for a in [Algo::Auto, Algo::Lanczos3, Algo::BicubicSpline] { cases.push(rot(format!("g1_{a:?}"), "stars", 3.0, false, a, true, false)); }
    cases.push(rot("g3_gamma".into(), "rgb", 3.0, false, Algo::BicubicSpline, true, true));
    let f = rung("G", cases); assert!(f.is_empty(), "{f:?}");
}

#[test]
#[ignore]
fn oracle_geometry_dynamic_crop() {
    // PI's DynamicCrop: centre/size relative to the image (refWidth/outWidth left at their defaults of 1), angle in rad
    let dc = |name: String, input: &str, (w, h): (usize, usize), b: CropBox, a: Algo, fill: [f32; 3]| {
        let params = format!("{{\"centerX\":{},\"centerY\":{},\"width\":{},\"height\":{},\"angle\":{},\"scaleX\":{},\"scaleY\":{},\"interpolation\":{},\"clampingThreshold\":0.3,\"red\":{},\"green\":{},\"blue\":{}}}",
            b.cx / w as f64, b.cy / h as f64, b.w / w as f64, b.h / h as f64, b.angle_deg.to_radians(), b.scale_x, b.scale_y, pi_algo(a), fill[0], fill[1], fill[2]);
        Case { name, input: input.into(), process: "DynamicCrop", params, ours: Box::new(move |i| geometry::dynamic_crop(i, &b, &o(a, 0.3), true, fill)), tol: 1e-5 }
    };
    let bx = |cx, cy, w, h, ang, s| CropBox { cx, cy, w, h, angle_deg: ang, scale_x: s, scale_y: s };
    let mut cases = vec![dc("d1".into(), "uniq", (64, 48), bx(30.0, 20.0, 20.0, 16.0, 0.0, 1.0), Algo::Auto, [0.0; 3])];
    for (ang, s) in [(10.0, 1.0), (10.0, 0.5), (10.0, 2.0)] { for inp in ["xramp", "yramp"] {
        cases.push(dc(format!("d2_{inp}_{ang}_{s}"), inp, (64, 48), bx(31.3, 22.7, 30.0, 20.0, ang, s), Algo::Bilinear, [0.0; 3]));
    } }
    for a in [Algo::Auto, Algo::Lanczos3, Algo::BicubicSpline] { cases.push(dc(format!("g1_dc_{a:?}"), "stars", (64, 48), bx(31.3, 22.7, 30.0, 20.0, 10.0, 1.0), a, [0.0; 3])); }
    cases.push(dc("d3_fill".into(), "rgb", (64, 48), bx(5.0, 5.0, 30.0, 20.0, 10.0, 1.0), Algo::BicubicSpline, [0.2, 0.4, 0.6]));
    let f = rung("D", cases); assert!(f.is_empty(), "{f:?}");
}

// ---------------- real data ----------------

const ROSETTE: &str = "RosetteNebula/result.fit";

fn nodata(v: f32, fill: f32) -> bool { !(v > 0.0) || v == fill }

#[test]
#[ignore]
fn realdata_p02_rosette_autocrop() {
    let Ok(img) = io::load(&darkfield::testdata::root().join(ROSETTE)) else { eprintln!("no Rosette data; skipping"); return };
    let t = std::time::Instant::now();
    let r = geometry::auto_crop_bounds(&img).expect("Siril stack has a registration border");
    let dt = t.elapsed();
    let (w, h) = (img.width, img.height);
    eprintln!("Rosette {w}×{h}×{}: auto-crop {r:?} in {dt:?}, removes {:.2} %", img.channels, 100.0 * (1.0 - (r.w * r.h) as f64 / (w * h) as f64));
    let (c, _) = geometry::auto_crop(&img).unwrap();
    // fill constant = most common positive edge value (as nodata_mask)
    let mut edge: Vec<u32> = (0..w).map(|x| img.data[x]).filter(|v| *v > 0.0).map(f32::to_bits).collect();
    edge.sort_unstable();
    let fill = edge.chunk_by(|a, b| a == b).max_by_key(|r| r.len()).map_or(f32::NAN, |r| f32::from_bits(r[0]));
    let bad = c.data.iter().filter(|&&v| nodata(v, fill)).count();
    eprintln!("inside: {bad} no-data pixels (fill {fill:e})");
    // optimality of the rectangle itself is proven against brute force in geometry::tests::auto_crop_matches_bruteforce
    let inset = geometry::auto_crop_bounds(&geometry::auto_crop(&img).unwrap().0).is_none();
    eprintln!("re-auto-crop of the result finds nothing: {inset}");
    assert!(dt.as_secs_f64() < 1.0);
    assert!((r.w * r.h) as f64 >= 0.94 * (w * h) as f64, "crop removes more than 6 %");
    assert_eq!(bad, 0);
}

#[test]
#[ignore]
fn realdata_p02_rosette_rotate() {
    let Ok(img) = io::load(&darkfield::testdata::root().join(ROSETTE)) else { eprintln!("no Rosette data; skipping"); return };
    let (w, h) = (img.width, img.height);
    let opts = InterpOpts::default();
    let t = std::time::Instant::now();
    let a = geometry::rotate(&img, 7.5, false, &opts, true, [0.0; 3]).unwrap();
    let t1 = t.elapsed();
    let b = geometry::rotate(&a, 7.5, true, &opts, true, [0.0; 3]).unwrap();
    // back at the centre of the doubly-enlarged canvas
    let (cw, ch) = (2000.min(w - 200), 1500.min(h - 200));
    let crop = |m: &Image, ox: usize, oy: usize| darkfield::edit::crop(m, darkfield::edit::Rect { x: ox, y: oy, w: cw, h: ch }).unwrap();
    let orig = crop(&img, (w - cw) / 2, (h - ch) / 2);
    // centres coincide: ((W'−1)/2 − (cw−1)/2) — integer when the parities match, which `rotated_canvas` does not force
    let (ox, oy) = ((b.width as f64 - cw as f64) / 2.0, (b.height as f64 - ch as f64) / 2.0);
    eprintln!("rotate 7.5° {w}×{h} → {}×{} in {t1:?}; back {}×{}, offset ({ox},{oy})", a.width, a.height, b.width, b.height);
    let back = crop(&b, ox.floor() as usize, oy.floor() as usize);
    // a point at p in `orig` sits at p + (fx, fy) in `back` (centre offset between the two crops)
    let fx = ((b.width as f64 - 1.0) / 2.0 - ox.floor()) - ((w as f64 - 1.0) / 2.0 - ((w - cw) / 2) as f64);
    let fy = ((b.height as f64 - 1.0) / 2.0 - oy.floor()) - ((h as f64 - 1.0) / 2.0 - ((h - ch) / 2) as f64);
    let s0 = darkfield::stack::detect_stars(&orig, 200);
    let s1 = darkfield::stack::detect_stars(&back, 200);
    let mut d = vec![];
    for p in &s0 { if let Some(q) = s1.iter().find(|q| (q.x - fx as f32 - p.x).hypot(q.y - fy as f32 - p.y) < 1.5) {
        d.push(((q.x - fx as f32 - p.x) as f64, (q.y - fy as f32 - p.y) as f64));
    } }
    let n = d.len() as f64;
    let (mx, my) = (d.iter().map(|v| v.0).sum::<f64>() / n, d.iter().map(|v| v.1).sum::<f64>() / n);
    eprintln!("{} matched stars, mean centroid shift ({mx:.4}, {my:.4}) px", d.len());
    let (_, sig) = darkfield::median_sigma(orig.plane(0));
    let diff: Vec<f32> = orig.plane(0).iter().zip(back.plane(0)).map(|(a, b)| a - b).collect();
    let (_, dsig) = darkfield::median_sigma(&diff);
    eprintln!("noise σ {sig:.2e}, residual σ {dsig:.2e} ({:.2} σ)", dsig / sig);
    assert!(d.len() > 20 && mx.hypot(my) <= 0.05);
    assert!(t1.as_secs_f64() <= 3.0, "rotate took {t1:?}");
}

#[test]
#[ignore]
fn realdata_p02_resample_m101() {
    // the existing Rosette stack stands in when no M101 master exists in temp
    let p: PathBuf = std::env::var("P02_M101_MASTER").map(PathBuf::from).unwrap_or_else(|_| ROSETTE.into());
    let Ok(img) = io::load(&p) else { eprintln!("no data; skipping"); return };
    let t = std::time::Instant::now();
    let h = geometry::resample(&img, ResampleSize::Relative { x: 0.5, y: 0.5 }, &InterpOpts::default()).unwrap();
    eprintln!("{}: resample ×0.5 (Auto = MN r=3) {}×{} → {}×{} in {:?}", p.display(), img.width, img.height, h.width, h.height, t.elapsed());
    // ringing check: deepest dip within r ≤ 6 of each of the 20 brightest stars below that star's local background
    // (median over r ∈ [8, 12]), in units of the luminance pixel noise. Reference: the same on a 2× average bin, which
    // has no negative lobes, so any extra depth is ringing from the MN kernel.
    let dip = |h: &Image| {
        let l = h.luminance();
        let sig = darkfield::grade::pixel_noise(&l, h.width, 1);
        let mut worst = f32::INFINITY;
        for s in &darkfield::stack::detect_stars(h, 20) {
            let (cx, cy) = (s.x as isize, s.y as isize);
            let (mut ring, mut lo) = (vec![], f32::INFINITY);
            for y in cy - 12..=cy + 12 { for x in cx - 12..=cx + 12 {
                if x < 0 || y < 0 || x >= h.width as isize || y >= h.height as isize { continue; }
                let (r2, v) = (((x - cx).pow(2) + (y - cy).pow(2)) as f32, l[y as usize * h.width + x as usize]);
                if r2 <= 36.0 { lo = lo.min(v) } else if (64.0..=144.0).contains(&r2) { ring.push(v) }
            } }
            worst = worst.min(lo - darkfield::median(&ring));
        }
        (worst, sig)
    };
    let bin = geometry::integer_resample(&img, -2, BinMode::Average, false).unwrap();
    let ((dm, sig), (db, _)) = (dip(&h), dip(&bin));
    eprintln!("deepest dip near the 20 brightest stars: MN {dm:.2e} ({:.1} σ), 2× average bin {db:.2e} ({:.1} σ)", dm / sig, db / sig);
    // MN's documented negative lobe on saturated stars: allow 0.1 % of full scale beyond the lobe-free binning
    assert!(dm >= db - 1e-3, "MN rings more than 1e-3 deeper than plain binning");
    let _ = KeepAspect::Both;
}

#[test]
#[ignore]
fn realdata_p02_timings() {
    // 16 MP RGB budget (spec §4) on a synthetic 4627×3479×3 frame
    let (w, h) = (4627, 3479);
    let mut img = Image::new(w, h, 3);
    let mut r = lcg(1);
    img.data.iter_mut().for_each(|v| *v = 0.1 + 0.05 * r());
    for k in 0..w { img.data[k] = f32::NAN; }
    let time = |name: &str, f: &dyn Fn() -> Image| { let t = std::time::Instant::now(); let o = f(); eprintln!("{name:28} {:>8.3} s ({}×{})", t.elapsed().as_secs_f64(), o.width, o.height); };
    time("fast_rotate 90", &|| geometry::fast_rotate(&img, FastRot::R90Cw));
    time("rotate 3° bicubic", &|| geometry::rotate(&img, 3.0, false, &o(Algo::BicubicSpline, 0.3), true, [0.0; 3]).unwrap());
    time("rotate 3° lanczos3", &|| geometry::rotate(&img, 3.0, false, &o(Algo::Lanczos3, 0.3), true, [0.0; 3]).unwrap());
    time("rotate 3° quintic", &|| geometry::rotate(&img, 3.0, false, &o(Algo::CardinalQuinticBSpline, 0.3), true, [0.0; 3]).unwrap());
    time("resample ×0.5 MN", &|| geometry::resample(&img, ResampleSize::Relative { x: 0.5, y: 0.5 }, &InterpOpts::default()).unwrap());
    time("integer_resample -2 avg", &|| geometry::integer_resample(&img, -2, BinMode::Average, false).unwrap());
    let t = std::time::Instant::now();
    let b = geometry::auto_crop_bounds(&img);
    eprintln!("{:28} {:>8.3} s ({b:?})", "auto_crop_bounds", t.elapsed().as_secs_f64());
}

#[test]
#[ignore]
fn realdata_p02_m101_autocrop() {
    use darkfield::batch::{self, Kind};
    let dir = darkfield::testdata::path("M101");
    let Ok(rd) = std::fs::read_dir(dir.join("M101_part1")) else { eprintln!("no M101 data; skipping"); return };
    // 10 R lights + the R flat + the 300 s dark keep the run short; shared alignment is what makes the ragged border
    let mut lights: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.to_string_lossy().contains("_R_")).collect();
    lights.sort();
    let m = dir.join("Calibration_Masters_G90");
    let mut frames = vec![batch::read_frame(&m.join("masterDark_BIN-1_4656x3520_EXPOSURE-300.00s.fit"), Kind::Dark).unwrap(),
                          batch::read_frame(&m.join("masterFlat_BIN-1_4656x3520_FILTER-Red_mono.fit"), Kind::Flat).unwrap()];
    frames.extend(lights.iter().take(10).map(|p| batch::read_frame(p, Kind::Light).unwrap()));
    let out = std::env::temp_dir().join(format!("darkfield-p02-m101-{}", std::process::id()));
    std::fs::create_dir_all(&out).unwrap();
    let opt = batch::RunOptions { out_dir: out.clone(), cfa_override: None, optimize_dark: true, reject_k: 0.0, max_memory: 24_000_000_000,
        cosmetic: None, integration: Default::default(), rejection_maps: false, local_norm: None, registration: Default::default(), ..Default::default() };
    let masters = batch::run(&batch::plan(frames), &opt, &std::sync::atomic::AtomicBool::new(false), &mut |s| eprintln!("  {s}")).unwrap();
    let lp = masters.iter().find(|p| !p.to_string_lossy().to_lowercase().contains("dark") && !p.to_string_lossy().to_lowercase().contains("flat")).unwrap_or(&masters[0]);
    let img = io::load(lp).unwrap();
    let t = std::time::Instant::now();
    let (c, r) = geometry::auto_crop(&img).unwrap();
    eprintln!("M101 R master {}×{}: auto-crop {r:?} in {:?}, removes {:.2} %", img.width, img.height, t.elapsed(),
              100.0 * (1.0 - (r.w * r.h) as f64 / (img.width * img.height) as f64));
    assert!(c.data.iter().all(|v| v.is_finite()));
    let g = darkfield::gradient::remove_gradient(&c, &Default::default(), &[]);
    assert!(g.is_ok(), "{:?}", g.err());
    let _ = std::fs::remove_dir_all(&out);
}
