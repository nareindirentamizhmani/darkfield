//! Black-box parity: DarkField LinearFit, LRGBCombination and ChannelExtraction vs PixInsight 1.9.6, run headless
//! on synthetic images (harness pattern: research/oracle/tools/narrowband.py; findings: research/oracle/narrowband.md).
//! Ignored by default: `cargo test --release -- --ignored oracle_narrowband --nocapture`.
use darkfield::narrowband::{self, ColorSpace, LrgbParams};
use darkfield::progress::Progress;
use darkfield::synth::Rng;
use darkfield::{io, Image};
use std::path::{Path, PathBuf};

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";
const W: usize = 96;
const H: usize = 64;
const N: usize = W * H;

const JS: &str = r#"
var D = jsArguments[0]; var log = "";
try {
  var cases = JSON.parse(File.readTextFile(D + "/cases.json"));
  for (var i = 0; i < cases.length; ++i) {
    var c = cases[i];
    try {
      for (var j = 0; j < c.open.length; ++j) { var w = ImageWindow.open(D + "/" + c.open[j] + ".xisf")[0]; w.mainView.id = c.open[j]; }
      var P = eval("new " + c.proc);
      for (var k in c.params) P[k] = c.params[k];
      var ok = P.executeOn(View.viewById(c.target));
      var ws = ImageWindow.windows;
      for (var j = 0; j < ws.length; ++j) ws[j].saveAs(D + "/o_" + c.name + "_" + ws[j].mainView.id + ".xisf", false, false, false, false);
      for (var j = 0; j < ws.length; ++j) ws[j].forceClose();
      log += c.name + " ok " + ok + "\n";
    } catch (e) { log += c.name + " ERR " + e + "\n"; var ws = ImageWindow.windows; for (var j = 0; j < ws.length; ++j) ws[j].forceClose(); }
  }
} catch (e) { log += "TOP " + e + "\n"; }
File.writeTextFile(D + "/runlog.txt", log);
"#;

fn img(planes: &[Vec<f32>]) -> Image { let mut m = Image::new(W, H, planes.len()); m.data = planes.concat(); m }

fn ref_field(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let stars: Vec<(f32, f32, f32)> = (0..20).map(|_| (5.0 + r.uniform() as f32 * 86.0, 5.0 + r.uniform() as f32 * 54.0, 0.2 + 0.6 * r.uniform() as f32)).collect();
    (0..N).map(|i| {
        let (x, y) = ((i % W) as f32, (i / W) as f32);
        let mut v = 0.08 + 0.15 * x / W as f32 + 0.05 * y / H as f32;
        for &(sx, sy, a) in &stars { v += a * (-((x - sx).powi(2) + (y - sy).powi(2)) / 4.5).exp(); }
        (v + 0.005 * r.normal() as f32).clamp(0.0, 1.0)
    }).collect()
}

fn run(dir: &Path, cases: &[String]) -> String {
    std::fs::write(dir.join("cases.json"), format!("[{}]", cases.join(","))).unwrap();
    std::fs::write(dir.join("run.js"), JS).unwrap();
    // another headless instance may hold the lock: retry once
    for _ in 0..2 {
        std::process::Command::new(PI)
            .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", dir.join("run.js").display(), dir.display()), "--force-exit"])
            .output().unwrap();
        if let Ok(l) = std::fs::read_to_string(dir.join("runlog.txt")) { return l; }
    }
    panic!("PixInsight did not run");
}

fn load(dir: &Path, name: &str) -> Image { io::load(&dir.join(format!("o_{name}.xisf"))).unwrap_or_else(|e| panic!("{name}: {e}")) }
fn maxdiff(a: &[f32], b: &[f32]) -> f32 { a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max) }

fn setup(tag: &str) -> Option<PathBuf> {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return None; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-nb-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Some(dir)
}

#[test]
#[ignore]
fn oracle_narrowband_linearfit() {
    let Some(dir) = setup("lf") else { return };
    let mut r = Rng::new(99);
    let rf = ref_field(1);
    let tgt: Vec<f32> = rf.iter().map(|v| (0.03 + 0.6 * v + 0.005 * r.normal() as f32).clamp(0.0, 1.0)).collect();
    let noisy: Vec<f32> = rf.iter().map(|v| (0.03 + 0.6 * v + 0.05 * r.normal() as f32).clamp(0.0, 1.0)).collect();
    let satref: Vec<f32> = rf.iter().map(|&v| if r.uniform() < 0.05 { 0.93 + 0.07 * r.uniform() as f32 } else { v }).collect();
    let (r2, r3) = (ref_field(2), ref_field(3));
    let rgbtgt = [rf.iter().map(|v| 0.03 + 0.6 * v).collect::<Vec<_>>(), r2.iter().map(|v| 0.01 + 0.9 * v).collect(), r3.iter().map(|v| 0.05 + 0.4 * v).collect()];
    let inputs = [("ref", img(&[rf.clone()])), ("tgt", img(&[tgt])), ("noisy", img(&[noisy])), ("satref", img(&[satref])),
        ("rgbref", img(&[rf, r2, r3])), ("rgbtgt", img(&rgbtgt))];
    for (n, im) in &inputs { io::write_xisf(im, &dir.join(format!("{n}.xisf"))).unwrap(); }
    // (case, target, reference, lo, hi, tolerance)
    let cases = [("lf1", "tgt", "ref", 0.0, 0.92, 1e-5), ("lf1n", "noisy", "ref", 0.0, 0.92, 1e-5), ("lf1r", "ref", "tgt", 0.0, 0.92, 1e-5),
        ("lf2r", "tgt", "satref", 0.0, 0.92, 1e-4), ("lf3", "rgbtgt", "rgbref", 0.0, 0.92, 1e-5),
        // rejection windows inside the data: the fit differs by ~1e-4 (unresolved, research/oracle/narrowband.md)
        ("lf2lo", "tgt", "ref", 0.2, 0.92, 2e-3), ("lf2hi", "tgt", "ref", 0.0, 0.3, 2e-3)];
    let json: Vec<String> = cases.iter().map(|(n, t, rf, lo, hi, _)| format!(
        "{{\"name\":\"{n}\",\"open\":[\"{rf}\",\"{t}\"],\"target\":\"{t}\",\"proc\":\"LinearFit\",\"params\":{{\"referenceViewId\":\"{rf}\",\"rejectLow\":{lo},\"rejectHigh\":{hi}}}}}")).collect();
    let mut json = json;
    json.push("{\"name\":\"lf3m\",\"open\":[\"ref\",\"rgbtgt\"],\"target\":\"rgbtgt\",\"proc\":\"LinearFit\",\"params\":{\"referenceViewId\":\"ref\"}}".into());
    let log = run(&dir, &json);
    assert!(!log.contains("ERR") && !log.contains("TOP"), "{log}");
    assert!(log.contains("lf3m ok false"), "U2: PixInsight refuses a mono reference for an RGB target: {log}");
    let get = |k: &str| &inputs.iter().find(|(n, _)| *n == k).unwrap().1;
    let mut fails = vec![];
    for (n, t, rf, lo, hi, tol) in cases {
        let pi = load(&dir, &format!("{n}_{t}"));
        let (ours, ab) = narrowband::linear_fit(get(t), get(rf), lo, hi, Progress::none()).unwrap();
        let d = maxdiff(&ours.data, &pi.data);
        eprintln!("{n:6} max |DarkField − PixInsight| = {d:.2e} (tol {tol:.0e}), fit {ab:?}");
        if d > tol as f32 { fails.push(format!("{n}: {d:.2e}")); }
    }
    assert!(fails.is_empty(), "{fails:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn chart(r: &mut Rng) -> Image {
    let special = [(0.0, 0.0, 0.0), (1.0, 1.0, 1.0), (0.5, 0.5, 0.5), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0), (1.0, 1.0, 0.0),
        (0.0, 1.0, 1.0), (1.0, 0.0, 1.0), (0.2, 0.2, 0.2), (0.9, 0.1, 0.1), (0.6, 0.6, 0.1)];
    let px: Vec<(f32, f32, f32)> = (0..N).map(|i| special.get(i).copied().unwrap_or_else(|| (r.uniform() as f32, r.uniform() as f32, r.uniform() as f32))).collect();
    img(&[px.iter().map(|p| p.0).collect(), px.iter().map(|p| p.1).collect(), px.iter().map(|p| p.2).collect()])
}

#[test]
#[ignore]
fn oracle_narrowband_extract() {
    let Some(dir) = setup("ce") else { return };
    let ch = chart(&mut Rng::new(5));
    io::write_xisf(&ch, &dir.join("chart.xisf")).unwrap();
    let spaces = [ColorSpace::Rgb, ColorSpace::Xyz, ColorSpace::Lab, ColorSpace::Lch, ColorSpace::Hsv, ColorSpace::Hsi];
    let json: Vec<String> = (0..6).map(|k| format!("{{\"name\":\"ce{k}\",\"open\":[\"chart\"],\"target\":\"chart\",\"proc\":\"ChannelExtraction\",\"params\":{{\"colorSpace\":{k}}}}}")).collect();
    let log = run(&dir, &json);
    assert!(!log.contains("ERR") && !log.contains("TOP"), "{log}");
    let mut fails = vec![];
    for (k, cs) in spaces.iter().enumerate() {
        for (suf, ours) in narrowband::extract_channels(&ch, *cs).unwrap() {
            let pi = load(&dir, &format!("ce{k}_chart{suf}"));
            // hue of an exact grey is undefined: PixInsight returns 158.2° there (rounding residue), DarkField 0
            let grey = |i: usize| { let n = W * H; let (r, g, b) = (ch.data[i], ch.data[n + i], ch.data[2 * n + i]); r == g && g == b };
            let d = ours.data.iter().zip(&pi.data).enumerate().filter(|(i, _)| !(suf == "_h" && grey(*i))).map(|(_, (x, y))| (x - y).abs()).fold(0.0, f32::max);
            eprintln!("{cs:?}{suf:4} max diff {d:.2e}");
            if d > 1e-5 { fails.push(format!("{cs:?}{suf}: {d:.2e}")); }
        }
    }
    assert!(fails.is_empty(), "{fails:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore]
fn oracle_narrowband_lrgb() {
    let Some(dir) = setup("lr") else { return };
    let mut r = Rng::new(7);
    let ch = chart(&mut r);
    let lum = img(&[(0..N).map(|_| r.uniform() as f32).collect()]);
    let own = narrowband::extract_channels(&ch, ColorSpace::Lab).unwrap().remove(0).1;
    // chroma-noise image for the NR cases, with its own L*
    // (stars + gradient + colour noise: exact; pure colour noise: protected layers differ, see narrowband.md)
    let base = ref_field(4);
    let cn = img(&(0..3).map(|k| base.iter().map(|v| (0.3 * v + 0.2 + 0.03 * k as f32 + 0.04 * r.normal() as f32).clamp(0.0, 1.0)).collect()).collect::<Vec<_>>());
    let cnl = narrowband::extract_channels(&cn, ColorSpace::Lab).unwrap().remove(0).1;
    let pn = img(&(0..3).map(|k| (0..N).map(|_| (0.3 + 0.03 * k as f32 + 0.04 * r.normal() as f32).clamp(0.0, 1.0)).collect()).collect::<Vec<_>>());
    let pnl = narrowband::extract_channels(&pn, ColorSpace::Lab).unwrap().remove(0).1;
    for (n, im) in [("chart", &ch), ("lum", &lum), ("own", &own), ("cn", &cn), ("cnl", &cnl), ("pn", &pn), ("pnl", &pnl)] { io::write_xisf(im, &dir.join(format!("{n}.xisf"))).unwrap(); }
    let p = |w: [f32; 4], ml: f32, mc: f32, nr: Option<(usize, usize)>| LrgbParams { weights: w, m_l: ml, m_c: mc, clip_highlights: true, chroma_nr: nr };
    let one = [1.0f32; 4];
    // (case, rgb, L, params, tol); the PJSR channels table is [R, G, B, L] ([oracle])
    let cases = [("own", "chart", "own", p(one, 0.5, 0.5, None), 1e-5), ("rand", "chart", "lum", p(one, 0.5, 0.5, None), 1e-5),
        ("ml3", "chart", "lum", p(one, 0.3, 0.5, None), 1e-5), ("ml7", "chart", "lum", p(one, 0.7, 0.5, None), 1e-5),
        ("mc3", "chart", "lum", p(one, 0.5, 0.3, None), 1e-5), ("mc7", "chart", "lum", p(one, 0.5, 0.7, None), 1e-5),
        ("wr", "chart", "lum", p([1.0, 0.5, 1.0, 1.0], 0.5, 0.5, None), 1e-5), ("wg", "chart", "lum", p([1.0, 1.0, 0.5, 1.0], 0.5, 0.5, None), 1e-5),
        ("wl", "chart", "lum", p([0.5, 1.0, 1.0, 1.0], 0.5, 0.5, None), 1e-5),
        // protected layers > 0: deterministic but content-dependent difference (exact on pure noise and on the round-2
        // field, ≤ 3.6e-2 here); unresolved, research/oracle/narrowband.md "LR4"
        ("nr42", "cn", "cnl", p(one, 0.5, 0.5, Some((4, 2))), 5e-2), ("nr31", "cn", "cnl", p(one, 0.5, 0.5, Some((3, 1))), 5e-2),
        ("nr20", "cn", "cnl", p(one, 0.5, 0.5, Some((2, 0))), 1e-5),
        ("pn42", "pn", "pnl", p(one, 0.5, 0.5, Some((4, 2))), 1e-5), ("pn40", "pn", "pnl", p(one, 0.5, 0.5, Some((4, 0))), 1e-5)];
    let json: Vec<String> = cases.iter().map(|(n, rgb, l, q, _)| {
        let [wl, wr, wg, wb] = q.weights;
        let (nr, rm, pr) = q.chroma_nr.map_or((false, 4, 2), |(a, b)| (true, a, b));
        format!("{{\"name\":\"{n}\",\"open\":[\"{l}\",\"{rgb}\"],\"target\":\"{rgb}\",\"proc\":\"LRGBCombination\",\"params\":{{\"channels\":[[false,\"\",{wr}],[false,\"\",{wg}],[false,\"\",{wb}],[true,\"{l}\",{wl}]],\"mL\":{},\"mc\":{},\"noiseReduction\":{nr},\"layersRemoved\":{rm},\"layersProtected\":{pr}}}}}", q.m_l, q.m_c)
    }).collect();
    let log = run(&dir, &json);
    assert!(!log.contains("ERR") && !log.contains("TOP"), "{log}");
    let get = |k: &str| match k { "chart" => &ch, "lum" => &lum, "own" => &own, "cn" => &cn, "cnl" => &cnl, "pn" => &pn, _ => &pnl };
    let mut fails = vec![];
    for (n, rgb, l, q, tol) in &cases {
        let pi = load(&dir, &format!("{n}_{rgb}"));
        let ours = narrowband::lrgb_combine(get(l), get(rgb), q, Progress::none()).unwrap();
        let d = maxdiff(&ours.data, &pi.data);
        eprintln!("{n:5} max |DarkField − PixInsight| = {d:.2e} (tol {tol:.0e})");
        if d > *tol as f32 { fails.push(format!("{n}: {d:.2e}")); }
    }
    assert!(fails.is_empty(), "{fails:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
