//! XISF 1.0 (monolithic) and FITS readers/writer; Canon CR2 via `crate::cr2`; DNG/ARW/RAF/NEF via `crate::rawfmt`; TIFF/PNG/JPEG via `crate::raster`; SER via `crate::ser`.
use crate::Image;
use std::{fs, path::Path};

type R<T> = Result<T, String>;

pub fn load(path: &Path) -> R<Image> {
    // SER videos can be gigabytes: read the header and seek to frame 0 instead of reading the whole file.
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ser")) {
        let h = crate::ser::read_header(path)?;
        let mut img = crate::ser::read_frame(path, &h, 0)?;
        img.keywords.extend(h.notes.iter().map(|n| ("LOADNOTE".to_string(), n.clone())));
        return Ok(img);
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("xisf") => read_xisf(&bytes),
        Some("fits" | "fit" | "fts" | "fz") => read_fits(&bytes),
        Some("cr2") => crate::cr2::read_cr2(&bytes),
        Some(x @ ("dng" | "arw" | "raf" | "nef")) => crate::rawfmt::read(&bytes, x),
        Some("tif" | "tiff") => crate::raster::read_tiff(&bytes),
        Some("png") => crate::raster::read_png(&bytes),
        Some("jpg" | "jpeg") => crate::raster::read_jpeg(&bytes),
        _ => Err("unsupported extension (use .xisf/.fits/.fit/.fts/.fz/.ser/.cr2/.dng/.arw/.raf/.nef/.tif/.tiff/.png/.jpg/.jpeg)".into()),
    }
}

/// Image geometry and keywords, read without decoding pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub width: usize,
    pub height: usize,
    pub channels: usize,
    pub cfa: bool,
    pub keywords: Vec<(String, String)>,
}

impl Header {
    pub fn keyword(&self, name: &str) -> Option<&str> {
        self.keywords.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Read only the header (FITS: header blocks; XISF: the XML header; CR2: a metadata prefix).
pub fn load_header(path: &Path) -> R<Header> {
    use std::io::Read;
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("ser") => {
            use crate::ser::SerColor;
            let h = crate::ser::read_header(path)?;
            Ok(Header { width: h.width, height: h.height, channels: if matches!(h.color, SerColor::Rgb | SerColor::Bgr) { 3 } else { 1 },
                cfa: matches!(h.color, SerColor::Bayer(_)), keywords: vec![] })
        }
        // ponytail: a .fz header sits in an extension after a dataless primary; decode fully (~60 ms for 16 MP).
        Some("fz") => {
            let img = read_fits(&fs::read(path).map_err(|e| e.to_string())?)?;
            Ok(Header { width: img.width, height: img.height, channels: img.channels, cfa: img.cfa.is_some(), keywords: img.keywords })
        }
        Some("xisf") => {
            let mut head = [0u8; 16];
            f.read_exact(&mut head).map_err(|e| e.to_string())?;
            if &head[..8] != b"XISF0100" { return Err("not an XISF 1.0 monolithic file".into()); }
            let hlen = u32::from_le_bytes(head[8..12].try_into().unwrap()) as usize;
            let mut xml = vec![0u8; hlen];
            f.read_exact(&mut xml).map_err(|e| e.to_string())?;
            let mut b = head.to_vec();
            b.extend_from_slice(&xml);
            let (w, h, c, cfa, keywords) = xisf_meta(&b)?;
            Ok(Header { width: w, height: h, channels: c, cfa, keywords })
        }
        Some("fits" | "fit" | "fts") => {
            let mut b = Vec::new();
            loop {
                let mut blk = vec![0u8; 2880];
                f.read_exact(&mut blk).map_err(|_| "truncated FITS header")?;
                let end = blk.chunks(80).any(|c| c.starts_with(b"END     ") || c == b"END".as_slice() || (c.starts_with(b"END") && c[3..].iter().all(|&x| x == b' ')));
                b.extend_from_slice(&blk);
                if end { break; }
            }
            let (cards, _) = fits_cards(&b)?;
            let num = |k: &str| card(&cards, k).and_then(|v| v.parse::<f64>().ok());
            let naxis = num("NAXIS").unwrap_or(0.0) as usize;
            Ok(Header {
                width: num("NAXIS1").unwrap_or(0.0) as usize,
                height: num("NAXIS2").unwrap_or(0.0) as usize,
                channels: if naxis == 3 { num("NAXIS3").unwrap_or(1.0) as usize } else { 1 },
                cfa: card(&cards, "BAYERPAT").is_some(),
                keywords: carried(&cards),
            })
        }
        Some(x @ ("dng" | "arw" | "raf" | "nef")) => {
            // RAF keeps its metadata ~0.9 MB in; ARW/NEF/DNG IFDs sit in the first few hundred KB
            let mut b = Vec::new();
            f.by_ref().take(2 << 20).read_to_end(&mut b).map_err(|e| e.to_string())?;
            crate::rawfmt::header(&b, x).or_else(|_| crate::rawfmt::header(&fs::read(path).map_err(|e| e.to_string())?, x))
        }
        // ponytail: raster headers need a full decode (small files); fine for 8/16-bit exports
        Some("tif" | "tiff" | "png" | "jpg" | "jpeg") => {
            let img = load(path)?;
            Ok(Header { width: img.width, height: img.height, channels: img.channels, cfa: false, keywords: img.keywords })
        }
        Some("cr2") => {
            // Canon puts the IFDs, EXIF and MakerNote before the image strips (~40 KB on a 40D);
            // retry with the whole file if a body ever stores them further in.
            let mut b = Vec::new();
            f.by_ref().take(256 << 10).read_to_end(&mut b).map_err(|e| e.to_string())?;
            crate::cr2::header(&b).or_else(|_| crate::cr2::header(&fs::read(path).map_err(|e| e.to_string())?))
        }
        _ => Err("unsupported extension (use .xisf/.fits/.fit/.fts/.fz/.ser/.cr2/.dng/.arw/.raf/.nef/.tif/.tiff/.png/.jpg/.jpeg)".into()),
    }
}

/// Keywords DarkField never carries: structural, or represented by its own fields.
const OWNED: &[&str] = &["SIMPLE", "BITPIX", "NAXIS", "NAXIS1", "NAXIS2", "NAXIS3", "EXTEND", "BZERO", "BSCALE", "END",
    "BAYERPAT", "ROWORDER", "XBAYROFF", "YBAYROFF", "PEDESTAL", "COMMENT", "HISTORY", ""];

pub(crate) fn carried(cards: &[(String, String)]) -> Vec<(String, String)> {
    cards.iter().filter(|(k, _)| !OWNED.contains(&k.as_str())).cloned().collect()
}

pub(crate) fn card<'a>(cards: &'a [(String, String)], k: &str) -> Option<&'a str> {
    cards.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
}

/// Parse a FITS card value field (after "= "): quoted strings ('' escapes a quote, a '/' inside
/// quotes is data), otherwise text up to the comment slash.
fn card_value(field: &str) -> String {
    let t = field.trim_start();
    if let Some(rest) = t.strip_prefix('\'') {
        let mut out = String::new();
        let mut it = rest.chars().peekable();
        while let Some(ch) = it.next() {
            if ch == '\'' {
                if it.peek() == Some(&'\'') { out.push('\''); it.next(); } else { break; }
            } else { out.push(ch); }
        }
        out.trim_end().to_string()
    } else {
        t.split('/').next().unwrap_or("").trim().to_string()
    }
}

/// All "KEY = value" cards in order, and the byte offset of the data after END.
pub(crate) fn fits_cards(b: &[u8]) -> R<(Vec<(String, String)>, usize)> {
    let mut cards = Vec::new();
    let mut off = 0;
    loop {
        let block = b.get(off..off + 2880).ok_or("truncated FITS header")?;
        off += 2880;
        for c in block.chunks(80) {
            let s = String::from_utf8_lossy(c);
            if s.get(..8).map(str::trim) == Some("END") { return Ok((cards, off)); }
            if s.get(8..10) == Some("= ") {
                cards.push((s[..8].trim().to_string(), card_value(&s[10..])));
            }
        }
    }
}

// ---------------- XISF ----------------

/// Geometry, CFA presence and carried keywords from the XISF header (bytes 0..16+hlen).
fn xisf_meta(b: &[u8]) -> R<(usize, usize, usize, bool, Vec<(String, String)>)> {
    let hlen = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    let xml = std::str::from_utf8(b.get(16..16 + hlen).ok_or("truncated header")?).map_err(|e| e.to_string())?;
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let img = doc.descendants().find(|n| n.has_tag_name("Image")).ok_or("no Image element")?;
    let g: Vec<usize> = img.attribute("geometry").ok_or("no geometry")?.split(':')
        .map(|s| s.parse().map_err(|_| "bad geometry")).collect::<Result<_, _>>()?;
    if g.len() != 3 { return Err("only 2D images supported".into()); }
    let cards: Vec<(String, String)> = img.children().filter(|n| n.has_tag_name("FITSKeyword"))
        .filter_map(|n| Some((n.attribute("name")?.trim().to_string(), card_value(n.attribute("value").unwrap_or("")))))
        .collect();
    let cfa = img.children().any(|n| n.has_tag_name("ColorFilterArray"));
    Ok((g[0], g[1], g[2], cfa, carried(&cards)))
}

pub fn read_xisf(b: &[u8]) -> R<Image> {
    if b.len() < 16 || &b[..8] != b"XISF0100" {
        return Err("not an XISF 1.0 monolithic file".into());
    }
    let hlen = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    let xml = std::str::from_utf8(b.get(16..16 + hlen).ok_or("truncated header")?).map_err(|e| e.to_string())?;
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let img = doc.descendants().find(|n| n.has_tag_name("Image")).ok_or("no Image element")?;
    let a = |k: &str| img.attribute(k);

    let g: Vec<usize> = a("geometry").ok_or("no geometry")?.split(':')
        .map(|s| s.parse().map_err(|_| "bad geometry")).collect::<Result<_, _>>()?;
    if g.len() != 3 {
        return Err("only 2D images supported".into());
    }
    let (w, h, c) = (g[0], g[1], g[2]);
    if w == 0 || h == 0 || (c != 1 && c != 3) {
        return Err("need non-empty image with 1 or 3 channels".into());
    }
    let loc: Vec<&str> = a("location").ok_or("no location")?.split(':').collect();
    let owned;
    let blk: &[u8] = match loc.as_slice() {
        ["attachment", pos, size] => {
            let pos: usize = pos.parse().map_err(|_| "bad location")?;
            let size: usize = size.parse().map_err(|_| "bad location")?;
            b.get(pos..pos.saturating_add(size)).ok_or("data block out of file")?
        }
        // XISF 1.0: small blocks may be stored in a <Data> child (embedded) or as element text (inline).
        ["embedded"] | ["inline", _] => {
            let (enc, text) = if loc[0] == "inline" { (loc[1], img.text().unwrap_or("")) } else {
                let d = img.children().find(|n| n.has_tag_name("Data")).ok_or("embedded block without Data")?;
                (d.attribute("encoding").unwrap_or(""), d.text().unwrap_or(""))
            };
            owned = match enc { "base64" => base64(text)?, "hex" => hex(text)?, _ => return Err(format!("unsupported block encoding {enc:?}")) };
            &owned
        }
        _ => return Err("unsupported XISF block location".into()),
    };
    // Compressed blocks (spec §10.6): for embedded blocks the attributes sit on the <Data> child.
    let data_el = img.children().find(|n| n.has_tag_name("Data"));
    let attr = |k: &str| if loc[0] == "embedded" { data_el.and_then(|d| d.attribute(k)) } else { a(k) };
    let unpacked;
    let blk: &[u8] = match attr("compression") {
        Some(c) => { unpacked = crate::xisfcodec::decompress(&crate::xisfcodec::parse_compression(c, attr("subblocks"))?, blk)?; &unpacked }
        None => blk,
    };
    let big = a("byteOrder") == Some("big");
    let fmt = a("sampleFormat").ok_or("no sampleFormat")?;
    let (lo, hi) = match a("bounds") {
        Some(s) => {
            let p: Vec<f64> = s.split(':').filter_map(|x| x.parse().ok()).collect();
            if p.len() != 2 || p[1] <= p[0] { return Err("bad bounds".into()); }
            (p[0], p[1])
        }
        None => (0.0, 1.0),
    };
    let n = w.checked_mul(h).and_then(|v| v.checked_mul(c)).ok_or("geometry overflow")?;
    let raw = decode(blk, fmt, big, n)?;
    let norm: Vec<f32> = match fmt {
        "Float32" | "Float64" => raw.iter().map(|&v| ((v - lo) / (hi - lo)) as f32).collect(),
        _ => raw.iter().map(|&v| v as f32).collect(),
    };
    let data = if a("pixelStorage") == Some("Normal") {
        let np = w * h;
        let mut d = vec![0.0; n];
        for i in 0..np {
            for ch in 0..c {
                d[ch * np + i] = norm[i * c + ch];
            }
        }
        d
    } else {
        norm
    };
    let cfa = match img.children().find(|n| n.has_tag_name("ColorFilterArray")) {
        Some(e) if c == 1 => {
            let dim = |k: &str| e.attribute(k).and_then(|v| v.parse().ok()).ok_or(format!("ColorFilterArray: bad {k}"));
            Some(crate::Cfa::parse(e.attribute("pattern").ok_or("ColorFilterArray: no pattern")?, dim("width")?, dim("height")?)?)
        }
        _ => None,
    };
    // PEDESTAL is in 16-bit DN (ImageCalibration docs).
    let pedestal = img.children().filter(|n| n.has_tag_name("FITSKeyword"))
        .find(|n| n.attribute("name") == Some("PEDESTAL"))
        .and_then(|n| n.attribute("value")?.trim().trim_matches('\'').trim().parse::<f32>().ok())
        .map_or(0.0, |v| v / 65535.0);
    let mut keywords = xisf_meta(b)?.4;
    // ponytail: sha1/sha2 deferred (decision D2); say so instead of silently trusting the block.
    if attr("checksum").is_some() { keywords.push(("LOADNOTE".into(), "XISF checksum present, not verified".into())); }
    Ok(Image { width: w, height: h, channels: c, data, cfa, pedestal, keywords })
}

fn base64(t: &str) -> R<Vec<u8>> {
    let val = |c: u8| match c { b'A'..=b'Z' => Some(c - b'A'), b'a'..=b'z' => Some(c - b'a' + 26), b'0'..=b'9' => Some(c - b'0' + 52), b'+' => Some(62), b'/' => Some(63), _ => None };
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(t.len() * 3 / 4), 0u32, 0);
    for c in t.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        acc = acc << 6 | val(c).ok_or("bad base64")? as u32;
        bits += 6;
        if bits >= 8 { bits -= 8; out.push((acc >> bits) as u8); }
    }
    Ok(out)
}

fn hex(t: &str) -> R<Vec<u8>> {
    let d: Vec<u8> = t.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    d.chunks(2).map(|p| std::str::from_utf8(p).ok().and_then(|s| u8::from_str_radix(s, 16).ok()).ok_or_else(|| "bad hex".to_string())).collect()
}

/// Decode samples; integers are normalized to [0,1] by type range.
fn decode(blk: &[u8], fmt: &str, big: bool, n: usize) -> R<Vec<f64>> {
    let sz = match fmt {
        "UInt8" => 1,
        "UInt16" => 2,
        "UInt32" | "Float32" => 4,
        "Float64" => 8,
        _ => return Err(format!("unsupported sampleFormat {fmt}")),
    };
    if blk.len() < n * sz {
        return Err("data block too small".into());
    }
    Ok(blk.chunks_exact(sz).take(n).map(|ch| {
        let mut a = [0u8; 8];
        a[..sz].copy_from_slice(ch);
        if big { a[..sz].reverse(); }
        match fmt {
            "UInt8" => a[0] as f64 / 255.0,
            "UInt16" => u16::from_le_bytes([a[0], a[1]]) as f64 / 65535.0,
            "UInt32" => u32::from_le_bytes([a[0], a[1], a[2], a[3]]) as f64 / u32::MAX as f64,
            "Float32" => f32::from_le_bytes([a[0], a[1], a[2], a[3]]) as f64,
            _ => f64::from_le_bytes(a),
        }
    }).collect())
}

pub fn write_xisf(img: &Image, path: &Path) -> R<()> {
    fs::write(path, xisf_bytes(img)).map_err(|e| e.to_string())
}

pub(crate) fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn xisf_bytes(img: &Image) -> Vec<u8> {
    const ALIGN: usize = 4096;
    let size = img.data.len() * 4;
    let cs = if img.channels == 3 { "RGB" } else { "Gray" };
    let cfa = match &img.cfa {
        Some(c) if img.channels == 1 => format!("<ColorFilterArray pattern=\"{}\" width=\"{}\" height=\"{}\"/>", c.pattern, c.width, c.height),
        _ => String::new(),
    };
    let cfa = if img.pedestal > 0.0 {
        format!("{cfa}<FITSKeyword name=\"PEDESTAL\" value=\"{}\" comment=\"Pedestal in 16-bit DN\"/>", (img.pedestal * 65535.0).round())
    } else { cfa };
    // ASDISPLY (display-referred marker) and LOADNOTE (load-time notes) are private to DarkField: never written.
    let cfa = img.keywords.iter().filter(|(k, _)| k != "ASDISPLY" && k != "LOADNOTE").fold(cfa, |acc, (k, v)| {
        // Numeric-looking values stay bare; text is quoted FITS-style (' doubled).
        let val = if v.parse::<f64>().is_ok() || v == "T" || v == "F" { v.clone() } else { format!("'{}'", v.replace('\'', "''")) };
        format!("{acc}<FITSKeyword name=\"{}\" value=\"{}\" comment=\"\"/>", xml_escape(k), xml_escape(&val))
    });
    let mk = |pos: usize| format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><xisf version=\"1.0\" xmlns=\"http://www.pixinsight.com/xisf\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"http://www.pixinsight.com/xisf http://pixinsight.com/xisf/xisf-1.0.xsd\"><Image geometry=\"{}:{}:{}\" sampleFormat=\"Float32\" bounds=\"0:1\" colorSpace=\"{cs}\" pixelStorage=\"Planar\" location=\"attachment:{pos}:{size}\">{cfa}</Image><Metadata><Property id=\"XISF:CreatorApplication\" type=\"String\">DarkField</Property></Metadata></xisf>",
        img.width, img.height, img.channels);
    let mut pos = ALIGN;
    while 16 + mk(pos).len() > pos { pos += ALIGN; }
    let xml = mk(pos);
    let mut out = Vec::with_capacity(pos + size);
    out.extend_from_slice(b"XISF0100");
    out.extend_from_slice(&(xml.len() as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(xml.as_bytes());
    out.resize(pos, 0);
    for v in &img.data {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

// ---------------- FITS ----------------

pub fn read_fits(b: &[u8]) -> R<Image> {
    let (cards, off) = fits_cards(b)?;
    let num = |k: &str| card(&cards, k).and_then(|v| v.parse::<f64>().ok());
    let bitpix = num("BITPIX").ok_or("no BITPIX")? as i32;
    if ![8, 16, 32, -32, -64].contains(&bitpix) { return Err(format!("unsupported BITPIX {bitpix}")); }
    let naxis = num("NAXIS").unwrap_or(0.0) as usize;
    // A dataless primary HDU: the image may be tile-compressed in an extension (.fz, FITS 4.0 §10).
    if naxis == 0 { return crate::fitstile::read_tiled(b); }
    if !(2..=3).contains(&naxis) { return Err("need NAXIS 2 or 3".into()); }
    let w = num("NAXIS1").ok_or("no NAXIS1")? as usize;
    let h = num("NAXIS2").ok_or("no NAXIS2")? as usize;
    if w == 0 || h == 0 { return Err("empty image".into()); }
    let c = if naxis == 3 { num("NAXIS3").unwrap_or(1.0) as usize } else { 1 };
    if c != 1 && c != 3 { return Err("only 1 or 3 channels supported".into()); }
    let (bzero, bscale) = (num("BZERO").unwrap_or(0.0), num("BSCALE").unwrap_or(1.0));
    let sz = (bitpix.unsigned_abs() / 8) as usize;
    let n = w.checked_mul(h).and_then(|v| v.checked_mul(c)).ok_or("geometry overflow")?;
    let d = b.get(off..off + n * sz).ok_or("truncated FITS data")?;
    let phys: Vec<f64> = d.chunks_exact(sz).map(|ch| {
        let raw = match bitpix {
            8 => ch[0] as f64,
            16 => i16::from_be_bytes([ch[0], ch[1]]) as f64,
            32 => i32::from_be_bytes(ch.try_into().unwrap()) as f64,
            -32 => f32::from_be_bytes(ch.try_into().unwrap()) as f64,
            _ => f64::from_be_bytes(ch.try_into().unwrap()),
        };
        bzero + bscale * raw
    }).collect();
    let (lo, hi) = match bitpix {
        8 => (0.0, 255.0),
        16 if bzero == 32768.0 => (0.0, 65535.0),
        16 => (-32768.0, 32767.0),
        32 if bzero == 2147483648.0 => (0.0, u32::MAX as f64),
        32 => (i32::MIN as f64, i32::MAX as f64),
        // Float: frame-independent scale so calibration math stays valid across frames.
        // Normalised float data is kept as is; data clearly in ADU (max > 2) is treated as 16-bit ADU.
        // Siril and others write normalised floats that overshoot 1 slightly (e.g. 1.057 after stacking);
        // a `<= 1.0` test divided such files by 65535 and they opened black (user's Rosette data, 2026-11-29).
        _ => {
            let mx = phys.iter().filter(|v| v.is_finite()).fold(f64::MIN, |a, &v| a.max(v));
            if mx <= 2.0 { (0.0, 1.0) } else { (0.0, 65535.0) }
        }
    };
    // FITS row 0 is the bottom; flip to top-down display order.
    let mut data = vec![0.0f32; n];
    for ch in 0..c {
        for y in 0..h {
            for x in 0..w {
                data[ch * w * h + (h - 1 - y) * w + x] = ((phys[ch * w * h + y * w + x] - lo) / (hi - lo)) as f32;
            }
        }
    }
    let cfa = match card(&cards, "BAYERPAT") {
        // A non-2x2 / unknown pattern (e.g. X-Trans) must not stop the file opening.
        Some(p) if c == 1 => {
            let (xo, yo) = (num("XBAYROFF").unwrap_or(0.0) as usize, num("YBAYROFF").unwrap_or(0.0) as usize);
            let top_down = card(&cards, "ROWORDER").is_some_and(|v| v.eq_ignore_ascii_case("TOP-DOWN"));
            fits_cfa(p, xo, yo, top_down, h).ok()
        }
        _ => None,
    };
    let pedestal = num("PEDESTAL").map_or(0.0, |v| v as f32 / 65535.0);
    Ok(Image { width: w, height: h, channels: c, data, cfa, pedestal, keywords: carried(&cards) })
}

/// Map a FITS BAYERPAT into DarkField's stored coordinates (displayed bottom-up, like Siril).
/// Per the Siril "FITS orientation" page: the pattern applies as-is to a bottom-up displayed
/// image, and must be corrected when ROWORDER=TOP-DOWN (pattern anchored at file row 0, which
/// we display at the bottom). X/YBAYROFF shift the matrix. Absent ROWORDER = as-is (unverified).
fn fits_cfa(pat: &str, xo: usize, yo: usize, top_down: bool, h: usize) -> R<crate::Cfa> {
    let base = crate::Cfa::bayer(pat)?;
    let mut p = String::with_capacity(4);
    for y in 0..2 {
        for x in 0..2 {
            // stored row y is file row h-1-y; (h-1-y) ≡ (h+1+y) mod 2, avoids underflow
            let py = if top_down { h + 1 + y } else { y };
            p.push(base.at(x + xo, py + yo) as char);
        }
    }
    crate::Cfa::bayer(&p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xisf_embedded_and_inline_blocks() {
        // 2x1 Float32 [0.25, 1.0] = bytes 00 00 80 3E 00 00 80 3F: base64 "AACAPgAAgD8=", hex "0000803e0000803f"
        let mk = |inner: &str, loc: &str| {
            let xml = format!("<?xml version=\"1.0\"?><xisf version=\"1.0\" xmlns=\"http://www.pixinsight.com/xisf\"><Image geometry=\"2:1:1\" sampleFormat=\"Float32\" bounds=\"0:1\" colorSpace=\"Gray\" location=\"{loc}\">{inner}</Image></xisf>");
            let mut b = b"XISF0100".to_vec();
            b.extend_from_slice(&(xml.len() as u32).to_le_bytes());
            b.extend_from_slice(&[0; 4]);
            b.extend_from_slice(xml.as_bytes());
            b
        };
        for (inner, loc) in [("<Data encoding=\"base64\">AACA\nPgAAgD8=</Data>", "embedded"), ("0000803e0000803f", "inline:hex"), ("AACAPgAAgD8=", "inline:base64")] {
            assert_eq!(read_xisf(&mk(inner, loc)).unwrap().data, vec![0.25, 1.0], "{loc}");
        }
        assert!(read_xisf(&mk("<Data encoding=\"base64\">A*</Data>", "embedded")).is_err());
    }

    #[test]
    fn xisf_compressed_attachment_embedded_checksum() {
        use std::io::Write;
        let mut img = Image::new(5, 3, 1);
        for (i, v) in img.data.iter_mut().enumerate() { *v = i as f32 / 15.0; }
        let raw: Vec<u8> = img.data.iter().flat_map(|v| v.to_le_bytes()).collect();
        let sh: Vec<u8> = (0..4).flat_map(|j| raw.iter().skip(j).step_by(4).copied().collect::<Vec<_>>()).collect();
        let mut e = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        e.write_all(&sh).unwrap();
        let z = e.finish().unwrap();
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let b64: String = z.chunks(3).flat_map(|c| {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            (0..4).map(move |k| if k <= c.len() { T[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' })
        }).collect();
        let mk = |attrs: &str, inner: &str| {
            let xml = format!("<?xml version=\"1.0\"?><xisf version=\"1.0\" xmlns=\"http://www.pixinsight.com/xisf\"><Image geometry=\"5:3:1\" sampleFormat=\"Float32\" bounds=\"0:1\" colorSpace=\"Gray\" {attrs}>{inner}</Image></xisf>");
            let mut b = b"XISF0100".to_vec();
            b.extend_from_slice(&(xml.len() as u32).to_le_bytes());
            b.extend_from_slice(&[0; 4]);
            b.extend_from_slice(xml.as_bytes());
            b
        };
        let pos = 4096;
        let mut att = mk(&format!("location=\"attachment:{pos}:{}\" compression=\"zlib+sh:60:4\" checksum=\"sha1:00\"", z.len()), "");
        att.resize(pos, 0);
        att.extend_from_slice(&z);
        let got = read_xisf(&att).unwrap();
        assert_eq!(got.data, img.data);
        assert_eq!(got.keyword("LOADNOTE"), Some("XISF checksum present, not verified"));
        let emb = mk("location=\"embedded\"", &format!("<Data compression=\"zlib+sh:60:4\" encoding=\"base64\">{b64}</Data>"));
        assert_eq!(read_xisf(&emb).unwrap().data, img.data);
        let bad = mk("location=\"embedded\"", "<Data compression=\"zstd:60\" encoding=\"base64\">AAAA</Data>");
        assert!(read_xisf(&bad).is_err());
    }

    #[test]
    fn load_ser_and_fz_by_extension() {
        let dir = std::env::temp_dir().join(format!("darkfield-wire-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut b = b"LUCAM-RECORDER".to_vec();
        for v in [0i32, 8, 0, 4, 2, 8, 2] { b.extend_from_slice(&v.to_le_bytes()); }
        b.resize(178, 0);
        b.extend((0..16).map(|i| i as u8));
        let p = dir.join("a.ser");
        std::fs::write(&p, &b).unwrap();
        let img = load(&p).unwrap();
        assert_eq!((img.width, img.height, img.data[5], img.cfa.unwrap().pattern.as_str()), (4, 2, 5.0 / 255.0, "RGGB"));
        let h = load_header(&p).unwrap();
        assert_eq!((h.width, h.height, h.cfa), (4, 2, true));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn xisf_roundtrip() {
        let mut img = Image::new(5, 3, 3);
        for (i, v) in img.data.iter_mut().enumerate() { *v = i as f32 / 45.0; }
        assert_eq!(img, read_xisf(&xisf_bytes(&img)).unwrap());
    }

    fn fits(cards: &[(&str, &str)], data: &[u8]) -> Vec<u8> {
        let mut hdr = String::new();
        for (k, v) in cards { hdr += &format!("{:<80}", format!("{k:<8}= {v:>20}")); }
        hdr += &format!("{:<80}", "END");
        let mut b = hdr.into_bytes();
        b.resize(2880, b' ');
        b.extend_from_slice(data);
        b.resize(2880 + data.len().div_ceil(2880) * 2880, 0);
        b
    }

    #[test]
    fn fits_u16_bzero_and_row_flip() {
        let d: Vec<u8> = [-32768i16, 32767].iter().flat_map(|v| v.to_be_bytes()).collect();
        let b = fits(&[("SIMPLE", "T"), ("BITPIX", "16"), ("NAXIS", "2"), ("NAXIS1", "1"), ("NAXIS2", "2"), ("BZERO", "32768")], &d);
        // FITS row 0 (phys 0) is the bottom -> last row after flip
        assert_eq!(read_fits(&b).unwrap().data, vec![1.0, 0.0]);
    }

    fn bayer_fits(h: usize, extra: &[(&str, &str)]) -> Image {
        let d = vec![0u8; 4 * h * 2];
        let hs = h.to_string();
        let mut cards = vec![("SIMPLE", "T"), ("BITPIX", "16"), ("NAXIS", "2"), ("NAXIS1", "4"), ("NAXIS2", hs.as_str())];
        cards.extend_from_slice(extra);
        read_fits(&fits(&cards, &d)).unwrap()
    }

    #[test]
    fn fits_bayer_pattern_expected_cases() {
        // Expected stored (as-displayed, top-left) pattern, written by hand.
        let cases: &[(&[(&str, &str)], usize, &str)] = &[
            (&[("BAYERPAT", "'RGGB'")], 4, "RGGB"),                                  // no ROWORDER: as-is
            (&[("BAYERPAT", "'RGGB'"), ("ROWORDER", "'BOTTOM-UP'")], 4, "RGGB"),     // bottom-up: as-is
            (&[("BAYERPAT", "'RGGB'"), ("ROWORDER", "'TOP-DOWN'")], 4, "GBRG"),      // Siril's example
            (&[("BAYERPAT", "'RGGB'"), ("ROWORDER", "'TOP-DOWN'")], 3, "RGGB"),      // odd height: flip keeps phase
            (&[("BAYERPAT", "'RGGB'"), ("XBAYROFF", "1")], 4, "GRBG"),               // column offset
            (&[("BAYERPAT", "'RGGB'"), ("ROWORDER", "'TOP-DOWN'")], 1, "RGGB"),      // 1 row: no underflow
        ];
        for (extra, h, want) in cases {
            assert_eq!(bayer_fits(*h, extra).cfa.unwrap().pattern, *want, "{extra:?} h={h}");
        }
    }

    #[test]
    fn fits_bad_bayerpat_still_opens() {
        assert!(bayer_fits(4, &[("BAYERPAT", "'XTRANS'")]).cfa.is_none());
    }

    #[test]
    fn pedestal_keyword_fits_and_xisf() {
        let img = bayer_fits(2, &[("PEDESTAL", "150")]);
        assert!((img.pedestal - 150.0 / 65535.0).abs() < 1e-9);
        let mut x = Image::new(3, 2, 1);
        x.pedestal = 150.0 / 65535.0;
        assert!((read_xisf(&xisf_bytes(&x)).unwrap().pedestal - x.pedestal).abs() < 1e-9);
    }

    #[test]
    fn keywords_fits_quotes_and_xisf_roundtrip() {
        let mut b = fits(&[("SIMPLE", "T"), ("BITPIX", "16"), ("NAXIS", "2"), ("NAXIS1", "2"), ("NAXIS2", "1"),
            ("OBJECT", "'M 31/And'"), ("FILTER", "'Ha  '"), ("EXPTIME", "300.0"), ("NOTE", "'it''s'"), ("BAYERPAT", "'RGGB'")], &[0, 0, 0, 0]);
        let img = read_fits(&b).unwrap();
        assert_eq!(img.keyword("OBJECT"), Some("M 31/And")); // slash inside quotes kept
        assert_eq!(img.keyword("filter"), Some("Ha"));
        assert_eq!(img.keyword("EXPTIME"), Some("300.0"));
        assert_eq!(img.keyword("NOTE"), Some("it's"));
        assert!(img.keyword("BAYERPAT").is_none() && img.keyword("NAXIS1").is_none());
        let back = read_xisf(&xisf_bytes(&img)).unwrap();
        assert_eq!(back.keywords, img.keywords);
        // header-only read
        let dir = std::env::temp_dir().join(format!("darkfield-hdr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (pf, px) = (dir.join("a.fits"), dir.join("a.xisf"));
        b.truncate(5760);
        std::fs::write(&pf, &b).unwrap();
        write_xisf(&img, &px).unwrap();
        for p in [&pf, &px] {
            let h = load_header(p).unwrap();
            assert_eq!((h.width, h.height, h.keyword("OBJECT")), (2, 1, Some("M 31/And")), "{}", p.display());
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn xisf_roundtrip_cfa() {
        let mut img = Image::new(4, 2, 1);
        img.cfa = Some(crate::Cfa::bayer("GRBG").unwrap());
        assert_eq!(img, read_xisf(&xisf_bytes(&img)).unwrap());
    }

    #[test]
    fn fits_float_scale_is_frame_independent() {
        let mk = |hot: f32| {
            let d: Vec<u8> = [1000.0f32, 2000.0, hot].iter().flat_map(|v| v.to_be_bytes()).collect();
            read_fits(&fits(&[("SIMPLE", "T"), ("BITPIX", "-32"), ("NAXIS", "2"), ("NAXIS1", "3"), ("NAXIS2", "1")], &d)).unwrap()
        };
        let (a, b) = (mk(3000.0), mk(60000.0));
        assert_eq!(a.data[..2], b.data[..2]);
        // normalised float with a slight overshoot (Siril stacks) stays normalised, not divided by 65535
        let d: Vec<u8> = [0.12f32, 0.5, 1.057].iter().flat_map(|v| v.to_be_bytes()).collect();
        let s = read_fits(&fits(&[("SIMPLE", "T"), ("BITPIX", "-32"), ("NAXIS", "2"), ("NAXIS1", "3"), ("NAXIS2", "1")], &d)).unwrap();
        assert!((s.data[0] - 0.12).abs() < 1e-6 && (s.data[2] - 1.057).abs() < 1e-6, "{:?}", s.data);
    }
}
