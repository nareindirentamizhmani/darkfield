//! TIFF / PNG / JPEG read+write and the export pipeline. See SPEC.md "Raster formats".
//! Codecs come from the `image`, `tiff` and `png` crates (pure Rust, already linked through eframe; P05 §4.0 D1).
//! EXIF and XMP blocks are built here (EXIF 2.32 / CIPA DC-008; XMP ISO 16684-1, embedding per XMP spec part 3).
use crate::process::Stretch;
use crate::Image;
use rayon::prelude::*;
use std::io::{Cursor, Seek, Write};
use std::path::Path;
use std::sync::Arc;

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth { U8, U16, F32 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TiffCompression { None, Lzw, Deflate }

/// All optional except `software`; written as EXIF (IFD0 + Exif IFD) and XMP.
#[derive(Clone, Debug, PartialEq)]
pub struct Metadata {
    pub software: String,
    pub description: Option<String>,
    pub artist: Option<String>,
    pub copyright: Option<String>,
    /// "YYYY:MM:DD HH:MM:SS" (EXIF format).
    pub date_time: Option<String>,
    /// FITS keywords → XMP `darkfield:FITS` bag; EXPTIME/ISOSPEED/DATE-OBS also feed the Exif IFD. OBJECT → dc:title.
    pub keywords: Vec<(String, String)>,
}

impl Default for Metadata {
    fn default() -> Self {
        Self { software: format!("DarkField {}", env!("CARGO_PKG_VERSION")), description: None, artist: None, copyright: None, date_time: None, keywords: vec![] }
    }
}

/// DarkField-private keywords that never leave the program (import marker, load notes).
fn is_private(k: &str) -> bool { k.eq_ignore_ascii_case("ASDISPLY") || k.eq_ignore_ascii_case("LOADNOTE") }

impl Metadata {
    /// Metadata carried from an image: its keywords (minus the private ASDISPLY/LOADNOTE ones) and an
    /// "OBJECT (FILTER)" description (design choice).
    pub fn from_image(img: &Image) -> Self {
        let description = img.keyword("OBJECT").map(|o| match img.keyword("FILTER") { Some(f) => format!("{o} ({f})"), None => o.to_string() });
        Self { description, keywords: img.keywords.iter().filter(|(k, _)| !is_private(k)).cloned().collect(), ..Self::default() }
    }
}

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub depth: Depth,
    /// 1..=100, default 90.
    pub jpeg_quality: u8,
    /// Default Deflate (+ horizontal predictor for integer depths). Spec said LZW; on the Rosette 16-bit export LZW was
    /// 0.62 s and 21% *larger* than uncompressed, Deflate 0.16 s and 12% smaller (design choice, measured 2026-11-29).
    pub tiff_compression: TiffCompression,
    /// Force BigTIFF; it is also chosen automatically when the uncompressed data exceeds 4 GiB − 64 KiB.
    pub big_tiff: bool,
    /// Bake a display stretch in before conversion: one entry per channel, or one for all.
    pub stretch: Option<Vec<Stretch>>,
    pub metadata: Option<Metadata>,
    /// ICC profile to embed: PNG iCCP, JPEG APP2 (via `image`), TIFF tag 34675 (RECONCILE row 29). P20 fills it.
    pub icc: Option<Arc<Vec<u8>>>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self { depth: Depth::U8, jpeg_quality: 90, tiff_compression: TiffCompression::Deflate, big_tiff: false, stretch: None, metadata: None, icc: None }
    }
}

// ---------------- write ----------------

fn check(img: &Image, o: &ExportOptions) -> R<()> {
    let n = img.width.checked_mul(img.height).and_then(|v| v.checked_mul(img.channels)).ok_or("geometry overflow")?;
    if n == 0 || img.data.len() != n { return Err(format!("bad image geometry {}x{}x{}", img.width, img.height, img.channels)); }
    if img.channels != 1 && img.channels != 3 { return Err(format!("{} channels: only mono or RGB can be exported", img.channels)); }
    if img.width > u32::MAX as usize || img.height > u32::MAX as usize { return Err("image too large".into()); }
    if let Some(s) = &o.stretch {
        if s.len() != 1 && s.len() != img.channels { return Err(format!("{} stretches for {} channels", s.len(), img.channels)); }
    }
    Ok(())
}

/// Interleave (and optionally stretch) into the file's sample type, one row per rayon task.
fn pack<T: Send + Copy + Default>(img: &Image, o: &ExportOptions, f: impl Fn(f32) -> T + Sync) -> Vec<T> {
    let (w, c, n) = (img.width, img.channels, img.width * img.height);
    let st = o.stretch.as_deref();
    let mut out = vec![T::default(); n * c];
    out.par_chunks_mut(w * c).enumerate().for_each(|(y, row)| {
        for (x, px) in row.chunks_exact_mut(c).enumerate() {
            for (ch, s) in px.iter_mut().enumerate() {
                let v = img.data[ch * n + y * w + x];
                *s = f(match st { Some(st) => st[ch.min(st.len() - 1)].apply(v), None => v });
            }
        }
    });
    out
}

// Integers: NaN → 0, clamp to [0,1], round(v·(2ⁿ−1)).
// ponytail: no dither, so 8-bit shows banding on smooth gradients; add triangular dither if users report it.
fn q8(v: f32) -> u8 { if v.is_nan() { 0 } else { (v.clamp(0.0, 1.0) * 255.0).round() as u8 } }
fn q16(v: f32) -> u16 { if v.is_nan() { 0 } else { (v.clamp(0.0, 1.0) * 65535.0).round() as u16 } }

/// Writes by extension: .tif/.tiff, .png, .jpg/.jpeg.
pub fn export(img: &Image, path: &Path, o: &ExportOptions) -> R<()> {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("tif" | "tiff") => write_tiff(img, path, o),
        Some("png") => write_png(img, path, o),
        Some("jpg" | "jpeg") => write_jpeg(img, path, o),
        _ => Err("unsupported export extension (use .tif/.tiff/.png/.jpg/.jpeg)".into()),
    }
}

pub fn write_png(img: &Image, path: &Path, o: &ExportOptions) -> R<()> {
    std::fs::write(path, png_bytes(img, o)?).map_err(|e| e.to_string())
}

fn png_bytes(img: &Image, o: &ExportOptions) -> R<Vec<u8>> {
    check(img, o)?;
    let mut info = png::Info::with_size(img.width as u32, img.height as u32);
    info.color_type = if img.channels == 3 { png::ColorType::Rgb } else { png::ColorType::Grayscale };
    let data: Vec<u8> = match o.depth {
        Depth::U8 => { info.bit_depth = png::BitDepth::Eight; pack(img, o, q8) }
        // PNG stores 16-bit samples big-endian (ISO 15948 §7.1).
        Depth::U16 => { info.bit_depth = png::BitDepth::Sixteen; pack(img, o, q16).iter().flat_map(|v| v.to_be_bytes()).collect() }
        Depth::F32 => return Err("PNG has no 32-bit float; use TIFF".into()),
    };
    // sRGB and iCCP are mutually exclusive (PNG 3rd ed. §11.3.2): an embedded profile wins.
    match &o.icc { Some(p) => info.icc_profile = Some(p.as_slice().to_vec().into()), None => info.srgb = Some(png::SrgbRenderingIntent::Perceptual) }
    if let Some(m) = &o.metadata {
        info.exif_metadata = Some(exif_block(m).into());
        info.utf8_text.push(png::text_metadata::ITXtChunk::new("XML:com.adobe.xmp", xmp_packet(m)));
    }
    let mut out = Vec::new();
    let e = |x: png::EncodingError| format!("PNG: {x}");
    let mut enc = png::Encoder::with_info(&mut out, info).map_err(e)?;
    enc.set_compression(png::Compression::Fast);
    let mut wr = enc.write_header().map_err(e)?;
    wr.write_image_data(&data).map_err(e)?;
    wr.finish().map_err(e)?;
    Ok(out)
}

pub fn write_jpeg(img: &Image, path: &Path, o: &ExportOptions) -> R<()> {
    std::fs::write(path, jpeg_bytes(img, o)?).map_err(|e| e.to_string())
}

fn jpeg_bytes(img: &Image, o: &ExportOptions) -> R<Vec<u8>> {
    use image::ImageEncoder;
    check(img, o)?;
    if o.depth != Depth::U8 { return Err("JPEG is 8-bit only; set depth U8".into()); }
    if img.width > 65535 || img.height > 65535 { return Err("JPEG is limited to 65535 pixels per side".into()); }
    let data = pack(img, o, q8);
    let mut out = Vec::new();
    // Baseline, 4:4:4 (all components 1×1 in SOF0 with image 0.25.10, despite its doc comment saying 4:2:2).
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, o.jpeg_quality.clamp(1, 100));
    if let Some(m) = &o.metadata { enc.set_exif_metadata(exif_block(m)).map_err(|e| e.to_string())?; }
    if let Some(p) = &o.icc { enc.set_icc_profile(p.to_vec()).map_err(|e| e.to_string())?; }
    let ct = if img.channels == 3 { image::ExtendedColorType::Rgb8 } else { image::ExtendedColorType::L8 };
    enc.write_image(&data, img.width as u32, img.height as u32, ct).map_err(|e| format!("JPEG: {e}"))?;
    if let Some(m) = &o.metadata {
        const NS: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
        let mut x = xmp_packet(m);
        if NS.len() + x.len() > 65533 {
            eprintln!("write_jpeg: XMP exceeds one APP1 segment; FITS keyword bag dropped");
            x = xmp(m, false);
        }
        if NS.len() + x.len() <= 65533 {
            // After SOI and the APP0/APP1(Exif) segments the encoder wrote.
            let mut p = 2;
            while out.get(p) == Some(&0xFF) && matches!(out.get(p + 1), Some(0xE0 | 0xE1)) {
                p += 2 + u16::from_be_bytes([out[p + 2], out[p + 3]]) as usize;
            }
            let seg = [&[0xFF, 0xE1][..], &((2 + NS.len() + x.len()) as u16).to_be_bytes(), NS, x.as_bytes()].concat();
            out.splice(p..p, seg);
        }
    }
    Ok(out)
}

pub fn write_tiff(img: &Image, path: &Path, o: &ExportOptions) -> R<()> {
    check(img, o)?;
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut f = std::io::BufWriter::new(f);
    tiff_to(&mut f, img, o)?;
    f.flush().map_err(|e| e.to_string())
}

fn tiff_to<W: Write + Seek>(w: W, img: &Image, o: &ExportOptions) -> R<()> {
    use tiff::encoder::TiffEncoder;
    let bps = match o.depth { Depth::U8 => 1, Depth::U16 => 2, Depth::F32 => 4 };
    let big = o.big_tiff || (img.data.len() as u64) * bps > (4u64 << 30) - 65536;
    let e = |x: tiff::TiffError| format!("TIFF: {x}");
    if big { tiff_write(TiffEncoder::new_big(w).map_err(e)?, img, o) } else { tiff_write(TiffEncoder::new(w).map_err(e)?, img, o) }.map_err(e)
}

fn tiff_write<W: Write + Seek, K: tiff::encoder::TiffKind>(mut e: tiff::encoder::TiffEncoder<W, K>, img: &Image, o: &ExportOptions) -> tiff::TiffResult<()> {
    use tiff::encoder::{colortype::*, Compression, DeflateLevel, Predictor, Rational};
    use tiff::tags::Tag;
    e = e.with_compression(match o.tiff_compression {
        TiffCompression::None => Compression::Uncompressed,
        TiffCompression::Lzw => Compression::Lzw,
        TiffCompression::Deflate => Compression::Deflate(DeflateLevel::Fast),
    });
    // The horizontal predictor is defined for integer samples only (TIFF 6.0 §14).
    if o.depth != Depth::F32 && o.tiff_compression != TiffCompression::None { e = e.with_predictor(Predictor::Horizontal); }
    let exif = match &o.metadata {
        Some(m) => {
            let (et, iso, dto) = exif_fields(m);
            if et.is_none() && iso.is_none() && dto.is_none() { None } else {
                let mut d = e.extra_directory()?;
                if let Some((n, den)) = et { d.write_tag(Tag::Unknown(33434), Rational { n, d: den })?; }
                if let Some(i) = iso { d.write_tag(Tag::Unknown(34855), i)?; }
                if let Some(t) = &dto { d.write_tag(Tag::Unknown(36867), t.as_str())?; }
                Some(d.finish_with_offsets()?.offset)
            }
        }
        None => None,
    };
    let (w, h) = (img.width as u32, img.height as u32);
    match (o.depth, img.channels) {
        (Depth::U8, 1) => tiff_img::<_, _, Gray8>(&mut e, w, h, &pack(img, o, q8), o, exif.as_ref()),
        (Depth::U8, _) => tiff_img::<_, _, RGB8>(&mut e, w, h, &pack(img, o, q8), o, exif.as_ref()),
        (Depth::U16, 1) => tiff_img::<_, _, Gray16>(&mut e, w, h, &pack(img, o, q16), o, exif.as_ref()),
        (Depth::U16, _) => tiff_img::<_, _, RGB16>(&mut e, w, h, &pack(img, o, q16), o, exif.as_ref()),
        // F32 keeps raw values, out-of-range and NaN included: a lossless working file (design choice).
        (Depth::F32, 1) => tiff_img::<_, _, Gray32Float>(&mut e, w, h, &pack(img, o, |v| v), o, exif.as_ref()),
        (Depth::F32, _) => tiff_img::<_, _, RGB32Float>(&mut e, w, h, &pack(img, o, |v| v), o, exif.as_ref()),
    }
}

fn tiff_img<W: Write + Seek, K: tiff::encoder::TiffKind, C: tiff::encoder::colortype::ColorType>(
    e: &mut tiff::encoder::TiffEncoder<W, K>, w: u32, h: u32, data: &[C::Inner], o: &ExportOptions, exif: Option<&K::OffsetType>,
) -> tiff::TiffResult<()>
where [C::Inner]: tiff::encoder::TiffValue {
    use tiff::tags::{Tag, Type};
    let mut im = e.new_image::<C>(w, h)?;
    let d = im.encoder();
    if let Some(m) = &o.metadata {
        if let Some(s) = &m.description { d.write_tag(Tag::ImageDescription, ascii(s).as_str())?; }
        d.write_tag(Tag::Software, ascii(&m.software).as_str())?;
        if let Some(s) = &m.date_time { d.write_tag(Tag::DateTime, ascii(s).as_str())?; }
        if let Some(s) = &m.artist { d.write_tag(Tag::Artist, ascii(s).as_str())?; }
        if let Some(s) = &m.copyright { d.write_tag(Tag::Copyright, ascii(s).as_str())?; }
        d.write_tag(Tag::Unknown(700), xmp_packet(m).as_bytes())?; // XMP, BYTE (XMP spec part 3 §1.1.4)
    }
    if let Some(p) = &o.icc {
        // InterColorProfile is UNDEFINED (TIFF/EP; ICC.1 annex B).
        let entry = d.write_entry_bytes(Type::UNDEFINED, p)?;
        let mut dir = tiff::Directory::empty();
        dir.extend([(Tag::IccProfile, entry)]);
        d.extend_from(&dir);
    }
    if let Some(off) = exif { d.write_tag(Tag::ExifDirectory, off)?; }
    im.write_data(data)
}

// ---------------- EXIF / XMP ----------------

/// 7-bit ASCII for EXIF/TIFF ASCII fields (non-ASCII → '?').
fn ascii(s: &str) -> String { s.chars().map(|c| if c.is_ascii() && c != '\0' { c } else { '?' }).collect() }

fn kw<'a>(m: &'a Metadata, k: &str) -> Option<&'a str> {
    m.keywords.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
}

/// (ExposureTime rational from EXPTIME, ISO from ISOSPEED, DateTimeOriginal from DATE-OBS).
fn exif_fields(m: &Metadata) -> (Option<(u32, u32)>, Option<u16>, Option<String>) {
    let et = kw(m, "EXPTIME").and_then(|v| v.trim().parse::<f64>().ok()).filter(|t| t.is_finite() && *t > 0.0 && *t < 4e8).map(|t| {
        // Photographic convention: 1/N below one second, tenths above.
        if t < 1.0 { (1, (1.0 / t).round().max(1.0) as u32) } else { ((t * 10.0).round() as u32, 10) }
    });
    let iso = kw(m, "ISOSPEED").and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 1.0).map(|v| v.round().min(65535.0) as u16);
    let dto = kw(m, "DATE-OBS").filter(|d| d.len() >= 19 && d.as_bytes()[..19].is_ascii()).map(|d| {
        let d = &d[..19];
        format!("{}:{}:{} {}", &d[0..4], &d[5..7], &d[8..10], &d[11..19])
    });
    (et, iso, dto)
}

/// Appends one little-endian IFD (entries sorted by tag) plus its out-of-line data at the end of `out`.
/// Returns the position of each entry's value field. Offsets are relative to `out[0]` (the TIFF header).
fn put_ifd(out: &mut Vec<u8>, entries: &[(u16, u16, Vec<u8>)]) -> Vec<usize> {
    let start = out.len();
    let mut data_at = start + 2 + 12 * entries.len() + 4;
    let mut extra = Vec::new();
    let mut pos = Vec::new();
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, ty, bytes) in entries {
        let unit = match ty { 3 => 2, 4 => 4, 5 => 8, _ => 1 };
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&((bytes.len() / unit) as u32).to_le_bytes());
        pos.push(out.len());
        if bytes.len() <= 4 {
            let mut v = bytes.clone();
            v.resize(4, 0);
            out.extend_from_slice(&v);
        } else {
            out.extend_from_slice(&(data_at as u32).to_le_bytes());
            extra.extend_from_slice(bytes);
            if bytes.len() % 2 == 1 { extra.push(0); } // word alignment
            data_at = start + 2 + 12 * entries.len() + 4 + extra.len();
        }
    }
    out.extend_from_slice(&[0; 4]); // no next IFD
    out.extend_from_slice(&extra);
    pos
}

/// Little-endian TIFF-structured EXIF (IFD0 + Exif IFD), without the "Exif\0\0" prefix. GPS is never written
/// (privacy; design choice).
pub fn exif_block(m: &Metadata) -> Vec<u8> {
    let a = |s: &str| { let mut v = ascii(s).into_bytes(); v.push(0); v };
    let mut ifd0 = Vec::new();
    if let Some(s) = &m.description { ifd0.push((270, 2, a(s))); }
    ifd0.push((305, 2, a(&m.software)));
    if let Some(s) = &m.date_time { ifd0.push((306, 2, a(s))); }
    if let Some(s) = &m.artist { ifd0.push((315, 2, a(s))); }
    if let Some(s) = &m.copyright { ifd0.push((33432, 2, a(s))); }
    ifd0.push((34665, 4, vec![0; 4])); // Exif IFD pointer, patched below
    let (et, iso, dto) = exif_fields(m);
    let mut sub = Vec::new();
    if let Some((n, d)) = et { sub.push((33434, 5, [n.to_le_bytes(), d.to_le_bytes()].concat())); }
    if let Some(i) = iso { sub.push((34855, 3, i.to_le_bytes().to_vec())); }
    sub.push((36864, 7, b"0232".to_vec())); // ExifVersion (mandatory)
    if let Some(t) = dto { sub.push((36867, 2, a(&t))); }
    let mut out = b"II*\0\x08\0\0\0".to_vec();
    let p = *put_ifd(&mut out, &ifd0).last().unwrap();
    let at = out.len() as u32;
    out[p..p + 4].copy_from_slice(&at.to_le_bytes());
    put_ifd(&mut out, &sub);
    out
}

/// XMP packet with dc:, xmp:, tiff: and darkfield: namespaces.
pub fn xmp_packet(m: &Metadata) -> String { xmp(m, true) }

fn xmp(m: &Metadata, fits: bool) -> String {
    use crate::io::xml_escape as e;
    let alt = |k: &str, v: &str| format!("<{k}><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></{k}>", e(v));
    let mut s = String::from("<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\" xmlns:darkfield=\"http://ns.darkfield.org/1.0/\">");
    s += &format!("<xmp:CreatorTool>{}</xmp:CreatorTool><tiff:Software>{0}</tiff:Software>", e(&m.software));
    if let Some(d) = &m.date_time {
        // EXIF "YYYY:MM:DD HH:MM:SS" → XMP ISO 8601.
        if d.len() >= 19 && d.as_bytes()[..19].is_ascii() { s += &format!("<xmp:CreateDate>{}-{}-{}T{}</xmp:CreateDate>", e(&d[0..4]), e(&d[5..7]), e(&d[8..10]), e(&d[11..19])); }
    }
    if let Some(o) = kw(m, "OBJECT") { s += &alt("dc:title", o); }
    if let Some(d) = &m.description { s += &alt("dc:description", d); }
    if let Some(a) = &m.artist { s += &format!("<dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>", e(a)); }
    if let Some(c) = &m.copyright { s += &alt("dc:rights", c); }
    let keys: Vec<_> = m.keywords.iter().filter(|(k, _)| !is_private(k)).collect();
    if fits && !keys.is_empty() {
        s += "<darkfield:FITS><rdf:Bag>";
        for (k, v) in keys { s += &format!("<rdf:li>{}={}</rdf:li>", e(k), e(v)); }
        s += "</rdf:Bag></darkfield:FITS>";
    }
    s + "</rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>"
}

// ---------------- read ----------------

/// EXIF Orientation 1–8 → upright pixels (decoders return pixels as stored).
fn orient(img: Image, code: u16) -> Image {
    if !(2..=8).contains(&code) { return img; }
    let (w, h, c) = (img.width, img.height, img.channels);
    let (ow, oh) = if code >= 5 { (h, w) } else { (w, h) };
    let mut out = Image { width: ow, height: oh, data: vec![0.0; img.data.len()], ..img.clone() };
    for ch in 0..c {
        let (src, dst) = (&img.data[ch * w * h..][..w * h], &mut out.data[ch * w * h..][..w * h]);
        for y in 0..oh {
            for x in 0..ow {
                let (sx, sy) = match code {
                    2 => (w - 1 - x, y),
                    3 => (w - 1 - x, h - 1 - y),
                    4 => (x, h - 1 - y),
                    5 => (y, x),
                    6 => (y, h - 1 - x),
                    7 => (w - 1 - y, h - 1 - x),
                    _ => (w - 1 - y, x),
                };
                dst[y * ow + x] = src[sy * w + sx];
            }
        }
    }
    out
}

/// Interleaved samples (`spp` per pixel, or planar when `planar`) → planar Image with `cout` channels.
fn planar(w: usize, h: usize, spp: usize, cout: usize, planar: bool, v: &[f32]) -> R<Image> {
    let n = w.checked_mul(h).ok_or("geometry overflow")?;
    if w == 0 || h == 0 || v.len() < n * spp { return Err("truncated image data".into()); }
    let mut img = Image::new(w, h, cout);
    for c in 0..cout {
        let p = &mut img.data[c * n..(c + 1) * n];
        if planar { p.copy_from_slice(&v[c * n..(c + 1) * n]); } else { p.iter_mut().enumerate().for_each(|(i, d)| *d = v[i * spp + c]); }
    }
    Ok(img)
}

fn mark(mut img: Image, v: &str) -> Image {
    img.keywords.push(("ASDISPLY".into(), v.into()));
    img
}

/// PNG or JPEG through `image`: palette expanded, alpha dropped, 8-bit /255, 16-bit /65535, orientation applied.
fn read_dyn<D: image::ImageDecoder>(mut dec: D, what: &str) -> R<Image> {
    use image::DynamicImage as D8;
    let e = |x: image::ImageError| format!("{what}: {x}");
    let code = dec.orientation().map(|o| o.to_exif() as u16).unwrap_or(1);
    let d = D8::from_decoder(dec).map_err(e)?;
    let (w, h) = (d.width() as usize, d.height() as usize);
    let n8 = |b: &[u8]| b.iter().map(|&v| v as f32 / 255.0).collect::<Vec<_>>();
    let n16 = |b: &[u16]| b.iter().map(|&v| v as f32 / 65535.0).collect::<Vec<_>>();
    let (spp, v, wide) = match &d {
        D8::ImageLuma8(b) => (1, n8(b), false),
        D8::ImageLumaA8(b) => (2, n8(b), false),
        D8::ImageRgb8(b) => (3, n8(b), false),
        D8::ImageRgba8(b) => (4, n8(b), false),
        D8::ImageLuma16(b) => (1, n16(b), true),
        D8::ImageLumaA16(b) => (2, n16(b), true),
        D8::ImageRgb16(b) => (3, n16(b), true),
        D8::ImageRgba16(b) => (4, n16(b), true),
        _ => return Err(format!("{what}: unsupported colour type {:?}", d.color())),
    };
    if spp % 2 == 0 { eprintln!("{what}: alpha channel dropped"); }
    let img = planar(w, h, spp, if spp >= 3 { 3 } else { 1 }, false, &v)?;
    // 8-bit sources are display-referred; 16-bit is ambiguous (Part B asks once). Design choice.
    Ok(mark(orient(img, code), if wide { "?" } else { "T" }))
}

pub fn read_png(b: &[u8]) -> R<Image> {
    read_dyn(image::codecs::png::PngDecoder::new(Cursor::new(b)).map_err(|e| format!("PNG: {e}"))?, "PNG")
}

pub fn read_jpeg(b: &[u8]) -> R<Image> {
    read_dyn(image::codecs::jpeg::JpegDecoder::new(Cursor::new(b)).map_err(|e| format!("JPEG: {e}"))?, "JPEG")
}

pub fn read_tiff(b: &[u8]) -> R<Image> {
    use tiff::decoder::{Decoder, DecodingResult as Dr, Limits};
    use tiff::{tags::Tag, ColorType as Ct};
    let e = |x: tiff::TiffError| format!("TIFF: {x}");
    // ponytail: palette (PhotometricInterpretation 3) TIFFs are rejected by the tiff crate's decoder (clean Err);
    // rare for astro data. Expand the ColorMap ourselves if a user brings one.
    // Lift the 256 MiB default (a 16 MP RGB float TIFF is 192 MiB, 64-bit 384 MiB) but keep a cap so a corrupt
    // header can't request an arbitrary allocation.
    let mut lim = Limits::default();
    lim.decoding_buffer_size = 4 << 30;
    lim.intermediate_buffer_size = 1 << 30;
    let mut d = Decoder::new(Cursor::new(b)).map_err(e)?.with_limits(lim);
    let (w, h) = d.dimensions().map_err(e)?;
    let (w, h) = (w as usize, h as usize);
    let (spp, cout, bits) = match d.colortype().map_err(e)? {
        Ct::Gray(n) => (1, 1, n),
        Ct::GrayA(n) => (2, 1, n),
        Ct::RGB(n) | Ct::YCbCr(n) => (3, 3, n),
        Ct::RGBA(n) => (4, 3, n),
        Ct::Multiband { bit_depth, num_samples } => (num_samples as usize, if num_samples >= 3 { 3 } else { 1 }, bit_depth),
        Ct::CMYK(_) | Ct::CMYKA(_) => return Err("TIFF: CMYK is not supported; convert to RGB first".into()),
        other => return Err(format!("TIFF: unsupported colour type {other:?}")),
    };
    if ![8, 16, 32, 64].contains(&bits) { return Err(format!("TIFF: {bits}-bit samples are not supported")); }
    let ct = d.colortype().map_err(e)?;
    let code = d.find_tag_unsigned::<u16>(Tag::Orientation).ok().flatten().unwrap_or(1);
    let mut res = Dr::U8(vec![]);
    let lay = d.read_image_to_buffer(&mut res).map_err(e)?;
    if res.as_buffer(0).byte_len() < lay.complete_len { return Err("TIFF: could not read all planes".into()); }
    let (mut v, float): (Vec<f32>, bool) = match res {
        Dr::U8(v) => (v.iter().map(|&x| x as f32 / 255.0).collect(), false),
        Dr::U16(v) => (v.iter().map(|&x| x as f32 / 65535.0).collect(), false),
        Dr::U32(v) => (v.iter().map(|&x| (x as f64 / u32::MAX as f64) as f32).collect(), false),
        Dr::U64(v) => (v.iter().map(|&x| (x as f64 / u64::MAX as f64) as f32).collect(), false),
        Dr::I8(v) => (v.iter().map(|&x| (x as f32 + 128.0) / 255.0).collect(), false),
        Dr::I16(v) => (v.iter().map(|&x| (x as f32 + 32768.0) / 65535.0).collect(), false),
        Dr::I32(v) => (v.iter().map(|&x| ((x as f64 - i32::MIN as f64) / u32::MAX as f64) as f32).collect(), false),
        Dr::I64(v) => (v.iter().map(|&x| ((x as f64 - i64::MIN as f64) / u64::MAX as f64) as f32).collect(), false),
        Dr::F16(v) => (v.iter().map(|x| x.to_f32()).collect(), true),
        Dr::F32(v) => (v, true),
        Dr::F64(v) => (v.iter().map(|&x| x as f32).collect(), true),
    };
    if float {
        // Same rule as FITS floats (SPEC "FITS"): normalised data is kept, data clearly in ADU (max > 2) is /65535.
        let mx = v.iter().filter(|x| x.is_finite()).fold(f32::MIN, |a, &x| a.max(x));
        if mx > 2.0 { v.iter_mut().for_each(|x| *x /= 65535.0); }
    }
    if matches!(ct, Ct::YCbCr(_)) {
        // JFIF full-range BT.601 (the tiff crate's JPEG path leaves samples as YCbCr).
        for px in v.chunks_exact_mut(3) {
            let (y, cb, cr) = (px[0], px[1] - 0.5, px[2] - 0.5);
            px[0] = (y + 1.402 * cr).clamp(0.0, 1.0);
            px[1] = (y - 0.344136 * cb - 0.714136 * cr).clamp(0.0, 1.0);
            px[2] = (y + 1.772 * cb).clamp(0.0, 1.0);
        }
    }
    if spp > cout { eprintln!("TIFF: {} extra sample(s) dropped", spp - cout); }
    let img = planar(w, h, spp, cout, lay.planes > 1, &v)?;
    let img = orient(img, code);
    Ok(match (float, bits) { (true, _) => img, (false, 8) => mark(img, "T"), _ => mark(img, "?") })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf { std::env::temp_dir().join(format!("darkfield-raster-{}-{name}", std::process::id())) }

    /// Values on the n-bit grid so integer round-trips are exact.
    fn grid(w: usize, h: usize, c: usize, levels: f32) -> Image {
        let mut img = Image::new(w, h, c);
        for (i, v) in img.data.iter_mut().enumerate() { *v = ((i * 37 % 251) as f32 / 250.0 * levels).round() / levels; }
        img
    }

    fn smooth(w: usize, h: usize, c: usize) -> Image {
        let mut img = Image::new(w, h, c);
        for ch in 0..c {
            for y in 0..h {
                for x in 0..w {
                    img.data[ch * w * h + y * w + x] = 0.2 + 0.6 * ((x as f32 / 40.0 + ch as f32).sin() * (y as f32 / 30.0).cos() * 0.5 + 0.5);
                }
            }
        }
        img
    }

    fn psnr(a: &Image, b: &Image) -> f64 {
        let mse = a.data.iter().zip(&b.data).map(|(x, y)| ((x - y) as f64).powi(2)).sum::<f64>() / a.data.len() as f64;
        10.0 * (1.0 / mse).log10()
    }

    fn strip(mut img: Image) -> Image { img.keywords.retain(|(k, _)| k != "ASDISPLY"); img }

    fn tiff_rt(img: &Image, o: &ExportOptions) -> Image {
        let p = tmp(&format!("{:?}{:?}{}.tif", o.depth, o.tiff_compression, img.channels));
        write_tiff(img, &p, o).unwrap();
        let back = read_tiff(&std::fs::read(&p).unwrap()).unwrap();
        let _ = std::fs::remove_file(p);
        strip(back)
    }

    fn png_chunks(b: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut p = 8;
        let mut v = vec![];
        while p + 8 <= b.len() {
            let n = u32::from_be_bytes(b[p..p + 4].try_into().unwrap()) as usize;
            v.push((String::from_utf8_lossy(&b[p + 4..p + 8]).into_owned(), b[p + 8..p + 8 + n].to_vec()));
            p += 12 + n;
        }
        v
    }

    fn jpeg_segments(b: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let mut p = 2;
        let mut v = vec![];
        while p + 4 <= b.len() && b[p] == 0xFF && b[p + 1] != 0xDA {
            let n = u16::from_be_bytes([b[p + 2], b[p + 3]]) as usize;
            v.push((b[p + 1], b[p + 4..p + 2 + n].to_vec()));
            p += 2 + n;
        }
        v
    }

    fn meta() -> Metadata {
        Metadata {
            description: Some("Rosette <Nebula> & co".into()), artist: Some("Me".into()), copyright: Some("CC BY 4.0".into()),
            date_time: Some("2026:11:29 21:00:00".into()),
            keywords: vec![("OBJECT".into(), "NGC 2244".into()), ("EXPTIME".into(), "300".into()), ("ISOSPEED".into(), "1600.".into()),
                ("DATE-OBS".into(), "2022-03-04T21:02:38".into()), ("ASDISPLY".into(), "T".into())],
            ..Metadata::default()
        }
    }

    #[test]
    fn tiff_roundtrip_u8_u16_f32_mono_rgb() {
        for c in [1, 3] {
            let o = ExportOptions { tiff_compression: TiffCompression::None, ..Default::default() };
            let g8 = grid(9, 7, c, 255.0);
            assert_eq!(tiff_rt(&g8, &o).data, g8.data);
            let g16 = grid(9, 7, c, 65535.0);
            assert_eq!(tiff_rt(&g16, &ExportOptions { depth: Depth::U16, ..o.clone() }).data, g16.data);
            let mut f = smooth(9, 7, c);
            f.data[2] = 1.43;
            f.data[3] = f32::NAN;
            f.data[4] = -0.2;
            let back = tiff_rt(&f, &ExportOptions { depth: Depth::F32, ..o.clone() });
            assert_eq!((back.width, back.height, back.channels), (9, 7, c));
            assert!(back.data.iter().zip(&f.data).all(|(a, b)| a.to_bits() == b.to_bits()));
        }
    }

    #[test]
    fn tiff_lzw_deflate_predictor_roundtrip() {
        for comp in [TiffCompression::Lzw, TiffCompression::Deflate] {
            for depth in [Depth::U8, Depth::U16, Depth::F32] {
                let img = if depth == Depth::F32 { smooth(70, 33, 3) } else { grid(70, 33, 3, if depth == Depth::U8 { 255.0 } else { 65535.0 }) };
                let o = ExportOptions { depth, tiff_compression: comp, ..Default::default() };
                assert_eq!(tiff_rt(&img, &o).data, img.data, "{comp:?} {depth:?}");
            }
        }
    }

    #[test]
    fn bigtiff_flag_writes_magic_43() {
        let img = grid(5, 4, 3, 65535.0);
        let p = tmp("big.tif");
        write_tiff(&img, &p, &ExportOptions { depth: Depth::U16, big_tiff: true, metadata: Some(meta()), ..Default::default() }).unwrap();
        let b = std::fs::read(&p).unwrap();
        let _ = std::fs::remove_file(p);
        assert_eq!(&b[2..4], &[43, 0]);
        assert_eq!(strip(read_tiff(&b).unwrap()).data, img.data);
    }

    #[test]
    fn tiff_tags_exif_xmp_icc() {
        let icc = Arc::new(vec![7u8; 300]);
        let mut c = Cursor::new(Vec::new());
        tiff_to(&mut c, &grid(4, 4, 1, 255.0), &ExportOptions { metadata: Some(meta()), icc: Some(icc.clone()), ..Default::default() }).unwrap();
        let b = c.into_inner();
        let mut d = tiff::decoder::Decoder::new(Cursor::new(&b)).unwrap();
        use tiff::tags::Tag;
        assert_eq!(d.get_tag_ascii_string(Tag::Software).unwrap(), format!("DarkField {}", env!("CARGO_PKG_VERSION")));
        assert_eq!(d.get_tag_ascii_string(Tag::ImageDescription).unwrap(), "Rosette <Nebula> & co");
        assert_eq!(d.get_tag_ascii_string(Tag::Copyright).unwrap(), "CC BY 4.0");
        assert_eq!(d.get_tag_u8_vec(Tag::IccProfile).unwrap(), *icc);
        let x = String::from_utf8(d.get_tag_u8_vec(Tag::Unknown(700)).unwrap()).unwrap();
        assert!(roxmltree::Document::parse(&x).is_ok() && x.contains("EXPTIME=300"));
        let exif = d.get_tag_u32(Tag::ExifDirectory).unwrap() as usize;
        let sub = crate::cr2::ifd(&b, exif).unwrap();
        assert_eq!(crate::cr2::tag(&b, &sub, 33434).unwrap().unwrap(), [300u32 * 10, 10].map(u32::to_le_bytes).concat());
        assert_eq!(crate::cr2::num(crate::cr2::tag(&b, &sub, 34855).unwrap().unwrap()).unwrap(), 1600);
    }

    #[test]
    fn png_roundtrip_16bit_exact() {
        for c in [1, 3] {
            let img = grid(11, 6, c, 65535.0);
            let b = png_bytes(&img, &ExportOptions { depth: Depth::U16, ..Default::default() }).unwrap();
            let back = read_png(&b).unwrap();
            assert_eq!(back.keyword("ASDISPLY"), Some("?"));
            assert_eq!(strip(back).data, img.data);
            let img8 = grid(11, 6, c, 255.0);
            assert_eq!(strip(read_png(&png_bytes(&img8, &ExportOptions::default()).unwrap()).unwrap()).data, img8.data);
        }
        assert!(png_bytes(&grid(2, 2, 1, 1.0), &ExportOptions { depth: Depth::F32, ..Default::default() }).is_err());
    }

    #[test]
    fn png_has_srgb_exif_xmp_chunks() {
        let b = png_bytes(&grid(4, 4, 3, 255.0), &ExportOptions { metadata: Some(meta()), ..Default::default() }).unwrap();
        let ch = png_chunks(&b);
        let names: Vec<_> = ch.iter().map(|c| c.0.as_str()).collect();
        assert!(names.contains(&"sRGB") && names.contains(&"eXIf") && names.contains(&"iTXt"), "{names:?}");
        let exif = &ch.iter().find(|c| c.0 == "eXIf").unwrap().1;
        assert_eq!(exif, &exif_block(&meta()));
        let itxt = &ch.iter().find(|c| c.0 == "iTXt").unwrap().1;
        assert!(itxt.starts_with(b"XML:com.adobe.xmp\0"));
        // with an ICC profile: iCCP instead of sRGB
        let b = png_bytes(&grid(4, 4, 3, 255.0), &ExportOptions { icc: Some(Arc::new(vec![1; 200])), ..Default::default() }).unwrap();
        let names: Vec<_> = png_chunks(&b).into_iter().map(|c| c.0).collect();
        assert!(names.contains(&"iCCP".to_string()) && !names.contains(&"sRGB".to_string()));
    }

    #[test]
    fn jpeg_q90_psnr_over_40db_on_smooth_image() {
        let img = smooth(160, 120, 3);
        let back = strip(read_jpeg(&jpeg_bytes(&img, &ExportOptions::default()).unwrap()).unwrap());
        assert_eq!((back.width, back.height, back.channels), (160, 120, 3));
        let p = psnr(&img, &back);
        assert!(p > 40.0, "PSNR {p}");
        assert!(jpeg_bytes(&img, &ExportOptions { depth: Depth::U16, ..Default::default() }).is_err());
    }

    #[test]
    fn jpeg_mono_is_single_component() {
        let b = jpeg_bytes(&smooth(32, 24, 1), &ExportOptions::default()).unwrap();
        let sof = jpeg_segments(&b).into_iter().find(|s| s.0 == 0xC0).unwrap().1;
        assert_eq!(sof[5], 1);
        let rgb = jpeg_bytes(&smooth(32, 24, 3), &ExportOptions::default()).unwrap();
        let sof = jpeg_segments(&rgb).into_iter().find(|s| s.0 == 0xC0).unwrap().1;
        assert_eq!(sof[5], 3);
        assert!([7, 10, 13].iter().all(|&i| sof[i] == 0x11), "4:4:4 sampling"); // U-TIF2 record
        assert_eq!(read_jpeg(&b).unwrap().channels, 1);
    }

    #[test]
    fn jpeg_xmp_app1_present_and_parses_with_roxmltree() {
        let b = jpeg_bytes(&smooth(16, 16, 3), &ExportOptions { metadata: Some(meta()), icc: Some(Arc::new(vec![3; 100])), ..Default::default() }).unwrap();
        let segs = jpeg_segments(&b);
        let markers: Vec<u8> = segs.iter().map(|s| s.0).collect();
        assert_eq!(&markers[..4], &[0xE0, 0xE1, 0xE1, 0xE2], "APP0, Exif, XMP, ICC");
        assert!(segs[1].1.starts_with(b"Exif\0\0"));
        let x = segs[2].1.strip_prefix(b"http://ns.adobe.com/xap/1.0/\0".as_slice()).unwrap();
        let x = std::str::from_utf8(x).unwrap();
        let doc = roxmltree::Document::parse(x).unwrap();
        let title = doc.descendants().find(|n| n.has_tag_name("title")).unwrap();
        assert_eq!(title.descendants().find(|n| n.has_tag_name("li")).unwrap().text(), Some("NGC 2244"));
        let desc = doc.descendants().find(|n| n.has_tag_name("description")).unwrap();
        assert_eq!(desc.descendants().find(|n| n.has_tag_name("li")).unwrap().text(), Some("Rosette <Nebula> & co"));
        assert!(segs[3].1.starts_with(b"ICC_PROFILE\0"));
        assert!(read_jpeg(&b).is_ok());
        // a huge FITS bag is dropped rather than overflowing the segment
        let mut m = meta();
        m.keywords.extend((0..3000).map(|i| (format!("K{i}"), "x".repeat(30))));
        let b = jpeg_bytes(&smooth(16, 16, 1), &ExportOptions { metadata: Some(m), ..Default::default() }).unwrap();
        let x = jpeg_segments(&b).into_iter().find(|s| s.1.starts_with(b"http://ns.adobe.com/xap")).unwrap().1;
        assert!(!String::from_utf8_lossy(&x).contains("darkfield:FITS"));
    }

    #[test]
    fn exif_block_parses_as_tiff_ifd() {
        use crate::cr2::{ascii as a, ifd, num, tag};
        let b = exif_block(&meta());
        assert_eq!(&b[..4], b"II*\0");
        let d0 = ifd(&b, 8).unwrap();
        assert_eq!(a(tag(&b, &d0, 270).unwrap().unwrap()), "Rosette <Nebula> & co");
        assert!(a(tag(&b, &d0, 305).unwrap().unwrap()).starts_with("DarkField"));
        assert_eq!(a(tag(&b, &d0, 33432).unwrap().unwrap()), "CC BY 4.0");
        let sub = ifd(&b, num(tag(&b, &d0, 34665).unwrap().unwrap()).unwrap()).unwrap();
        let et = tag(&b, &sub, 33434).unwrap().unwrap();
        let (n, d) = (u32::from_le_bytes(et[..4].try_into().unwrap()), u32::from_le_bytes(et[4..].try_into().unwrap()));
        assert_eq!(n as f64 / d as f64, 300.0);
        assert_eq!(num(tag(&b, &sub, 34855).unwrap().unwrap()).unwrap(), 1600);
        assert_eq!(a(tag(&b, &sub, 36867).unwrap().unwrap()), "2022:03:04 21:02:38");
        let short = Metadata { keywords: vec![("EXPTIME".into(), "0.01".into())], ..Metadata::default() };
        let b = exif_block(&short);
        let sub = ifd(&b, num(tag(&b, &ifd(&b, 8).unwrap(), 34665).unwrap().unwrap()).unwrap()).unwrap();
        assert_eq!(tag(&b, &sub, 33434).unwrap().unwrap(), [1u32, 100].map(u32::to_le_bytes).concat());
    }

    #[test]
    fn export_bakes_stretch_and_clamps() {
        let mut img = Image::new(4, 1, 1);
        img.data = vec![0.0, 0.1, 0.5, 2.0];
        let st = Stretch { shadows: 0.0, midtones: 0.1, highlights: 1.0 };
        let p = tmp("st.png");
        export(&img, &p, &ExportOptions { depth: Depth::U16, stretch: Some(vec![st]), ..Default::default() }).unwrap();
        let back = read_png(&std::fs::read(&p).unwrap()).unwrap();
        let _ = std::fs::remove_file(&p);
        for (b, v) in back.data.iter().zip(&img.data) { assert_eq!(*b, (st.apply(*v) * 65535.0).round() / 65535.0); }
        // no stretch: out-of-range clamps
        let b = png_bytes(&img, &ExportOptions::default()).unwrap();
        assert_eq!(read_png(&b).unwrap().data[3], 1.0);
        assert!(export(&img, &tmp("x.bmp"), &ExportOptions::default()).is_err());
        assert!(png_bytes(&img, &ExportOptions { stretch: Some(vec![st; 2]), ..Default::default() }).is_err());
    }

    #[test]
    fn export_nan_becomes_zero() {
        let mut img = Image::new(2, 1, 1);
        img.data = vec![f32::NAN, 1.0];
        assert_eq!(read_png(&png_bytes(&img, &ExportOptions::default()).unwrap()).unwrap().data, vec![0.0, 1.0]);
        let back = tiff_rt(&img, &ExportOptions { depth: Depth::U16, ..Default::default() });
        assert_eq!(back.data, vec![0.0, 1.0]);
        let st = Some(vec![Stretch::default()]);
        assert_eq!(read_png(&png_bytes(&img, &ExportOptions { stretch: st, ..Default::default() }).unwrap()).unwrap().data, vec![0.0, 1.0]);
    }

    #[test]
    fn read_sets_asdisply_for_integer_sources() {
        let p = tmp("a.tif");
        let g = grid(3, 3, 1, 255.0);
        write_tiff(&g, &p, &ExportOptions::default()).unwrap();
        assert_eq!(read_tiff(&std::fs::read(&p).unwrap()).unwrap().keyword("ASDISPLY"), Some("T"));
        write_tiff(&g, &p, &ExportOptions { depth: Depth::U16, ..Default::default() }).unwrap();
        assert_eq!(read_tiff(&std::fs::read(&p).unwrap()).unwrap().keyword("ASDISPLY"), Some("?"));
        write_tiff(&g, &p, &ExportOptions { depth: Depth::F32, ..Default::default() }).unwrap();
        assert_eq!(read_tiff(&std::fs::read(&p).unwrap()).unwrap().keyword("ASDISPLY"), None);
        let _ = std::fs::remove_file(p);
        assert_eq!(read_png(&png_bytes(&g, &ExportOptions::default()).unwrap()).unwrap().keyword("ASDISPLY"), Some("T"));
        assert_eq!(read_jpeg(&jpeg_bytes(&g, &ExportOptions::default()).unwrap()).unwrap().keyword("ASDISPLY"), Some("T"));
    }

    #[test]
    fn asdisply_not_written() {
        let mut img = grid(4, 4, 1, 255.0);
        img.keywords = vec![("ASDISPLY".into(), "T".into())];
        let m = Metadata::from_image(&img);
        assert!(m.keywords.is_empty());
        let m = meta(); // contains ASDISPLY explicitly
        assert!(!xmp_packet(&m).contains("ASDISPLY"));
        assert!(!String::from_utf8_lossy(&jpeg_bytes(&img, &ExportOptions { metadata: Some(m.clone()), ..Default::default() }).unwrap()).contains("ASDISPLY"));
        assert!(!String::from_utf8_lossy(&png_bytes(&img, &ExportOptions { metadata: Some(m), ..Default::default() }).unwrap()).contains("ASDISPLY"));
    }

    #[test]
    fn read_rejects_cmyk() {
        let mut c = Cursor::new(Vec::new());
        tiff::encoder::TiffEncoder::new(&mut c).unwrap().write_image::<tiff::encoder::colortype::CMYK8>(2, 2, &[0u8; 16]).unwrap();
        let err = read_tiff(&c.into_inner()).unwrap_err();
        assert!(err.contains("CMYK"), "{err}");
        assert!(read_tiff(b"II*\0garbage").is_err());
        assert!(read_png(b"\x89PNG\r\n\x1a\n").is_err());
        assert!(read_jpeg(&[0xFF, 0xD8, 0xFF]).is_err());
    }

    #[test]
    fn tiff_palette_and_alpha() {
        use tiff::{encoder::{colortype::*, TiffEncoder}, tags::Tag};
        let mut c = Cursor::new(Vec::new());
        {
            let mut e = TiffEncoder::new(&mut c).unwrap();
            let mut im = e.new_image::<Gray8>(2, 1).unwrap();
            let mut cm = vec![0u16; 768];
            cm[1] = 65535; // index 1: red
            cm[256 + 2] = 65535; // index 2: green
            im.encoder().write_tag(Tag::PhotometricInterpretation, 3u16).unwrap();
            im.encoder().write_tag(Tag::ColorMap, &cm[..]).unwrap();
            im.write_data(&[1u8, 2]).unwrap();
        }
        assert!(read_tiff(&c.into_inner()).is_err()); // palette TIFF: clean error (ponytail in read_tiff)
        let mut c = Cursor::new(Vec::new());
        TiffEncoder::new(&mut c).unwrap().write_image::<RGBA8>(1, 1, &[255, 0, 51, 7]).unwrap();
        let img = read_tiff(&c.into_inner()).unwrap();
        assert_eq!((img.channels, img.data.clone()), (3, vec![1.0, 0.0, 0.2]));
    }

    #[test]
    fn png_palette_and_low_bit_expand() {
        let enc = |ct: png::ColorType, bd: png::BitDepth, plte: Option<Vec<u8>>, data: &[u8]| {
            let mut out = Vec::new();
            let mut e = png::Encoder::new(&mut out, 4, 1);
            e.set_color(ct);
            e.set_depth(bd);
            if let Some(p) = plte { e.set_palette(p); }
            let mut w = e.write_header().unwrap();
            w.write_image_data(data).unwrap();
            w.finish().unwrap();
            out
        };
        // 2-bit indexed: indices 0,1,2,3 → black, red, green, white
        let b = enc(png::ColorType::Indexed, png::BitDepth::Two, Some(vec![0, 0, 0, 255, 0, 0, 0, 255, 0, 255, 255, 255]), &[0b00_01_10_11]);
        let img = strip(read_png(&b).unwrap());
        assert_eq!(img.channels, 3);
        assert_eq!(img.data, vec![0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
        // 1-bit grey: 1,0,1,0
        let img = strip(read_png(&enc(png::ColorType::Grayscale, png::BitDepth::One, None, &[0b1010_0000])).unwrap());
        assert_eq!((img.channels, img.data.clone()), (1, vec![1.0, 0.0, 1.0, 0.0]));
    }

    #[test]
    fn orientation_6_rotates() {
        use image::ImageEncoder;
        // 32×16 stored, white 8×8 marker at the stored top-left.
        let (w, h) = (32usize, 16usize);
        let px: Vec<u8> = (0..w * h).map(|i| if i % w < 8 && i / w < 8 { 255 } else { 0 }).collect();
        // Minimal EXIF: IFD0 with Orientation (274, SHORT) = 6.
        let exif = [b"II*\0\x08\0\0\0\x01\0".as_slice(), &274u16.to_le_bytes(), &3u16.to_le_bytes(), &1u32.to_le_bytes(), &[6, 0, 0, 0], &[0; 4]].concat();
        let mut b = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut b, 95);
        enc.set_exif_metadata(exif).unwrap();
        enc.write_image(&px, w as u32, h as u32, image::ExtendedColorType::L8).unwrap();
        let img = read_jpeg(&b).unwrap();
        assert_eq!((img.width, img.height), (16, 32));
        let mean = |x0: usize, y0: usize| (0..8).flat_map(|y| (0..8).map(move |x| (x, y))).map(|(x, y)| img.data[(y0 + y) * 16 + x0 + x]).sum::<f32>() / 64.0;
        // 90° clockwise: the marker moves to the top-right (5 would leave it top-left, 7/8 bottom).
        assert!(mean(8, 0) > 0.9 && mean(0, 0) < 0.1 && mean(0, 24) < 0.1 && mean(8, 24) < 0.1);
        // the pure transform, all eight codes, on a 3×2 ramp
        let mut r = Image::new(3, 2, 1);
        r.data = vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        let o = |c| orient(r.clone(), c).data;
        assert_eq!(o(1), vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(o(2), vec![2.0, 1.0, 0.0, 5.0, 4.0, 3.0]);
        assert_eq!(o(3), vec![5.0, 4.0, 3.0, 2.0, 1.0, 0.0]);
        assert_eq!(o(4), vec![3.0, 4.0, 5.0, 0.0, 1.0, 2.0]);
        assert_eq!(o(5), vec![0.0, 3.0, 1.0, 4.0, 2.0, 5.0]);
        assert_eq!(o(6), vec![3.0, 0.0, 4.0, 1.0, 5.0, 2.0]);
        assert_eq!(o(7), vec![5.0, 2.0, 4.0, 1.0, 3.0, 0.0]);
        assert_eq!(o(8), vec![2.0, 5.0, 1.0, 4.0, 0.0, 3.0]);
    }

    #[test]
    fn bad_inputs_are_err_not_panic() {
        let o = ExportOptions::default();
        // multi-byte text in DATE-OBS (e.g. U+FFFD from a lossy header) must not panic the EXIF/XMP builders
        let m = Metadata { date_time: Some("2026:11:2\u{fffd}9 21:00:00".into()), keywords: vec![("DATE-OBS".into(), "2022-03-0\u{fffd}4T21:02:38".into())], ..Metadata::default() };
        assert!(!exif_block(&m).is_empty() && !xmp_packet(&m).is_empty());
        assert!(jpeg_bytes(&Image::new(2, 2, 1), &ExportOptions { metadata: Some(m.clone()), ..o.clone() }).is_ok());
        let mut c = Cursor::new(Vec::new());
        assert!(tiff_to(&mut c, &Image::new(2, 2, 1), &ExportOptions { metadata: Some(m), ..o.clone() }).is_ok());
        let mut bad = Image::new(2, 2, 1);
        bad.data.pop();
        assert!(png_bytes(&bad, &o).is_err() && jpeg_bytes(&bad, &o).is_err());
        assert!(write_tiff(&bad, &tmp("bad.tif"), &o).is_err());
        assert!(png_bytes(&Image::new(0, 0, 1), &o).is_err());
        assert!(jpeg_bytes(&Image::new(2, 2, 2), &o).is_err());
        let one = Image::new(1, 1, 1);
        assert!(png_bytes(&one, &o).is_ok() && jpeg_bytes(&one, &o).is_ok());
        assert!(write_tiff(&one, &tmp("one.tif"), &o).is_ok());
        let _ = std::fs::remove_file(tmp("one.tif"));
    }
}
