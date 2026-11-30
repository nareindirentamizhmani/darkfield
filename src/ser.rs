//! SER video (format description v3, Wilkens & Hahn 2014): 178-byte little-endian header, frames
//! stored top row first and interleaved per pixel, optional trailer of per-frame UTC timestamps.
//! The header's endian flag is unreliable in the wild (Siril docs), so for depth > 8 the byte order
//! is detected from frame 0 (design choice, see `read_header`).
use crate::{Cfa, Image};
use std::{fs::File, io::{Read, Seek, SeekFrom}, path::{Path, PathBuf}};

type R<T> = Result<T, String>;
const HDR: u64 = 178;

#[derive(Clone, Debug, PartialEq)]
pub enum SerColor { Mono, Bayer(Cfa), Rgb, Bgr }

#[derive(Clone, Debug, PartialEq)]
pub struct SerHeader {
    pub width: usize,
    pub height: usize,
    pub frames: usize,
    pub depth_bits: u32,
    pub color: SerColor,
    /// Resolved byte order for depth > 8 (detected from frame 0, not the raw flag).
    pub little_endian: bool,
    pub observer: String,
    pub instrument: String,
    pub telescope: String,
    /// DateTime_UTC, 100 ns ticks since 0001-01-01 (0 = unknown).
    pub start_utc_ticks: i64,
    pub timestamps: Option<Vec<i64>>,
    /// Human-readable notes for the log (byte-order decision, odd FileID, unsupported CFA).
    pub notes: Vec<String>,
}

impl SerHeader {
    fn bpp(&self) -> usize { if self.depth_bits > 8 { 2 } else { 1 } }
    fn planes(&self) -> usize { if matches!(self.color, SerColor::Rgb | SerColor::Bgr) { 3 } else { 1 } }
    fn frame_bytes(&self) -> R<usize> {
        self.width.checked_mul(self.height).and_then(|v| v.checked_mul(self.planes() * self.bpp())).ok_or_else(|| "SER: frame size overflow".into())
    }
}

fn i32le(b: &[u8], o: usize) -> i32 { i32::from_le_bytes(b[o..o + 4].try_into().unwrap()) }
fn text(b: &[u8]) -> String { String::from_utf8_lossy(b.split(|&c| c == 0).next().unwrap_or(&[])).trim().to_string() }

/// Header, trailer timestamps and byte order. Reads 178 B, the trailer, and frame 0 when depth > 8.
pub fn read_header(path: &Path) -> R<SerHeader> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let size = f.metadata().map_err(|e| e.to_string())?.len();
    let mut b = [0u8; HDR as usize];
    f.read_exact(&mut b).map_err(|_| "SER truncated: header shorter than 178 bytes")?;
    let mut notes = vec![];
    if &b[..14] != b"LUCAM-RECORDER" { notes.push(format!("SER FileID is {:?}, not LUCAM-RECORDER", text(&b[..14]))); }
    let (color_id, flag) = (i32le(&b, 18), i32le(&b, 22));
    let (w, h, depth, frames) = (i32le(&b, 26), i32le(&b, 30), i32le(&b, 34), i32le(&b, 38));
    if w <= 0 || h <= 0 || frames < 0 || !(1..=16).contains(&depth) {
        return Err(format!("SER: bad geometry {w}x{h}, depth {depth}, {frames} frames"));
    }
    let color = match color_id {
        0 => SerColor::Mono,
        8..=11 => SerColor::Bayer(Cfa::bayer(["RGGB", "GRBG", "GBRG", "BGGR"][(color_id - 8) as usize])?),
        16..=19 => { notes.push("CMY Bayer SER not supported; loaded as mono".into()); SerColor::Mono }
        100 => SerColor::Rgb,
        101 => SerColor::Bgr,
        _ => return Err(format!("SER: unknown ColorID {color_id}")),
    };
    let i64le = |o: usize| i64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let mut hd = SerHeader {
        width: w as usize, height: h as usize, frames: frames as usize, depth_bits: depth as u32, color, little_endian: true,
        observer: text(&b[42..82]), instrument: text(&b[82..122]), telescope: text(&b[122..162]),
        start_utc_ticks: i64le(170), timestamps: None, notes,
    };
    let fb = hd.frame_bytes()? as u64;
    let data = fb.checked_mul(hd.frames as u64).ok_or("SER: size overflow")?;
    let complete = size >= HDR + data && hd.frames > 0;
    // Interrupted recordings (or FrameCount 0): use the complete frames present, as PixInsight's
    // SERReader documents ("Damaged and incomplete files"). The trailer then can't be trusted.
    if !complete {
        let have = ((size - HDR) / fb) as usize;
        if have == 0 { return Err(format!("SER truncated: {size} bytes, not one complete {fb}-byte frame")); }
        if have != hd.frames { hd.notes.push(format!("SER header says {} frames, file holds {have} complete frames", hd.frames)); }
        hd.frames = have;
    }
    // Spec: no trailer when DateTime <= 0; only trust it if the size is exactly right.
    if complete && i64le(162) > 0 && size == HDR + data + 8 * hd.frames as u64 {
        f.seek(SeekFrom::Start(HDR + data)).map_err(|e| e.to_string())?;
        let mut t = vec![0u8; 8 * hd.frames];
        f.read_exact(&mut t).map_err(|e| e.to_string())?;
        hd.timestamps = Some(t.chunks_exact(8).map(|c| i64::from_le_bytes(c.try_into().unwrap())).collect());
    }
    if hd.bpp() == 2 && hd.frames > 0 {
        // The wrong byte order turns a smooth image into noise: keep the order with the smaller mean
        // |Δ| between horizontally adjacent same-colour samples. Ties (flat or 1-px-wide frames) follow
        // the established flag reading that PixInsight's SERReader documents: 0 = little-endian, else big.
        let raw = read_raw(&mut f, &hd, 0)?;
        let step = hd.planes() * if matches!(hd.color, SerColor::Bayer(_)) { 2 } else { 1 };
        let rough = |le: bool| {
            let s = samples(&raw, 2, le);
            let row = hd.width * hd.planes();
            let (mut sum, mut n) = (0f64, 0u64);
            for r in s.chunks_exact(row) {
                for k in step..r.len() { sum += (r[k] as f64 - r[k - step] as f64).abs(); n += 1; }
            }
            if n == 0 { 0.0 } else { sum / n as f64 }
        };
        let (le, be) = (rough(true), rough(false));
        hd.little_endian = if le == be { flag == 0 } else { le < be };
        hd.notes.push(format!("SER: byte order {} (flag={flag}, detected)", if hd.little_endian { "little" } else { "big" }));
    }
    Ok(hd)
}

fn read_raw(f: &mut File, h: &SerHeader, i: usize) -> R<Vec<u8>> {
    let fb = h.frame_bytes()?;
    f.seek(SeekFrom::Start(HDR + (fb as u64) * i as u64)).map_err(|e| e.to_string())?;
    let mut raw = vec![0u8; fb];
    f.read_exact(&mut raw).map_err(|_| format!("SER truncated in frame {i}"))?;
    Ok(raw)
}

fn samples(raw: &[u8], bpp: usize, le: bool) -> Vec<u16> {
    if bpp == 1 { return raw.iter().map(|&v| v as u16).collect(); }
    raw.chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect()
}

/// Frame `i` as an image: 8-bit / 255 (MSB-aligned), 9–16 bit / (2^depth − 1) (LSB-aligned).
pub fn read_frame(path: &Path, h: &SerHeader, i: usize) -> R<Image> {
    if i >= h.frames { return Err(format!("SER frame {i} out of range (0..{})", h.frames)); }
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let raw = read_raw(&mut f, h, i)?;
    let s = samples(&raw, h.bpp(), h.little_endian);
    let max = if h.bpp() == 1 { 255.0 } else { ((1u32 << h.depth_bits) - 1) as f32 };
    let (c, np) = (h.planes(), h.width * h.height);
    let mut img = Image::new(h.width, h.height, c);
    for p in 0..np {
        for ch in 0..c {
            // BGR files store blue first; planes are always R, G, B.
            let src = if matches!(h.color, SerColor::Bgr) { 2 - ch } else { ch };
            // Values above the bit depth (some cameras) clip to 1, as PixInsight's SERReader documents.
            img.data[ch * np + p] = (s[p * c + src] as f32).min(max) / max;
        }
    }
    if let SerColor::Bayer(cfa) = &h.color { img.cfa = Some(cfa.clone()); }
    let mut kw = vec![];
    for (k, v) in [("INSTRUME", &h.instrument), ("TELESCOP", &h.telescope), ("OBSERVER", &h.observer)] {
        if !v.is_empty() { kw.push((k.to_string(), v.clone())); }
    }
    let t = h.timestamps.as_ref().map(|t| t[i]).filter(|&t| t > 0).unwrap_or(h.start_utc_ticks);
    if t > 0 { kw.push(("DATE-OBS".into(), ticks_to_iso(t))); }
    kw.push(("SERFRAME".into(), i.to_string()));
    // FITS keywords are at most 8 characters, so not the spec's "SERFRAMES".
    kw.push(("SERNFRMS".into(), h.frames.to_string()));
    img.keywords = kw;
    Ok(img)
}

/// Write frames `range` as `<stem>_<index>.xisf` into `out_dir` (planetary "extract frames").
pub fn extract_frames(path: &Path, out_dir: &Path, range: std::ops::Range<usize>, progress: &crate::progress::Progress) -> R<Vec<PathBuf>> {
    let h = read_header(path)?;
    if range.start >= range.end || range.end > h.frames { return Err(format!("SER: frame range {range:?} not within 0..{}", h.frames)); }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("frame");
    let mut out = Vec::with_capacity(range.len());
    for (k, i) in range.clone().enumerate() {
        progress.check()?;
        progress.set(k as f32 / range.len() as f32, &format!("extracting SER frame {} of {}", k + 1, range.len()));
        let p = out_dir.join(format!("{stem}_{i:05}.xisf"));
        crate::io::write_xisf(&read_frame(path, &h, i)?, &p)?;
        out.push(p);
    }
    Ok(out)
}

/// 100 ns ticks since 0001-01-01 (proleptic Gregorian, only the low 62 bits count) → ISO 8601 to ms.
pub fn ticks_to_iso(t: i64) -> String {
    let t = t & ((1i64 << 62) - 1);
    let (day, rem) = (t / 864_000_000_000, t % 864_000_000_000);
    // Civil-from-days (H. Hinnant's public-domain algorithm), shifted from 1970 to 0001-01-01.
    let z = day - 719_162 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    let ms = rem / 10_000;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test-only SER writer. `px(frame, x, y, plane)` gives the stored sample.
    fn ser(name: &str, color: i32, flag: i32, depth: i32, w: usize, h: usize, n: usize, dt: i64, trailer: bool, px: impl Fn(usize, usize, usize, usize) -> u16) -> PathBuf {
        let planes = if color >= 100 { 3 } else { 1 };
        let mut b = b"LUCAM-RECORDER".to_vec();
        for v in [7, color, flag, w as i32, h as i32, depth, n as i32] { b.extend_from_slice(&v.to_le_bytes()); }
        for s in ["Obs Name", "ZWO ASI224MC", "C8"] { let mut f = s.as_bytes().to_vec(); f.resize(40, 0); b.extend(f); }
        b.extend_from_slice(&dt.to_le_bytes());
        b.extend_from_slice(&(if dt > 0 { dt + 1 } else { 0 }).to_le_bytes());
        assert_eq!(b.len(), 178);
        for i in 0..n { for y in 0..h { for x in 0..w { for p in 0..planes {
            let v = px(i, x, y, p);
            if depth > 8 { b.extend_from_slice(&v.to_le_bytes()); } else { b.push(v as u8); }
        } } } }
        if trailer { for i in 0..n { b.extend_from_slice(&(dt + 10_000_000 * i as i64).to_le_bytes()); } }
        let dir = std::env::temp_dir().join(format!("darkfield-ser-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, b).unwrap();
        p
    }
    const T0: i64 = 638_448_479_981_230_000; // 2024-02-29T23:59:58.123 (Python datetime)

    #[test]
    fn header_offsets_match_spec() {
        let p = ser("hdr.ser", 0, 0, 8, 5, 3, 2, T0, true, |i, x, y, _| (i * 100 + y * 10 + x) as u16);
        let h = read_header(&p).unwrap();
        assert_eq!((h.width, h.height, h.frames, h.depth_bits, &h.color), (5, 3, 2, 8, &SerColor::Mono));
        assert_eq!((h.observer.as_str(), h.instrument.as_str(), h.telescope.as_str()), ("Obs Name", "ZWO ASI224MC", "C8"));
        assert_eq!(h.start_utc_ticks, T0 + 1);
        assert_eq!(h.timestamps, Some(vec![T0, T0 + 10_000_000]));
        assert!(h.notes.is_empty());
    }

    #[test]
    fn frame_i_seek() {
        let p = ser("seek.ser", 0, 0, 8, 5, 3, 4, T0, true, |i, x, y, _| (i * 50 + y * 10 + x) as u16);
        let h = read_header(&p).unwrap();
        let img = read_frame(&p, &h, 2).unwrap();
        assert_eq!(img.data[1 * 5 + 3], 113.0 / 255.0);
        assert_eq!(img.keyword("SERFRAME"), Some("2"));
        assert_eq!(img.keyword("SERNFRMS"), Some("4"));
        assert_eq!(img.keyword("DATE-OBS"), Some("2024-03-01T00:00:00.123"));
        assert_eq!(img.keyword("INSTRUME"), Some("ZWO ASI224MC"));
        assert!(read_frame(&p, &h, 4).is_err());
    }

    #[test]
    fn mono16_endian_detect_both_flags() {
        // smooth 12-bit ramp written little-endian under both flag senses, and big-endian under flag 1
        let f = |_: usize, x: usize, y: usize, _: usize| (100 + 7 * x + 13 * y) as u16;
        for flag in [0, 1] {
            let p = ser(&format!("le{flag}.ser"), 0, flag, 12, 40, 6, 1, 0, false, f);
            let h = read_header(&p).unwrap();
            assert!(h.little_endian, "flag {flag}");
            assert!(h.notes[0].contains("little") && h.notes[0].contains(&format!("flag={flag}")));
            let img = read_frame(&p, &h, 0).unwrap();
            assert_eq!(img.data[40 + 2], (100.0 + 14.0 + 13.0) / 4095.0);
            assert_eq!(img.keyword("DATE-OBS"), None);
        }
        // big-endian data: rewrite the samples byte-swapped
        let p = ser("be.ser", 0, 1, 12, 40, 6, 1, 0, false, |i, x, y, c| f(i, x, y, c).swap_bytes());
        let h = read_header(&p).unwrap();
        assert!(!h.little_endian);
        assert_eq!(read_frame(&p, &h, 0).unwrap().data[3], 121.0 / 4095.0);
        // a flat frame is a tie: the flag decides (0 = little, else big)
        let p = ser("flat.ser", 0, 0, 16, 1, 3, 1, 0, false, |_, _, _, _| 0x1234);
        assert!(read_header(&p).unwrap().little_endian);
        let p = ser("flat1.ser", 0, 1, 16, 1, 3, 1, 0, false, |_, _, _, _| 0x1234);
        assert!(!read_header(&p).unwrap().little_endian);
        // 12-bit file with an over-range sample clips to 1.0
        let p = ser("over.ser", 0, 0, 12, 2, 1, 1, 0, false, |_, x, _, _| if x == 0 { 5000 } else { 100 });
        assert_eq!(read_frame(&p, &read_header(&p).unwrap(), 0).unwrap().data[0], 1.0);
    }

    #[test]
    fn bayer_ids_map_to_cfa() {
        for (id, pat) in [(8, "RGGB"), (9, "GRBG"), (10, "GBRG"), (11, "BGGR")] {
            let p = ser(&format!("b{id}.ser"), id, 0, 16, 8, 4, 1, 0, false, |_, x, y, _| (1000 + 3 * x + 5 * y + 400 * ((x + y) % 2)) as u16);
            let h = read_header(&p).unwrap();
            assert!(h.little_endian);
            let img = read_frame(&p, &h, 0).unwrap();
            assert_eq!((img.channels, img.cfa.unwrap().pattern.as_str()), (1, pat));
        }
    }

    #[test]
    fn rgb_bgr_channel_order() {
        let px = |_: usize, x: usize, _: usize, p: usize| (10 * p + x) as u16;
        let rgb = ser("rgb.ser", 100, 0, 8, 3, 2, 1, 0, false, px);
        let bgr = ser("bgr.ser", 101, 0, 16, 3, 2, 1, 0, false, px);
        let a = read_frame(&rgb, &read_header(&rgb).unwrap(), 0).unwrap();
        let b = read_frame(&bgr, &read_header(&bgr).unwrap(), 0).unwrap();
        assert_eq!(a.channels, 3);
        // pixel (1,0): stored planes 1, 11, 21
        assert_eq!([a.data[1], a.data[6 + 1], a.data[12 + 1]], [1.0 / 255.0, 11.0 / 255.0, 21.0 / 255.0]);
        assert_eq!([b.data[1], b.data[6 + 1], b.data[12 + 1]], [21.0 / 65535.0, 11.0 / 65535.0, 1.0 / 65535.0]);
    }

    #[test]
    fn trailer_absent_when_datetime_le_0() {
        let p = ser("nodt.ser", 0, 0, 8, 2, 2, 3, 0, true, |_, _, _, _| 1);
        assert_eq!(read_header(&p).unwrap().timestamps, None);
        let p = ser("notrail.ser", 0, 0, 8, 2, 2, 3, T0, false, |_, _, _, _| 1);
        let h = read_header(&p).unwrap();
        assert_eq!(h.timestamps, None);
        // falls back to the header UTC
        assert_eq!(read_frame(&p, &h, 1).unwrap().keyword("DATE-OBS"), Some("2024-02-29T23:59:58.123"));
    }

    #[test]
    fn ticks_epoch_0001() {
        assert_eq!(ticks_to_iso(0), "0001-01-01T00:00:00.000");
        assert_eq!(ticks_to_iso(T0), "2024-02-29T23:59:58.123");
        assert_eq!(ticks_to_iso(719_162 * 864_000_000_000), "1970-01-01T00:00:00.000");
        // top two bits are not part of the time
        assert_eq!(ticks_to_iso(T0 | (1 << 62)), "2024-02-29T23:59:58.123");
        assert!(ticks_to_iso(-1).starts_with("14614-")); // garbage in: still a string, no panic
    }

    #[test]
    fn truncated_is_err() {
        let p = ser("trunc.ser", 0, 0, 8, 4, 4, 2, 0, false, |_, _, _, _| 1);
        let b = std::fs::read(&p).unwrap();
        // an interrupted recording keeps its complete frames
        std::fs::write(&p, &b[..b.len() - 1]).unwrap();
        let h = read_header(&p).unwrap();
        assert_eq!(h.frames, 1);
        assert!(h.notes[0].contains("holds 1 complete"));
        std::fs::write(&p, &b[..178 + 15]).unwrap();
        assert!(read_header(&p).unwrap_err().starts_with("SER truncated"));
        std::fs::write(&p, &b[..100]).unwrap();
        assert!(read_header(&p).is_err());
        // absurd geometry: no huge allocation, clean Err
        let mut b2 = b.clone();
        b2[26..30].copy_from_slice(&i32::MAX.to_le_bytes());
        b2[30..34].copy_from_slice(&i32::MAX.to_le_bytes());
        std::fs::write(&p, &b2).unwrap();
        assert!(read_header(&p).is_err());
        b2[26..30].copy_from_slice(&0i32.to_le_bytes());
        std::fs::write(&p, &b2).unwrap();
        assert!(read_header(&p).is_err());
    }

    #[test]
    fn cmy_bayer_loads_mono_with_warning() {
        let p = ser("cmy.ser", 16, 0, 8, 2, 2, 1, 0, false, |_, _, _, _| 9);
        let h = read_header(&p).unwrap();
        assert_eq!(h.color, SerColor::Mono);
        assert!(h.notes.iter().any(|n| n.contains("CMY")));
        let img = read_frame(&p, &h, 0).unwrap();
        assert!(img.cfa.is_none() && img.channels == 1);
    }

    #[test]
    fn extract_writes_xisf_and_cancels() {
        let p = ser("ex.ser", 8, 0, 8, 4, 2, 5, T0, true, |i, x, _, _| (i * 10 + x) as u16);
        let out = p.parent().unwrap().join("ex");
        std::fs::create_dir_all(&out).unwrap();
        let files = extract_frames(&p, &out, 1..4, crate::progress::Progress::none()).unwrap();
        assert_eq!(files.len(), 3);
        let back = crate::io::load(&files[1]).unwrap();
        assert_eq!((back.data[3], back.cfa.unwrap().pattern.as_str()), (23.0 / 255.0, "RGGB"));
        assert!(extract_frames(&p, &out, 3..9, crate::progress::Progress::none()).is_err());
        let pr = crate::progress::Progress::new();
        pr.cancel();
        assert_eq!(extract_frames(&p, &out, 0..5, &pr), Err("cancelled".into()));
    }
}
