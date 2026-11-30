//! Black-box Debayer parity (P06 rungs V0–V6, XT1) against the installed PixInsight 1.9.6, through its documented
//! CLI and the PJSR Debayer process (`research/oracle/tools/debayer.js`). Findings: `research/oracle/debayer.md`.
//! Ignored: `cargo test --release -- --ignored oracle_debayer --nocapture` (skips if PixInsight is absent).
use darkfield::debayer::{debayer, Method};
use darkfield::{io, Cfa, Image};
use std::path::Path;

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";
// The PJSR driver lives in the private research/ folder. Absent in the public repo: tests skip.
const JS_PATH: &str = "research/oracle/tools/debayer.js";
const XT: &str = "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG";

fn lcg(seed: u32) -> impl FnMut() -> f32 { let mut s = seed; move || { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 } }
fn chan(c: u8) -> usize { match c { b'R' => 0, b'G' => 1, _ => 2 } }
fn mosaic(w: usize, h: usize, cfa: &Cfa, f: &dyn Fn(usize, usize, usize) -> f32) -> Image {
    let mut m = Image::new(w, h, 1);
    for y in 0..h { for x in 0..w { m.data[y * w + x] = f(chan(cfa.at(x, y)), x, y); } }
    m.cfa = Some(cfa.clone());
    m
}

struct Stat { max_all: f32, max_int: f32, rms_int: f64, n_int: usize }
fn compare(a: &Image, b: &Image, border: usize) -> Stat {
    let (w, h) = (a.width, a.height);
    let (mut ma, mut mi, mut s, mut n) = (0f32, 0f32, 0f64, 0);
    for c in 0..3 { for y in 0..h { for x in 0..w {
        let (p, q) = (a.data[c * w * h + y * w + x], b.data[c * w * h + y * w + x]);
        let d = if p.is_nan() && q.is_nan() { 0.0 } else { (p - q).abs() };
        ma = ma.max(d);
        if x >= border && y >= border && x + border < w && y + border < h { mi = mi.max(d); s += (d as f64).powi(2); n += 1; }
    }}}
    Stat { max_all: ma, max_int: mi, rms_int: (s / n.max(1) as f64).sqrt(), n_int: n }
}

#[test]
#[ignore]
fn oracle_debayer_v0_v6_xt1() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-debayer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // PixInsight bayerPattern codes (process-parameters.md): RGGB 1, BGGR 2, GBRG 3, GRBG 4; method SuperPixel 0, Bilinear 1, VNG 2
    let phases = [("RGGB", 1), ("BGGR", 2), ("GBRG", 3), ("GRBG", 4)];
    let ramp = |c: usize, x: usize, y: usize| 0.1 + 0.006 * (c as f32 + 1.0) * x as f32 + 0.004 * (3.0 - c as f32) * y as f32;
    let k = [0.2f32, 0.5, 0.3];
    let mut cases: Vec<(String, Image, Cfa, Method, i32, usize)> = vec![]; // name, input, cfa, method, pi pattern, border
    for (pn, code) in phases {
        let cfa = Cfa::bayer(pn).unwrap();
        let mut r = lcg(code as u32 * 7 + 1);
        let noise: Vec<f32> = (0..64 * 48).map(|_| 0.05 + 0.9 * r()).collect();
        let imp = |site: (usize, usize)| move |c: usize, x: usize, y: usize| if (x, y) == site { 0.9 } else { k[c] };
        let edge = |ang: f32| move |_c: usize, x: usize, y: usize| { let (s, co) = ang.to_radians().sin_cos(); if (x as f32 - 16.0) * co + (y as f32 - 12.0) * s < 0.0 { 0.15 } else { 0.75 } };
        let ins: Vec<(&str, Image, Vec<(Method, i32)>, usize)> = vec![
            ("v0ramp", mosaic(30, 22, &cfa, &ramp), vec![(Method::Bilinear, 1), (Method::Vng, 2), (Method::Superpixel, 0)], 2),
            ("v1const", mosaic(30, 22, &cfa, &|c, _, _| k[c]), vec![(Method::Vng, 2)], 0),
            ("v3imp00", mosaic(31, 23, &cfa, &imp((14, 10))), vec![(Method::Vng, 2)], 2),
            ("v3imp10", mosaic(31, 23, &cfa, &imp((15, 10))), vec![(Method::Vng, 2)], 2),
            ("v3imp01", mosaic(31, 23, &cfa, &imp((14, 11))), vec![(Method::Vng, 2)], 2),
            ("v3imp11", mosaic(31, 23, &cfa, &imp((15, 11))), vec![(Method::Vng, 2)], 2),
            ("v4e0", mosaic(32, 24, &cfa, &edge(0.0)), vec![(Method::Vng, 2)], 2),
            ("v4e45", mosaic(32, 24, &cfa, &edge(45.0)), vec![(Method::Vng, 2)], 2),
            ("v4e90", mosaic(32, 24, &cfa, &edge(90.0)), vec![(Method::Vng, 2)], 2),
            ("v4e135", mosaic(32, 24, &cfa, &edge(135.0)), vec![(Method::Vng, 2)], 2),
            ("v5noise", mosaic(64, 48, &cfa, &|_, x, y| noise[y * 64 + x]), vec![(Method::Vng, 2), (Method::Bilinear, 1), (Method::Superpixel, 0)], 2),
            ("v5odd", mosaic(63, 47, &cfa, &|_, x, y| noise[y * 64 + x]), vec![(Method::Vng, 2), (Method::Superpixel, 0)], 2),
        ];
        for (n, img, ms, b) in ins { for (m, mc) in ms { cases.push((format!("{n}_{pn}_{m:?}"), img.clone(), cfa.clone(), m, code, b)); let _ = mc; } }
    }
    // XT1: 6×6 X-Trans, ramp + noise, pattern from the image's ColorFilterArray (doc: X-Trans pattern from image properties)
    let xt = Cfa::parse(XT, 6, 6).unwrap();
    let mut r = lcg(99);
    let noise: Vec<f32> = (0..36 * 36).map(|_| 0.05 + 0.9 * r()).collect();
    cases.push(("xt1ramp".into(), mosaic(36, 36, &xt, &ramp), xt.clone(), Method::Vng, 0, 2));
    cases.push(("xt1noise".into(), mosaic(36, 36, &xt, &|_, x, y| noise[y * 36 + x]), xt.clone(), Method::Vng, 0, 2));
    let mcode = |m: Method| match m { Method::Superpixel => 0, Method::Bilinear => 1, Method::Vng => 2 };
    let mut js = vec![];
    for (n, img, _, m, code, _) in &cases {
        io::write_xisf(img, &dir.join(format!("{n}.xisf"))).unwrap();
        let xt = if n.starts_with("xt1") { format!(", \"xtrans\": \"{XT}\"") } else { String::new() };
        js.push(format!("{{\"in\": \"{n}.xisf\", \"out\": \"pi_{n}.xisf\", \"pattern\": {code}, \"method\": {}{xt}}}", mcode(*m)));
    }
    std::fs::write(dir.join("cases.json"), format!("[{}]", js.join(",\n"))).unwrap();
    let Ok(js) = std::fs::read_to_string(JS_PATH) else { eprintln!("research/ driver absent; skipping"); return; };
    std::fs::write(dir.join("run.js"), js).unwrap();
    std::process::Command::new(PI)
        .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", dir.join("run.js").display(), dir.display()), "--force-exit"])
        .output().unwrap();
    let log = std::fs::read_to_string(dir.join("runlog.txt")).expect("PixInsight did not run");
    eprintln!("{}", log.lines().next().unwrap_or(""));
    eprintln!("{:<26} {:>10} {:>10} {:>10} {:>6}", "case", "max all", "max int", "rms int", "n");
    let mut res = vec![];
    for (n, img, cfa, m, _, b) in &cases {
        let Ok(pi) = io::load(&dir.join(format!("pi_{n}.xisf"))) else { eprintln!("{n:<26} PixInsight failed: {}", log.lines().find(|l| l.contains(n.as_str())).unwrap_or("?")); continue };
        let ours = debayer(img, cfa, *m).unwrap();
        if (pi.width, pi.height) != (ours.width, ours.height) { eprintln!("{n:<26} size PI {}x{} vs ours {}x{}", pi.width, pi.height, ours.width, ours.height); continue; }
        let s = compare(&ours, &pi, *b);
        eprintln!("{n:<26} {:>10.2e} {:>10.2e} {:>10.2e} {:>6}", s.max_all, s.max_int, s.rms_int, s.n_int);
        if std::env::var("P06_DUMP").is_ok() && (n.starts_with("v3imp10_RGGB") || n.starts_with("v4e0_RGGB")) {
            let np = pi.width * pi.height;
            for c in 0..3 { for y in 2..pi.height - 2 { for x in 2..pi.width - 2 { let (a, b) = (pi.data[c * np + y * pi.width + x], ours.data[c * np + y * pi.width + x]);
                if (a - b).abs() > 1e-5 { eprintln!("   c{c} ({x},{y}) site {} PI {a:.5} ours {b:.5}", cfa.at(x, y) as char); } } } }
        }
        if std::env::var("P06_DUMP").is_ok() && n.starts_with("v0ramp_RGGB_Vng") {
            for c in 0..3 { eprintln!("  c{c} PI−truth / ours−truth rows 8..12, cols 10..16:");
                for y in 8..12 { let row: Vec<String> = (10..16).map(|x| format!("{:+.4}/{:+.4}", pi.data[c * pi.width * pi.height + y * pi.width + x] - ramp(c, x, y), ours.data[c * pi.width * pi.height + y * pi.width + x] - ramp(c, x, y))).collect(); eprintln!("   {}", row.join(" ")); } }
        }
        if n.starts_with("v5noise") && n.ends_with("Vng") {
            // round 3: interior RMS by CFA site and output channel
            let np = pi.width * pi.height;
            let mut line = String::new();
            for site in [b'R', b'G', b'B'] { for c in 0..3 {
                let (mut q, mut k) = (0f64, 0);
                for y in 2..pi.height - 2 { for x in 2..pi.width - 2 { if cfa.at(x, y) == site { q += ((pi.data[c * np + y * pi.width + x] - ours.data[c * np + y * pi.width + x]) as f64).powi(2); k += 1; } } }
                line += &format!(" {}→c{c} {:.1e}", site as char, (q / k as f64).sqrt());
            }}
            eprintln!("   by site:{line}");
        }
        res.push((n.clone(), s));
    }
    let get = |p: &str| res.iter().filter(|(n, _)| n.starts_with(p)).collect::<Vec<_>>();
    // rungs asserted exact: V0 bilinear/superpixel interior, V1 constants, V6 superpixel (V5 superpixel)
    for (n, s) in get("v0ramp").into_iter().chain(get("v1const")) {
        if n.ends_with("Vng") && n.starts_with("v0") { continue; }
        assert!(s.max_int < 1e-5, "{n}: {}", s.max_int);
    }
    for (n, s) in res.iter().filter(|(n, _)| n.ends_with("Superpixel")) { assert!(s.max_all < 1e-5, "{n}: {}", s.max_all); }
    let _ = std::fs::remove_dir_all(&dir);
}
