//! Black-box format parity (P05a rungs T1, T2, T3, W1) against the installed PixInsight, driven only through its
//! documented CLI and the PJSR FileFormatInstance API (`research/oracle/tools/formats.js`).
//! Ignored by default: `cargo test --release -- --ignored oracle_formats --nocapture` (skips if PixInsight is absent).
use darkfield::fits_write::{fits_bytes, FitsBitpix};
use darkfield::raster::{read_jpeg, read_png, read_tiff, write_jpeg, write_png, write_tiff, Depth, ExportOptions, TiffCompression};
use darkfield::{io, Cfa, Image};
use std::path::Path;

const PI: &str = "/Applications/PixInsight/PixInsight.app/Contents/MacOS/PixInsight";
// The PJSR driver lives in the private research/ folder. Absent in the public repo: tests skip.
const JS_PATH: &str = "research/oracle/tools/formats.js";

/// Ramp + RGB checker on the 16-bit grid; one hot pixel at the top-left marks orientation.
fn scene(c: usize, levels: f32) -> Image {
    let (w, h) = (24, 17);
    let mut img = Image::new(w, h, c);
    for ch in 0..c {
        for y in 0..h {
            for x in 0..w {
                let chk = if (x / 4 + y / 4) % 2 == 0 { 0.3 } else { 0.0 };
                let v = (x as f32 / (w - 1) as f32) * 0.6 + chk + 0.03 * ch as f32;
                img.data[ch * w * h + y * w + x] = (v.min(1.0) * levels).round() / levels;
            }
        }
        img.data[ch * w * h] = 1.0;
    }
    img
}

fn diff(a: &[f32], b: &[f32]) -> f32 { a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max) }
fn psnr(a: &[f32], b: &[f32]) -> f64 {
    let mse = a.iter().zip(b).map(|(x, y)| ((x - y) as f64).powi(2)).sum::<f64>() / a.len() as f64;
    10.0 * (1.0 / mse.max(1e-300)).log10()
}

#[test]
#[ignore]
fn oracle_formats_raster_t1_t2_fits_w1() {
    if !Path::new(PI).exists() { eprintln!("PixInsight not installed; skipping"); return; }
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-formats-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let d = |n: &str| dir.join(n);

    // T1 / W1 inputs: our writers.
    let (g8, g16, rgb16) = (scene(1, 255.0), scene(1, 65535.0), scene(3, 65535.0));
    let mut f32i = scene(3, 65535.0);
    f32i.data[5] = 0.123_456_79;
    let mut cfa = scene(1, 65535.0);
    cfa.cfa = Some(Cfa::bayer("RGGB").unwrap());
    let raw = ExportOptions { tiff_compression: TiffCompression::None, ..Default::default() };
    let mut ours: Vec<(&str, Image)> = vec![];
    write_tiff(&g8, &d("t8.tif"), &raw).unwrap(); ours.push(("t8.tif", g8.clone()));
    write_tiff(&rgb16, &d("t16.tif"), &ExportOptions { depth: Depth::U16, ..Default::default() }).unwrap(); ours.push(("t16.tif", rgb16.clone()));
    write_tiff(&rgb16, &d("t16lzw.tif"), &ExportOptions { depth: Depth::U16, tiff_compression: TiffCompression::Lzw, ..Default::default() }).unwrap(); ours.push(("t16lzw.tif", rgb16.clone()));
    write_tiff(&f32i, &d("t32f.tif"), &ExportOptions { depth: Depth::F32, ..Default::default() }).unwrap(); ours.push(("t32f.tif", f32i.clone()));
    write_png(&g8, &d("p8.png"), &ExportOptions::default()).unwrap(); ours.push(("p8.png", g8.clone()));
    write_png(&rgb16, &d("p16.png"), &ExportOptions { depth: Depth::U16, ..Default::default() }).unwrap(); ours.push(("p16.png", rgb16.clone()));
    write_jpeg(&scene(3, 255.0), &d("j100.jpg"), &ExportOptions { jpeg_quality: 100, ..Default::default() }).unwrap();
    let j100 = read_jpeg(&std::fs::read(d("j100.jpg")).unwrap()).unwrap(); ours.push(("j100.jpg", j100));
    for (n, img, bp) in [("f32.fits", &f32i, FitsBitpix::F32), ("f16.fits", &g16, FitsBitpix::I16), ("f8.fits", &g8, FitsBitpix::U8), ("fcfa.fits", &cfa, FitsBitpix::F32)] {
        std::fs::write(d(n), fits_bytes(img, bp)).unwrap();
        ours.push((n, img.clone()));
    }
    // W1 phase: flat-colour mosaics R=0.9 G=0.5 B=0.1, odd and even heights, every 2×2 Bayer pattern.
    let mut mosaics = vec![];
    for (h, p) in [16, 17].into_iter().flat_map(|h| ["RGGB", "GBRG", "BGGR", "GRBG"].map(|p| (h, p))) {
        let mut m = Image::new(20, h, 1);
        let c = Cfa::bayer(p).unwrap();
        for y in 0..h { for x in 0..20 { m.data[y * 20 + x] = match c.at(x, y) { b'R' => 0.9, b'G' => 0.5, _ => 0.1 }; } }
        m.cfa = Some(c);
        let n = format!("mos_{p}_{h}.fits");
        std::fs::write(d(&n), fits_bytes(&m, FitsBitpix::F32)).unwrap();
        mosaics.push(n);
    }
    // T2/T3 inputs: PixInsight writes from a known XISF.
    io::write_xisf(&rgb16, &d("ref.xisf")).unwrap();
    let writes = [("pi8.tif", 8, false), ("pi16.tif", 16, false), ("pi32f.tif", 32, true), ("pi8.png", 8, false), ("pi16.png", 16, false), ("pi.jpg", 8, false)];
    let cases = format!(
        "{{\"read\":[{}],\"write\":[{}],\"debayer\":[{}]}}",
        ours.iter().map(|(n, _)| format!("{{\"in\":\"{n}\"}}")).collect::<Vec<_>>().join(","),
        writes.iter().map(|(o, b, f)| format!("{{\"src\":\"ref.xisf\",\"out\":\"{o}\",\"bits\":{b},\"float\":{f}}}")).collect::<Vec<_>>().join(","),
        mosaics.iter().map(|n| format!("{{\"in\":\"{n}\"}}")).collect::<Vec<_>>().join(","),
    );
    std::fs::write(d("cases.json"), cases).unwrap();
    let Ok(js) = std::fs::read_to_string(JS_PATH) else { eprintln!("research/ driver absent; skipping"); return; };
    std::fs::write(d("formats.js"), js).unwrap();
    let st = std::process::Command::new(PI)
        .args(["-n", "--automation-mode", "--no-focus-stealing", &format!("-r={},{}", d("formats.js").display(), dir.display()), "--force-exit"])
        .output().unwrap();
    let log = std::fs::read_to_string(d("runlog.txt")).unwrap_or_else(|_| panic!("no runlog; PixInsight status {:?}", st.status));
    eprintln!("--- PixInsight runlog ---\n{log}");

    let mut fails = vec![];
    eprintln!("--- T1/W1: PixInsight reads our files (max |Δ| after its Float32 XISF) ---");
    for (n, img) in &ours {
        let p = d(&format!("pi_{n}.xisf"));
        let Ok(b) = std::fs::read(&p) else { fails.push(format!("{n}: PixInsight did not write {}", p.display())); continue };
        let pi = io::read_xisf(&b).unwrap();
        if (pi.width, pi.height, pi.channels) != (img.width, img.height, img.channels) {
            fails.push(format!("{n}: geometry {}x{}x{}", pi.width, pi.height, pi.channels));
            continue;
        }
        let dm = diff(&pi.data, &img.data);
        if *n == "j100.jpg" {
            // Two JPEG decoders of the same file may differ by an LSB (IDCT/colour rounding, T.81 Annex A tolerance): PSNR rung.
            let q = psnr(&pi.data, &img.data);
            eprintln!("{n}: PixInsight decode vs ours PSNR {q:.2} dB, max|Δ| {dm:.3e}");
            if q < 45.0 { fails.push(format!("{n}: PSNR {q:.2} dB")); }
            continue;
        }
        let tol = match *n { "t8.tif" | "p8.png" | "f8.fits" => 0.5 / 255.0, _ => 1e-6 };
        eprintln!("{n}: max|Δ| {dm:.3e} (tol {tol:.1e}), top-left marker {} (ours {})", pi.data[0], img.data[0]);
        if dm > tol { fails.push(format!("{n}: max|Δ| {dm:.3e}")); }
    }
    eprintln!("--- W1 phase: PixInsight Debayer (Auto) of our CFA FITS, interior mean per channel ---");
    for n in &mosaics {
        let Ok(b) = std::fs::read(d(&format!("deb_{n}.xisf"))) else { fails.push(format!("{n}: no debayer output")); continue };
        let rgb = io::read_xisf(&b).unwrap();
        let (w, h) = (rgb.width, rgb.height);
        let mean: Vec<f32> = (0..3).map(|c| {
            let v: Vec<f32> = (2..h - 2).flat_map(|y| (2..w - 2).map(move |x| (x, y))).map(|(x, y)| rgb.data[c * w * h + y * w + x]).collect();
            v.iter().sum::<f32>() / v.len() as f32
        }).collect();
        eprintln!("{n}: mean RGB {mean:.3?} (expect [0.9, 0.5, 0.1])");
        if diff(&mean, &[0.9, 0.5, 0.1]) > 0.02 { fails.push(format!("{n}: debayered colour {mean:?}")); }
    }
    eprintln!("--- T2/T3: we read PixInsight's files (vs the 16-bit source) ---");
    for (o, bits, _) in writes {
        let Ok(b) = std::fs::read(d(o)) else { fails.push(format!("{o}: not written")); continue };
        let img = match o.rsplit('.').next() { Some("tif") => read_tiff(&b), Some("png") => read_png(&b), _ => read_jpeg(&b) };
        let Ok(mut img) = img else { fails.push(format!("{o}: our reader failed: {:?}", img.err())); continue };
        let tag = img.keyword("ASDISPLY").map(str::to_string);
        img.keywords.retain(|(k, _)| k != "ASDISPLY");
        let levels = if bits == 8 { 255.0 } else { 65535.0 };
        let expect: Vec<f32> = rgb16.data.iter().map(|v| (v * levels).round() / levels).collect();
        let dm = diff(&img.data, &expect);
        if o == "pi.jpg" {
            // U-TIF2: record PixInsight's default JPEG quality / sampling from DQT and SOF.
            let dqt = b.windows(2).position(|w| w == [0xFF, 0xDB]).map(|p| b[p + 5..p + 69].to_vec());
            let sof = b.windows(2).position(|w| w == [0xFF, 0xC0] || w == [0xFF, 0xC2]).map(|p| (b[p + 1], b[p + 10..p + 19].to_vec()));
            eprintln!("{o}: PSNR {:.2} dB vs source; SOF (marker, [id,HV,Tq]×3) {sof:?}; luma DQT (zigzag) {dqt:?}", psnr(&img.data, &rgb16.data));
        } else {
            eprintln!("{o}: max|Δ| {dm:.3e}, ASDISPLY {tag:?}, top-left {}", img.data[0]);
            if dm > 1e-6 { fails.push(format!("{o}: max|Δ| {dm:.3e}")); }
        }
    }
    assert!(fails.is_empty(), "oracle differences:\n{}", fails.join("\n"));
}

/// W2: astropy (BSD) opens our FITS with `output_verify='exception'` and reads the same values (bottom-up rows,
/// BZERO). Needs `$ASTROPY_VENV` (a venv with astropy); skips otherwise.
#[test]
#[ignore]
fn oracle_formats_fits_astropy_w2() {
    let Ok(venv) = std::env::var("ASTROPY_VENV") else { eprintln!("ASTROPY_VENV not set; skipping"); return };
    let dir = std::env::temp_dir().join(format!("darkfield-oracle-w2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut rgb = scene(3, 65535.0);
    rgb.keywords = vec![("OBJECT".into(), "O'Neil / test".into()), ("EXPTIME".into(), "300.5".into()), ("FLAG".into(), "T".into())];
    let mut cfa = scene(1, 65535.0);
    cfa.cfa = Some(Cfa::bayer("GBRG").unwrap());
    cfa.pedestal = 100.0 / 65535.0;
    let files = [("a32.fits", &rgb, FitsBitpix::F32), ("a16.fits", &rgb, FitsBitpix::I16), ("a8.fits", &cfa, FitsBitpix::U8), ("acfa.fits", &cfa, FitsBitpix::F32)];
    for (n, img, bp) in files { std::fs::write(dir.join(n), fits_bytes(img, bp)).unwrap(); }
    // astropy: verify strictly, print the stored (bottom-up) value at file row 0 col 0 per plane and the top-left marker
    // (file row h-1), plus header cards we own.
    let py = r#"
import sys, warnings
from astropy.io import fits
warnings.simplefilter('error')
for p in sys.argv[1:]:
    with fits.open(p, output_verify='exception') as h:
        h.verify('exception')
        d = h[0].data; hd = h[0].header
        tl = d[..., -1, 0].ravel().tolist()
        print(p.split('/')[-1], d.shape, d.dtype, 'topleft', tl, 'OBJECT', hd.get('OBJECT'), 'BAYERPAT', hd.get('BAYERPAT'), 'ROWORDER', hd.get('ROWORDER'), 'PEDESTAL', hd.get('PEDESTAL'))
"#;
    std::fs::write(dir.join("w2.py"), py).unwrap();
    let o = std::process::Command::new(format!("{venv}/bin/python")).arg("-I").arg(dir.join("w2.py"))
        .args(files.iter().map(|f| dir.join(f.0))).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    eprintln!("{out}{}", String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "astropy verify failed");
    assert_eq!(out.lines().count(), 4);
    for l in out.lines() {
        assert!(l.contains("topleft [1.0") || l.contains("topleft [65535") || l.contains("topleft [255"), "orientation: {l}");
    }
    assert!(out.contains("O'Neil / test") && out.contains("BAYERPAT GBRG ROWORDER BOTTOM-UP PEDESTAL 100"));
}
