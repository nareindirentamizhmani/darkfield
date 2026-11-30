//! Black-box parity test: DarkField cosmetic correction vs the installed PixInsight's CosmeticCorrection,
//! driven only through PixInsight's documented CLI (-n --automation-mode -r=script --force-exit) and PJSR API.
//! Ignored by default: `cargo test --release -- --ignored oracle` (needs PixInsight; skips if absent).
use darkfield::cosmetic::{correct, Defect, Params};
use darkfield::{io, Image};
use std::path::Path;

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";

const JS: &str = r#"
var D = jsArguments[0]; var log = "";
try {
  var cases = JSON.parse(File.readTextFile(D + "/cases.json"));
  for (var i = 0; i < cases.length; ++i) {
    var c = cases[i]; var P = new CosmeticCorrection;
    for (var k in c.params) P[k] = c.params[k];
    if (c.params.useMasterDark) P.masterDarkPath = D + "/" + c.dark;
    P.targetFrames = [[true, D + "/" + c.input]]; P.outputDir = D + "/out_" + c.name; P.overwrite = true;
    try { P.executeGlobal(); log += c.name + " ok\n"; } catch (e) { log += c.name + " ERR " + e + "\n"; }
  }
} catch (e) { log += "TOP " + e + "\n"; }
File.writeTextFile(D + "/runlog.txt", log);
"#;

struct Rng(u32);
impl Rng {
    fn u(&mut self) -> f32 { self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223); (self.0 >> 8) as f32 / (1 << 24) as f32 }
    fn g(&mut self) -> f32 { (-2.0 * self.u().max(1e-12).ln()).sqrt() * (std::f32::consts::TAU * self.u()).cos() }
}

fn scene(w: usize, h: usize, ch: usize, seed: u32, cfa: bool) -> Image {
    let mut r = Rng(seed);
    let mut img = Image::new(w, h, ch);
    for c in 0..ch {
        for y in 0..h {
            for x in 0..w {
                let lvl = if cfa { [0.12, 0.25, 0.25, 0.06][(y % 2) * 2 + x % 2] } else { 0.15 + 0.05 * c as f32 };
                let blob = 0.2 * (-(((x as f32 - 20.0).powi(2) + (y as f32 - 18.0).powi(2)) / 60.0)).exp();
                img.data[c * w * h + y * w + x] = lvl + 0.1 * x as f32 / w as f32 + blob + 0.008 * r.g();
            }
        }
        for _ in 0..25 { let i = (r.u() * (w * h) as f32) as usize; let v = &mut img.data[c * w * h + i]; *v = (*v + (r.u() - 0.5) * 0.5).clamp(0.0, 1.0); }
    }
    img
}

#[test]
#[ignore]
fn oracle_cosmetic_parity() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-cc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Rows only on square frames: PixInsight's row defects on non-square frames are not reproduced (see SPEC).
    let (w, h) = (48, 48);
    let mut imgs = vec![("g", scene(w, h, 1, 90210, false)), ("rgb", scene(w, h, 3, 4242, false)), ("bayer", scene(w, h, 1, 1717, true)), ("ns", scene(57, 43, 1, 2468, false))];
    let mk_dark = |w: usize, h: usize, seed: u32| {
        let mut d = Image::new(w, h, 1);
        let mut r = Rng(seed);
        d.data.iter_mut().for_each(|v| *v = 0.01 + 0.002 * r.u());
        for k in 0..20 { let i = (r.u() * (w * h) as f32) as usize; d.data[i] = if k % 4 == 0 { 0.0 } else { 0.4 }; }
        d
    };
    let mut darks = vec![("dark", mk_dark(w, h, 55)), ("dark_ns", mk_dark(57, 43, 56))];
    // Dark + auto interplay at amount 1: real hot pixels where the dark flags them, each beside a neighbour that is
    // hot only if auto-detect reads dark-fixed pixels; plus diagonal dark pairs (in-place raster order).
    {
        let mut img = scene(w, h, 1, 777, false);
        let mut d = Image::new(w, h, 1);
        d.data.iter_mut().for_each(|v| *v = 0.01);
        for &(x, y) in &[(8, 8), (20, 10), (30, 25), (10, 30), (40, 40)] {
            img.data[y * w + x] = 0.95; d.data[y * w + x] = 0.5;
            img.data[y * w + x + 1] += 0.06;
        }
        for &(x, y) in &[(15, 15), (16, 16), (33, 5), (34, 6)] { img.data[y * w + x] = 0.9; d.data[y * w + x] = 0.5; }
        d.data[17 * w + 17] = 0.0;
        imgs.push(("pairs", img));
        darks.push(("dark_pairs", d));
    }
    for (n, im) in imgs.iter().chain(darks.iter()) { io::write_xisf(im, &dir.join(format!("{n}.xisf"))).unwrap(); }

    let defects = vec![Defect { row: false, pos: 9, range: None }, Defect { row: true, pos: 30, range: Some((2, 40)) }, Defect { row: true, pos: 47, range: None }];
    let dj = r#"[[true,false,9,false,0,0],[true,true,30,true,2,40],[true,true,47,false,0,0]]"#;
    let base = |cfa: bool| Params { cfa, ..Default::default() };
    let all = |c: &str, defects_json: &str| format!("{{{c}\"amount\":0.75,\"useMasterDark\":true,\"hotDarkCheck\":true,\"hotDarkLevel\":0.2,\"coldDarkCheck\":true,\"coldDarkLevel\":0.001,\"useAutoDetect\":true,\"hotAutoCheck\":true,\"hotAutoValue\":1.5,\"useDefectList\":true,\"defects\":{defects_json}}}");
    let all_p = |cfa: bool, defects: Vec<Defect>| Params { amount: 0.75, dark_hot: Some(0.2), dark_cold: Some(0.001), auto_hot: Some(1.5), defects, ..base(cfa) };
    let auto_j = |c: &str| format!("{{{c}\"useAutoDetect\":true,\"hotAutoCheck\":true,\"hotAutoValue\":2.5,\"coldAutoCheck\":true,\"coldAutoValue\":2}}");
    let auto_p = |cfa: bool| Params { auto_hot: Some(2.5), auto_cold: Some(2.0), ..base(cfa) };
    // (case name, input stem, dark stem, PJSR params JSON, our params)
    let mut cases: Vec<(String, &str, &str, String, Params)> = vec![];
    for n in ["g", "rgb", "bayer"] {
        let cfa = n == "bayer";
        let c = if cfa { "\"cfa\":true," } else { "" };
        cases.push((format!("{n}_auto"), n, "dark", auto_j(c), auto_p(cfa)));
        cases.push((format!("{n}_all"), n, "dark", all(c, dj), all_p(cfa, defects.clone())));
    }
    cases.push(("ns_auto".into(), "ns", "dark_ns", auto_j(""), auto_p(false)));
    cases.push(("ns_all".into(), "ns", "dark_ns", all("", "[[true,false,0,false,0,0],[true,false,56,false,0,0],[true,false,30,true,5,40]]"),
        all_p(false, vec![Defect { row: false, pos: 0, range: None }, Defect { row: false, pos: 56, range: None }, Defect { row: false, pos: 30, range: Some((5, 40)) }])));
    cases.push(("pairs".into(), "pairs", "dark_pairs",
        "{\"useMasterDark\":true,\"hotDarkCheck\":true,\"hotDarkLevel\":0.2,\"coldDarkCheck\":true,\"coldDarkLevel\":0.001,\"useAutoDetect\":true,\"hotAutoCheck\":true,\"hotAutoValue\":2}".into(),
        Params { dark_hot: Some(0.2), dark_cold: Some(0.001), auto_hot: Some(2.0), ..Default::default() }));
    let json = format!("[{}]", cases.iter().map(|(name, inp, dk, p, _)| format!("{{\"name\":\"{name}\",\"input\":\"{inp}.xisf\",\"dark\":\"{dk}.xisf\",\"params\":{p}}}")).collect::<Vec<_>>().join(","));
    std::fs::write(dir.join("cases.json"), json).unwrap();
    std::fs::write(dir.join("run.js"), JS).unwrap();
    for (name, ..) in &cases { std::fs::create_dir_all(dir.join(format!("out_{name}"))).unwrap(); }
    std::process::Command::new(PI)
        .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", dir.join("run.js").display(), dir.display()), "--force-exit"])
        .output().unwrap();
    let log = std::fs::read_to_string(dir.join("runlog.txt")).expect("PixInsight did not run the script");
    assert!(!log.contains("ERR") && !log.contains("TOP"), "{log}");

    let mut worst = 0f32;
    for (name, inp, dk, _, p) in &cases {
        let darkr = io::load(&dir.join(format!("{dk}.xisf"))).unwrap();
        let src = io::load(&dir.join(format!("{inp}.xisf"))).unwrap();
        let want = io::load(&dir.join(format!("out_{name}/{inp}_cc.xisf"))).unwrap();
        let (got, n) = correct(&src, Some(&darkr), p).unwrap();
        let flagged = |o: &Image| (0..o.data.len()).filter(|&i| o.data[i] != src.data[i]).collect::<Vec<_>>();
        let (fw, fg) = (flagged(&want), flagged(&got));
        let err = got.data.iter().zip(&want.data).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        eprintln!("{name}: PixInsight changed {}, DarkField changed {} (reported {n}), max |diff| {err:.2e}", fw.len(), fg.len());
        assert_eq!(fw, fg, "{name}: corrected pixel sets differ");
        worst = worst.max(err);
    }
    assert!(worst < 1e-6, "max value difference {worst}");
    let _ = std::fs::remove_dir_all(&dir);
}
