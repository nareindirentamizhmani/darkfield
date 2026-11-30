# P05 — File formats: export for sharing, raster import, FITS write, SER, tiled FITS, XISF compression, other camera raws

> ROADMAP items: #18 rest (P00 = CR2, in flight) · Wave: 1 · Effort: **L overall; split into three independent slices** (P05a S–M, P05b M, P05c M; CR3 deferred) · Depends on: P00 merged (slice C reuses `cr2.rs` helpers; slices A/B only share the `io.rs` dispatch arms) · Parallel-safe with: P01–P04 (no shared files apart from the controller-merged `lib.rs` line and the `io.rs` wiring, merged serially by the controller in §7). **Coordinate with:** P06 (X-Trans debayer consumes slice C's RAF CFA), P13 calls `raster::write_png`; P16 calls `fits_write::write_fits(…, FitsBitpix::F32)`/`raster::write_tiff`; P20 fills `ExportOptions.icc` and P05a embeds it.

## 1. Goal and user value
DarkField can read and write XISF/FITS and read Canon CR2 (P00). It cannot yet:
- **Share a result.** No JPEG/PNG/TIFF export exists. This is the last step of every one of the 30 tutorial videos and written guides ("export for social media / print"). ROADMAP #18 says "export for sharing".
- **Open a JPEG/PNG/TIFF**, for example to compare with the user's own `RosetteNebulaPost.jpg` target, or to continue from a 16-bit TIFF made elsewhere.
- **Write FITS**, which P16's external tools and other stackers need.
- **Read the other main DSLR/mirrorless raws** (Nikon, Sony, Fujifilm, DNG).
- **Read SER video** (planetary), **tile-compressed FITS** (`.fz`, common from observatories and some capture programs), or **compressed XISF** (PixInsight 1.9.6 masters written with compression).

Steps: export is **Finish** (step 6) plus the top-bar Save. Import and raws are the Open dialog and the Stack step's file lists.

### Slices (recommended split; each is one implementer, new files only)
| Slice | Content | Effort | Wave |
|---|---|---|---|
| **P05a** | TIFF/PNG/JPEG read and write (8/16/32f), BigTIFF, EXIF/XMP, FITS write, export card | S–M | 1 |
| **P05b** | SER read, tile-compressed FITS read (RICE_1, GZIP_1/2, NOCOMPRESS, dither 1/2), XISF compressed blocks (zlib, lz4, lz4hc, ±shuffle; zstd by decision D2), XISF Rev 1/2 reader conformance | M | 1 |
| **P05c** | DNG, Sony ARW, Fujifilm RAF (uncompressed), Nikon NEF (uncompressed; lossless compressed only if U-NEF1 resolves) | M | 1 (after P00 merged) |
| (P05d) | Canon CR3 (ISO-BMFF + CRX), compressed RAF, lossy DNG | L | deferred, see §3 |

## 2. PixInsight reference (clean-room sources only)
- **No local tool doc** for the format modules. Facts come from:
  - `research/official-tutorials-and-releases.md` (1.9.6 build 1713: "New formats: PNG, WebP, JPEG XL, read-only tile-compressed FITS, BigTIFF, XMP/EXIF").
  - The Debayer and DrizzleIntegration docs, for the `raw`/`cfa` input-hint semantics: "Load a raw Bayer RGB image without interpolation, no white balancing, no black point correction, with unused frame areas cropped, no frame rotation, no highlights clipping, and no noise reduction" (`/Applications/PixInsight/doc/tools/Debayer/Debayer.html` §2.5). P00 follows this for CR2, and slice C keeps the same contract.
  - LibRaw versions in PixInsight (0.21.3 in 1.9.0, 0.22.0 in 1.9.4; release notes). These name the black box only. **LibRaw/dcraw source must not be read** (RULES).
- **XISF spec, local:** `/Applications/PixInsight/doc/docs/XISF-1.0-spec/XISF-1.0-spec.html`, now at **Revision 2**.
  - *Correction to ROADMAP "Findings":* the SHA-3/FIPS 202 fix is in **Revision 1** (Sept 2026). Revision 2 (Oct 2026) only defines **uncompressed subblocks** (stored when ci = ui), and readers "shall verify that each compressed subblock decompresses to exactly its uncompressed length".
  - Revision 1 adds:
    - the `zstd`/`zstd+sh` codecs, with "A decoder claiming conformance … must support them; a decoder that does not support the codec … shall treat the block as unavailable and keep the rest of the XISF unit accessible"
    - mandatory SHA-1/SHA-256/SHA-512 verification for baseline decoders
    - `true/false` and `1/0` booleans, and `nan`/`inf` text
    - "LZ4 and LZ4_HC data are stored in the LZ4 block format and Zstandard data as one frame per subblock … byte shuffling is applied to entire data blocks before their division into subblocks … the byteOrder attribute applies to uncompressed data" (spec §2.2 and §10.6).
- **FITS tiled image compression:**
  - FITS Standard 4.0 §10 (https://fits.gsfc.nasa.gov/standard40/fits_standard40aa-le.pdf): `ZCMPTYPE` values; Rice keywords `BLOCKSIZE` (16/32, default 32) and `BYTEPIX` (1/2/4/8, default 4).
  - Tiled Image Convention v2.3 (White, Greenfield, Pence, Tody, Seaman 2013, https://fits.gsfc.nasa.gov/registry/tilecompression/tilecompression2.3.pdf):
    - keywords ZIMAGE, ZBITPIX, ZNAXISn, ZTILEn, ZQUANTIZ, ZDITHER0 (1..10000), ZBLANK; columns COMPRESSED_DATA, GZIP_COMPRESSED_DATA, UNCOMPRESSED_DATA, ZSCALE, ZZERO
    - dequantisation `F = ((I − R + 0.5)·ZSCALE) + ZZERO`
    - the dither sequence: Park–Miller, a = 16807, m = 2147483647, seed 1, 10000 floats `seed/m`; "the 10000th value of seed must equal 1043618065"
    - per tile: I0 = (tile_number − 1 + ZDITHER0) mod 10000, I1 = INT(RN(I0)·500); I1 increments per pixel (NaN pixels too); on reaching 10000, I0 += 1 (wrapping to 0) and I1 is recomputed
    - SUBTRACTIVE_DITHER_2: −2147483647 ↦ 0.0 exactly
  - The **Rice bitstream itself is not described** in either document. They cite Rice, Yeh & Miller 1993 (AIAA-93-4541-CP) and White & Becker 1998. See U-RICE.
- **SER:** "SER format description version 3", H. Wilkens and G. Hahn, 2014-02-06 (http://www.grischa-hahn.homepage.t-online.de/astro/ser/, mirrored at https://free-astro.org/images/5/51/SER_Doc_V3b.pdf; text extracted this session).
  - The header is 178 bytes, all integers little-endian:

    | Offset | Size | Field |
    |---|---|---|
    | 0 | 14 | FileID `LUCAM-RECORDER` |
    | 14 | 4 | LuID |
    | 18 | 4 | ColorID: MONO 0; BAYER_RGGB 8, GRBG 9, GBRG 10, BGGR 11; BAYER_CYYM 16, YCMY 17, YMCY 18, MYYC 19; RGB 100, BGR 101 |
    | 22 | 4 | LittleEndian |
    | 26 | 4 | ImageWidth |
    | 30 | 4 | ImageHeight |
    | 34 | 4 | PixelDepthPerPlane: 1–8 → 1 byte, 9–16 → 2 bytes |
    | 38 | 4 | FrameCount |
    | 42 | 40 | Observer |
    | 82 | 40 | Instrument |
    | 122 | 40 | Telescope |
    | 162 | 8 | DateTime |
    | 170 | 8 | DateTime_UTC |

  - Frames start at offset 178 and are interleaved per pixel (`[R][G][B]` or `[B][G][R]`).
  - 1–8 bit data is MSB-aligned; 9–16 bit data is LSB-aligned.
  - The optional trailer holds FrameCount × i64 UTC timestamps: 100 ns ticks since 0001-01-01, of which only 62 bits are meaningful.
  - Siril notes that many writers invert the endian flag, so that 0 means little-endian (https://siril.readthedocs.io/en/latest/file-formats/SER.html, "Endianness"). See U-SER1.
- **TIFF 6.0** (Adobe 1992), the BigTIFF extension (https://www.awaresystems.be/imaging/tiff/bigtiff.html), **PNG** (ISO/IEC 15948, W3C PNG 3rd ed. `eXIf` chunk), **JPEG** (ITU-T T.81 and JFIF 1.02), **EXIF 2.32** (CIPA DC-008), and **XMP** (ISO 16684-1; embedding per Adobe XMP spec part 3: JPEG APP1 `http://ns.adobe.com/xap/1.0/\0`, TIFF tag 700, PNG iTXt `XML:com.adobe.xmp`).
- **Camera raws** (public format descriptions only; confidence per row in §4.6):
  - DNG 1.7.1 spec (Adobe, public)
  - Sony ARW2: RawDigger, https://www.rawdigger.com/howtouse/sony-craw-arw2-posterization-detection
  - Fujifilm RAF container: libopenraw format notes, https://libopenraw.freedesktop.org/formats/raf/ (a documentation page, not code)
  - Nikon NEF: https://github.com/lclevy/nikon_nef, plus Bill Claff's curve pages and ExifTool's Nikon tag tables. Read the README/markdown only; do not open any `.py`/`.c` derived from dcraw.
  - Canon CR3: https://github.com/lclevy/canon_cr3 (markdown only)
- **Parameters:** `research/oracle/process-parameters.md` has no file-format processes. The only relevant block is the input-hint strings already quoted above. No parameter table to copy.

### Unknowns (each answered by an oracle rung in §5 or a user decision in §10)
- **U-RICE:** the exact RICE_1 bitstream: first-value width, FS-code width per BYTEPIX, the zero-block and raw-block escape codes, and the difference mapping. It is not in any document fetched. Hypothesis to confirm black-box (H-RICE, §4.3). Otherwise D3.
- **U-SER1:** which endian-flag sense real files use. Detect it from data (§4.2).
- **U-SER2:** the CYYM/YCMY/… Bayer IDs. Out of scope: load as mono with a warning.
- **U-XISF1:** which codec PixInsight 1.9.6 writes by default when compression is on, and whether it writes uncompressed subblocks or checksums by default (oracle X1–X3).
- **U-TIF1:** how PixInsight scales 8/16-bit integer TIFF/PNG on read (0..1 by full range, assumed) and whether 32-bit float TIFF keeps values outside [0,1] (oracle T2).
- **U-TIF2:** PixInsight's default JPEG quality and chroma subsampling. Only cosmetic; we choose our own defaults (§4.1).
- **U-RAW1:** for each raw format, whether PixInsight's `raw` hint crops to the same visible area as rawpy's `raw_image_visible`. The P00 lesson: CR2 crop came from a per-body table, so check it per format.
- **U-NEF1:** whether the NEF lossless Huffman trees have a public, non-source description (the lclevy README or Claff). If not, NEF lossless compressed is blocked (§3).
- **U-DNG1:** DNG with `Compression = 52546` (JPEG XL, DNG 1.7) or lossy (34892) is out of scope. Confirm that rejection is clean.

## 3. Scope
**In**
1. **P05a.** Write TIFF in 8/16-bit integer and 32-bit float, mono or RGB, with no compression, LZW, or Deflate (plus the horizontal predictor for integers). Write BigTIFF on request, or automatically above 4 GiB − 64 KiB.
2. **P05a.** Write PNG in 8/16-bit, mono or RGB, plus the `sRGB` chunk, `eXIf`, and XMP in `iTXt`.
3. **P05a.** Write JPEG in 8-bit, mono or RGB, with quality 1–100 (default 90). Embed EXIF (APP1 `Exif\0\0`) and XMP (APP1 Adobe namespace).
4. **P05a.** Read TIFF (8/16/32-bit integer, 32/64-bit float, strips or tiles, none/LZW/Deflate/PackBits/JPEG compression, BigTIFF), PNG (1–16-bit, palette expanded, alpha dropped) and JPEG (baseline and progressive, 8-bit).
5. **P05a.** Write FITS: BITPIX −32 (default), 16 (with BZERO 32768) or 8. NAXIS 2 or 3. Carried keywords and the CFA keywords BAYERPAT/XBAYROFF/YBAYROFF/ROWORDER. Data written bottom-up so that reading it back is the identity.
6. **P05a.** An export pipeline that optionally bakes in the display auto-stretch, clamps, converts to the target depth and attaches metadata.
7. **P05b.** Read SER v3: header and timestamps, frame *i* as an `Image`, mono/Bayer/RGB/BGR at 8 or 16-bit, and endian auto-detection. `io::load("x.ser")` = frame 0. The planetary "extract frames" utility writes N XISF files.
8. **P05b.** Read tile-compressed FITS images in any HDU: RICE_1 (blocks of 16/32; BYTEPIX 1/2/4), GZIP_1, GZIP_2, NOCOMPRESS. NO_DITHER, SUBTRACTIVE_DITHER_1/2 and ZBLANK.
9. **P05b.** Read compressed XISF: zlib, zlib+sh, lz4, lz4+sh, lz4hc, lz4hc+sh (LZ4 block decoder, ~60 lines from the public LZ4 block format spec, https://github.com/lz4/lz4/blob/dev/doc/lz4_Block_format.md). Subblocks, including Rev 2 uncompressed subblocks and the "try to decompress when ci = ui" fallback.
10. **P05b.** zstd/zstd+sh **only if D2 approves `ruzstd`**. Otherwise the block is reported as "unavailable: zstd codec not supported", as Rev 1 prescribes.
11. **P05c.** Raw readers that return the same contract as `cr2::read_cr2`: a 1-channel CFA `Image` of the visible area, value = ADU/65535, no black level, WB, clip or demosaic. Keywords EXPTIME, ISOSPEED, DATE-OBS, INSTRUME, plus BLACKLVL/WHITELVL as information only. Formats:
    - DNG: uncompressed and lossless JPEG; strips and tiles; LinearizationTable applied; CFAPattern/CFARepeatPatternDim; ActiveArea; DefaultCrop.
    - ARW: uncompressed 14/12-bit, and ARW2 compressed (11+7 blocks + tone curve).
    - RAF: uncompressed only; the X-Trans 6×6 CFA goes into `Cfa`.
    - NEF: uncompressed. Lossless compressed only if U-NEF1 resolves.

**Out / deferred (with reason)**
- **WebP:** out. `image-webp` is not in the lockfile, and the `image` crate's WebP encoder is lossless-only, which makes it no smaller than PNG for sharing. Users share JPEG. Revisit if a user asks.
- **JPEG XL:** out. There is no mature pure-Rust encoder (`jxl-oxide` decodes only and is large), and nobody in the sources shares JXL.
- **CR3:** deferred to its own package, P05d (L). It needs an ISO-BMFF walker plus the CRX codec (Golomb-Rice + Le Gall 5/3 wavelet, lclevy/canon_cr3). The user's data is CR2.
- **Compressed RAF (lossless/lossy):** deferred. The only description found is an unverified third-party implementer's note, not a format document.
- **Lossy DNG and JPEG-XL DNG:** out.
- **Writing compressed XISF:** out. The current writer is uncompressed, and PixInsight reads that.
- **Writing tiled FITS:** out. PixInsight itself is read-only here.
- **XISF checksum verification:** off by default unless D2 approves `sha1`/`sha2`. A present `checksum` attribute is logged as "not verified".
- **Planetary lucky-imaging stacking:** not in the ROADMAP. SER only feeds extract-to-XISF and the normal tools.
- **ICC profiles:** P20 fills `ExportOptions.icc` (from `Image.icc`); P05a only embeds it.
- **HCOMPRESS_1 and PLIO_1:** out. They are rare, and PixInsight's release note says only "tile-compressed FITS".

## 4. Design

### 4.0 Dependencies (the D1 decision; recommendation: accept)
**Rationale.** A hand-written JPEG encoder and decoder, a Deflate implementation and a TIFF LZW/tile reader would be ≥ 3k lines of risky code. The crates below are **already compiled into the DarkField binary today** through `eframe → image → {png, tiff → zune-jpeg}` and `arboard`.

| Crate (as direct dependency) | Version in Cargo.lock | Licence | Pure Rust | New crates in Cargo.lock | Notes |
|---|---|---|---|---|---|
| `image` (`default-features = false, features = ["png","jpeg","tiff"]`) | 0.25.10 | MIT OR Apache-2.0 | yes | **none** | JPEG encoder with `new_with_quality`, and `set_exif_metadata` on JPEG/PNG. Decoders via zune-jpeg/png/tiff. |
| `tiff` | 0.11.3 | MIT | yes | none | Needed directly: `image` cannot encode **mono float** or BigTIFF, and gives no predictor/compression choice. Has `TiffEncoder::new_big`, `Gray32Float`, `RGB32Float`, `Gray16`, LZW/Deflate. |
| `png` | 0.18.1 | MIT OR Apache-2.0 | yes | none | For 16-bit, `sRGB`, `iTXt` (XMP), `eXIf`. |
| `flate2` | 1.1.11 (rust_backend, miniz_oxide) | MIT OR Apache-2.0 | yes | none | XISF zlib, FITS GZIP_1/2. |

- **Transitive dependencies**, all already locked: zune-jpeg 0.5.15 and zune-core (MIT/Apache/Zlib), fax 0.2.7 (MIT), weezl (MIT/Apache), half (MIT/Apache), quick-error (MIT/Apache), fdeflate, miniz_oxide (MIT/Zlib/Apache).
- **Verified this session:** adding the four lines to a copy of `Cargo.toml` left `Cargo.lock`'s package list unchanged ("NO NEW CRATES"). Only the dependency edges changed.
- **Size:** about 0 extra on macOS, where the code is already linked through `arboard`.
  - **Windows:** `cargo tree --target x86_64-pc-windows-msvc` shows `image` but **not** `tiff`/`zune-jpeg` today. Those (~1 MB of source) become newly compiled there.
  - The implementer reports the release-binary size delta on both targets, and `cargo check --target x86_64-pc-windows-msvc` must stay warning-free.
- **Requires a user decision (D2):** `ruzstd` (MIT, pure Rust) for XISF zstd, and `sha1` + `sha2` (MIT/Apache, RustCrypto) for checksum verification. **Neither is in Cargo.lock.** Recommendation:
  - accept `ruzstd`, because zstd is the codec Rev 1 recommends and PixInsight 1.9.6 probably writes it (U-XISF1)
  - defer `sha*` until a signed or checksummed file shows up in practice
- **Not accepted:** `rawloader`/`rawler`. They are LGPL-derived or carry unclear provenance, and RULES requires clean room. `rawpy`/LibRaw is used **only** as a test oracle in a scratch venv, never as a dependency.

### 4.1 P05a — `src/raster.rs` (new) and `src/fits_write.rs` (new)
```rust
//! TIFF / PNG / JPEG read+write and the export pipeline. See SPEC.md "Raster formats".
pub enum Depth { U8, U16, F32 }
pub enum TiffCompression { None, Lzw, Deflate }
pub struct Metadata {                  // all optional; written as EXIF and XMP
    pub software: String,              // "DarkField <version>"
    pub description: Option<String>,   // OBJECT + filter summary by default
    pub artist: Option<String>, pub copyright: Option<String>,
    pub date_time: Option<String>,     // "YYYY:MM:DD HH:MM:SS" (EXIF format)
    pub keywords: Vec<(String, String)>, // FITS keywords → XMP darkfield:FITS bag (design choice)
}
pub struct ExportOptions {
    pub depth: Depth, pub jpeg_quality: u8 /*1..=100, default 90*/, pub tiff_compression: TiffCompression /*default Lzw*/,
    pub big_tiff: bool /*default false; auto above 4 GiB − 64 KiB*/, pub stretch: Option<Vec<crate::process::Stretch>> /*bake display stretch*/,
    pub metadata: Option<Metadata>,
    pub icc: Option<std::sync::Arc<Vec<u8>>>, // default None; writers embed it: PNG iCCP, JPEG APP2 via `image` set_icc_profile, TIFF tag 34675 (RECONCILE row 29)
}
pub fn read_tiff(b: &[u8]) -> Result<crate::Image, String>;
pub fn read_png(b: &[u8]) -> Result<crate::Image, String>;
pub fn read_jpeg(b: &[u8]) -> Result<crate::Image, String>;
pub fn write_tiff(img: &crate::Image, path: &std::path::Path, o: &ExportOptions) -> Result<(), String>;
pub fn write_png(img: &crate::Image, path: &std::path::Path, o: &ExportOptions) -> Result<(), String>;  // Depth::F32 → Err
pub fn write_jpeg(img: &crate::Image, path: &std::path::Path, o: &ExportOptions) -> Result<(), String>; // only U8
pub fn export(img: &crate::Image, path: &std::path::Path, o: &ExportOptions) -> Result<(), String>;    // by extension
pub fn exif_block(m: &Metadata) -> Vec<u8>;   // little-endian TIFF-structured EXIF (IFD0 + Exif IFD), no "Exif\0\0" prefix
pub fn xmp_packet(m: &Metadata) -> String;    // <x:xmpmeta> with dc:, xmp:, tiff: and darkfield: namespaces
```
```rust
//! src/fits_write.rs
pub enum FitsBitpix { F32, I16, U8 }
pub fn write_fits(img: &crate::Image, path: &std::path::Path, bitpix: FitsBitpix) -> Result<(), String>;
pub fn fits_bytes(img: &crate::Image, bitpix: FitsBitpix) -> Vec<u8>;
```
**Algorithm and rules** (all design choices unless marked otherwise):
- **Read scaling:**
  - Integer samples are divided by the full type range: 255, 65535 or 2³²−1. This is the same as `io::read_fits` (SPEC "FITS"). [oracle T2 checks PixInsight]
  - Float TIFF is kept as-is if max ≤ 2, else divided by 65535, the same rule as FITS floats (SPEC).
  - Palette images are expanded. Alpha is dropped and logged. CMYK is rejected with an error.
- **Orientation:**
  - EXIF/TIFF Orientation tag 1–8: decoders return pixels as stored and do **not** rotate automatically (not verified in `image` 0.25.10; assume not). **Design choice:** `raster` reads the tag itself (from `ImageDecoder::orientation()`, or by parsing the EXIF) and applies the flip/rotate, so phone JPEGs come out upright. The test `orientation_6_rotates` is the guard.
  - Rows are stored top-down, as in DarkField.
- **Write conversion:**
  1. Optional stretch: `apply` each channel `Stretch`.
  2. NaN → 0.
  3. Clamp to [0,1].
  4. Integers: `round(v·(2ⁿ−1))`. No dither (`ponytail:` 8-bit banding on smooth gradients; add triangular dither if users report banding).
  - F32 TIFF keeps raw values, including out-of-range ones, with no clamp (design choice: a lossless working file).
- **JPEG:**
  - `image::codecs::jpeg::JpegEncoder::new_with_quality(w, q)`, with chroma subsampling as the crate does it (record what it is in research notes; U-TIF2).
  - Mono is written as L8.
  - EXIF goes through `set_exif_metadata` (APP1).
  - XMP: splice an APP1 segment `FF E1 len "http://ns.adobe.com/xap/1.0/\0" packet` right after the SOI/APP0. A segment is limited to 65 533 bytes, so above that, drop the `darkfield:FITS` bag and log it.
- **PNG:** the `png` crate directly. 16-bit is big-endian per the PNG spec. Add an `sRGB` chunk (intent perceptual), `eXIf` from `exif_block` and `iTXt` `XML:com.adobe.xmp`.
- **TIFF:**
  - The `tiff` crate directly. `Gray8/16/32Float` and `RGB8/16/32Float`; `new_big` when `big_tiff` is set or the estimate exceeds 4 GiB − 64 KiB.
  - Tags: Software (305), ImageDescription (270), DateTime (306), Artist (315), Copyright (33432), XMP (700, BYTE).
  - EXIF IFD: ExposureTime/ISO only when known from keywords (EXPTIME, ISOSPEED).
  - SampleFormat 3 for float.
- **EXIF content:** IFD0 holds Software, ImageDescription, Artist, Copyright and DateTime. The Exif sub-IFD holds ExposureTime as a RATIONAL from EXPTIME, PhotographicSensitivity (ISO) from ISOSPEED, and DateTimeOriginal from DATE-OBS. GPS is never written (privacy; design choice).
- **XMP content:**
  - `dc:title` = OBJECT
  - `dc:description`, `dc:creator`, `dc:rights`
  - `xmp:CreatorTool` = DarkField
  - `darkfield:FITS` = rdf:Bag of `KEY=value` strings, XML-escaped, with `xml_escape` reused from `io.rs` once it is made `pub(crate)` (W-pre in §7)
- **FITS write:**
  - Primary HDU. `SIMPLE = T`, BITPIX, NAXIS 2 or 3 (channels > 1), NAXISn, `EXTEND = T`.
  - `BZERO = 32768`/`BSCALE = 1` for I16 (unsigned 16-bit convention, FITS 4.0 §5.3).
  - F32 keeps raw values, NaN included (IEEE NaN is valid FITS, 4.0 §5.3); integer types map NaN to 0.
  - CFA: `BAYERPAT` = the `Cfa` pattern re-anchored for the **bottom-up** storage (the inverse of `io::fits_cfa`), and `ROWORDER = 'BOTTOM-UP'`.
  - `PEDESTAL` = round(pedestal·65535) when the pedestal is > 0. This mirrors `xisf_bytes` and keeps the round-trip exact.
  - **Round-trip limit:** F32 data with max > 2 does **not** read back unchanged, because `read_fits` divides floats > 2 by 65535 (SPEC rule). The identity invariant therefore holds only for data with max ≤ 2. Above that, `write_fits` logs a warning and still writes raw values (design).
  - Carried keywords: strings quoted with `''`, numbers bare, `T`/`F` bare. Then `END`, space padding to 2880, rows written bottom-up and big-endian, data zero-padded to 2880.
  - **Invariant:** `read_fits(fits_bytes(img)) == img` for F32, including CFA and keywords.
- **Linear state (feeds Part B):**
  - `read_png`/`read_jpeg`, and **8-bit** TIFF, push the keyword `ASDISPLY = 'T'` (design choice: "display-referred").
  - 16-bit TIFF/PNG are **ambiguous**: other stackers write linear 16-bit TIFFs. They get `ASDISPLY = '?'`, and Part B asks once: "Is this image already stretched?" (Yes/No).
  - Float TIFF is treated as linear (no marker).

### 4.2 P05b — `src/ser.rs` (new)
```rust
pub enum SerColor { Mono, Bayer(crate::Cfa), Rgb, Bgr }
pub struct SerHeader { pub width: usize, pub height: usize, pub frames: usize, pub depth_bits: u32, pub color: SerColor,
    pub little_endian: bool /* resolved, after U-SER1 detection */, pub observer: String, pub instrument: String, pub telescope: String,
    pub start_utc_ticks: i64, pub timestamps: Option<Vec<i64>> }
pub fn read_header(path: &std::path::Path) -> Result<SerHeader, String>;   // reads 178 B + trailer only
pub fn read_frame(path: &std::path::Path, h: &SerHeader, i: usize) -> Result<crate::Image, String>; // seek, one frame
pub fn extract_frames(path: &std::path::Path, out_dir: &std::path::Path, range: std::ops::Range<usize>, progress: &crate::progress::Progress) -> Result<Vec<std::path::PathBuf>, String>;
pub fn ticks_to_iso(t: i64) -> String;   // 100 ns since 0001-01-01 → "YYYY-MM-DDTHH:MM:SS.sss" (proleptic Gregorian)
```
- **Validation:**
  - FileID must be `LUCAM-RECORDER`; mismatch is a warning, not an error, since some writers vary.
  - File size ≥ 178 + frames·w·h·bpp, else `Err("SER truncated: …")`.
  - The trailer counts only if the size equals 178 + frame data + 8·frames **and** DateTime > 0 (spec: "If 12_DateTime <= 0 … does not contain a Time stamp trailer").
- **Endianness (U-SER1):** applies only when depth > 8.
  - Decode frame 0 both ways and keep the one with the smaller mean |Δ| between horizontally adjacent same-colour samples. The wrong byte order looks like noise. Design choice.
  - Log `SER: byte order little (flag=0, detected)`. A `SER_ENDIAN` override goes in a later card's Advanced if needed (ponytail).
- **Values:** v / (2^depth − 1) for 9–16 bit (LSB-aligned); v / 255 for 8-bit (MSB-aligned, so the full range is already correct).
- **CFA:** ColorID 8–11 map to `Cfa::bayer("RGGB"|"GRBG"|"GBRG"|"BGGR")`, top-left as stored ("Start pixel is the upper left pixel"). 16–19 load as mono with the warning "CMY Bayer SER not supported; loaded as mono".
- **Keywords:** EXPTIME is unknown and omitted. INSTRUME, TELESCOP, OBSERVER, DATE-OBS (from the frame timestamp, else the header UTC), `SERFRAME = i`, `SERFRAMES = N`.
- **Wiring:** `io::load` on `.ser` = `read_frame(…, 0)`; `io::load_header` uses `read_header`. SER is **not** added to `batch.rs`, because a batch `Frame` is one image per path. Users run "Extract frames" first.

### 4.3 P05b — `src/fitstile.rs` (new)
```rust
pub fn is_tile_compressed(cards: &[(String, String)]) -> bool;           // XTENSION='BINTABLE' && ZIMAGE=T
pub fn read_tiled(b: &[u8]) -> Result<crate::Image, String>;            // walks HDUs, first ZIMAGE HDU
pub fn dither_table() -> &'static [f32; 10000];                         // OnceLock; Park–Miller per convention App. A
pub fn rice_decode(src: &[u8], out: &mut [i64], blocksize: usize, bytepix: usize) -> Result<(), String>;
```
**Algorithm:**
1. **Walk HDUs.** Each HDU = header (2880-byte blocks) + data of `|BITPIX|/8 · GCOUNT · (PCOUNT + Π NAXISn)` bytes, rounded up to 2880 (FITS 4.0 §7.3).
   - This needs `io::fits_cards` to become `pub(crate)`: W-pre, §7.
   - Find a BINTABLE with `ZIMAGE = T`. Parse TFORMn/TTYPEn for COMPRESSED_DATA (`1PB` or `1QB` descriptors), GZIP_COMPRESSED_DATA, UNCOMPRESSED_DATA, ZSCALE, ZZERO and ZBLANK.
   - The heap starts at `THEAP` (default NAXIS1·NAXIS2).
2. **Tiles.** ZTILEn defaults to (ZNAXIS1, 1, 1). Tiles are row-major in pixel order (convention §2), with partial tiles at the edges.
3. **Codecs:**
   - `RICE_1`/`RICE_ONE`: `rice_decode`, with BLOCKSIZE default 32 and BYTEPIX default 4. The output is integers.
   - `GZIP_1`: inflate, then big-endian ints (or floats if ZBITPIX < 0 and not quantised).
   - `GZIP_2`: inflate, then un-shuffle bytes (convention §6.2: bytes "shuffled into decreasing order of significance").
   - `NOCOMPRESS`: the raw data.
   - A tile with an empty COMPRESSED_DATA uses GZIP_COMPRESSED_DATA, else UNCOMPRESSED_DATA (convention §3).
4. **Dequantisation:**
   - `NO_DITHER`: F = I·ZSCALE + ZZERO.
   - `SUBTRACTIVE_DITHER_1`/`2`: F = (I − RN(I1) + 0.5)·ZSCALE + ZZERO, with the I0/I1 schedule of §2.
   - ZBLANK ↦ NaN.
   - DITHER_2: −2147483647 ↦ 0.0.
5. **Into the normal FITS path.** The result has the ZBITPIX type. Apply BZERO/BSCALE from the Z-header and the same normalisation rules as `read_fits` (integer full range; float ≤ 2 kept), then flip bottom-up. Carry keywords from the image HDU, excluding `Z*`, `TTYPE*` and friends.
6. **Self-check:** `dither_table` asserts the 10000th seed = 1043618065 (convention App. A) in a unit test.

**H-RICE (hypothesis, to be confirmed by black-box probing; never by reading CFITSIO or any implementation):**
- *Provenance:* this is **not** from a fetched document. It is the generic Rice/Golomb adaptive coder as published in Rice, Yeh & Miller 1993 and standardised for space data as **CCSDS 121.0-B** "Lossless Data Compression" (public Blue Book, https://public.ccsds.org/Pubs/121x0b3.pdf). FITS RICE_1 is described as "similar" to it, not identical.
- The implementer first fetches CCSDS 121.0-B and records its block and option-ID structure. Then the probes F1–F2 decide which of its details FITS RICE_1 keeps. The list below is only the starting guess:
- The tile starts with the first pixel value raw, big-endian, at BYTEPIX·8 bits.
- Then the coded differences d_i = x_i − x_{i−1} are mapped to non-negative values (2d if d ≥ 0, else −2d − 1).
- Each block of BLOCKSIZE values starts with an FS code. Its width is 3/4/5 bits for BYTEPIX 1/2/4, and it is stored as fs+1.
- FS code 0 means a block of all zero differences.
- The maximum FS code means "raw block": each value is stored with the full bit width.
- Otherwise each value is a unary run of ⌊v/2^fs⌋ zeros terminated by a 1, followed by the low fs bits.

Every element of this hypothesis is tested by the rungs F1–F5 (§5). If it fails after 2–3 probe rounds, stop and ask for D3.

### 4.4 P05b — XISF compression: `src/xisfcodec.rs` (new) plus a one-call change in `io::read_xisf`
```rust
pub struct Compression { pub codec: Codec, pub shuffle: bool, pub item_size: usize, pub uncompressed_size: usize, pub subblocks: Vec<(usize, usize)> }
pub enum Codec { Zlib, Lz4, Lz4Hc, Zstd }
pub fn parse_compression(attr: &str, subblocks: Option<&str>) -> Result<Compression, String>; // "zlib+sh:SIZE:ITEMSIZE", "c1,u1:c2,u2:…"
pub fn decompress(c: &Compression, block: &[u8]) -> Result<Vec<u8>, String>;
fn lz4_block(src: &[u8], out_len: usize) -> Result<Vec<u8>, String>;   // public LZ4 block format; lz4hc uses the same format
fn unshuffle(b: &[u8], item: usize) -> Vec<u8>;                        // whole block; trailing partial item untouched (spec Rev 1)
```
- **Subblock rule (spec §10.6, Rev 2):**
  - ci < ui: decompress, and require exactly ui bytes, else `Err("XISF subblock k decompressed to x of y bytes")`.
  - ci == ui: first try to decompress, and keep the result only if it gives exactly ui bytes. Otherwise copy the bytes verbatim.
  - Then concatenate, then unshuffle.
- **Missing codec:** `Codec::Zstd` without D2 gives `Err("XISF data block uses zstd, which this build does not support")`. Only the image is unavailable; nothing panics.
- **Checksums:** `checksum="sha-256:…"` without D2 logs "XISF checksum present, not verified".
- **The `io.rs` change** is one hunk in `read_xisf`: replace the `if a("compression").is_some() { return Err(...) }` rejection with decompressing `blk` when the attribute is present (per-slice wiring, §7).
- **Rev 1 text forms** (`true/false/1/0`, `nan/inf`): make `xisf_meta`'s property parsing tolerant. It currently reads only `FITSKeyword` and CFA, so this is a no-op unless P22 starts reading properties; noted for P22.

### 4.5 P05c — raw readers: `src/rawfmt/{mod,dng,arw,raf,nef}.rs` (new)
```rust
// src/rawfmt/mod.rs — common contract, identical to cr2::read_cr2 / cr2::header
pub fn read(b: &[u8], ext: &str) -> Result<crate::Image, String>;      // dispatch by ext + magic
pub fn header(b: &[u8], ext: &str) -> Result<crate::io::Header, String>;
pub fn decode_raw(b: &[u8], ext: &str) -> Result<(usize, usize, Vec<u16>), String>; // full sensor, for oracle diffs
```
- **Reuse, don't duplicate.**
  - The TIFF IFD walker and lossless-JPEG decoder exist in `src/cr2.rs` (`ifd`, `tag`, `need`, `ptr`, `num`, `shorts`, `ascii`, `huff_lut`, `ljpeg`; all private).
  - W-pre: make them `pub(crate)` after P00 merges. This changes no behaviour, and P00's tests must stay green.
  - Big-endian TIFF (some NEF/DNG/RAF-embedded) needs an endian flag on `ifd`/`tag`. **Design choice:** add `rawfmt::tiff::Ifd` as a thin generic wrapper in slice C, without editing `cr2.rs` beyond the visibility change, rather than rewriting P00's code.
- **Visible area:**
  - DNG: `ActiveArea` + `DefaultCropOrigin/Size` (spec).
  - Others: the area declared by the file's own size tags, then checked against rawpy's `raw_image_visible` (U-RAW1). Differences are recorded per body in `research/oracle/rawformats.md`, as P00 did with its CR2 per-body table.
- **Sony ARW2 decode (RawDigger write-up, medium confidence):**
  - 16-byte blocks hold 16 same-colour pixels: max (11 bits), min (11 bits), max index (4 bits), min index (4 bits), then 14 × 7-bit deltas.
  - step = smallest power of 2 with step·128 > max − min, and pixel = min + delta·step.
  - Then the 11-bit → 14-bit tone curve from the Sony curve tag (the tag number comes from ExifTool's public Sony tag table).
  - Bit order within the block is **[oracle rawpy]**, settled by black-box diff against rawpy on a CC0 sample.
- **RAF (libopenraw notes):** the big-endian container with magic `FUJIFILMCCD-RAW`, a directory of offsets to JPEG/meta/CFA, uncompressed raw. X-Trans pattern 6×6 → `Cfa::parse(p, 6, 6)` (already supported by `Cfa`). Compressed RAF gives `Err("compressed RAF not supported yet")`.
- **NEF:** uncompressed (Compression = 1) only, unless U-NEF1 resolves. Lossless compressed (Compression 34713) gives `Err("Nikon lossless-compressed NEF not supported yet")`.
- **No black level subtraction anywhere** (raw hint). BLACKLVL and WHITELVL are stored as keywords for information only.

### 4.6 Per-format effort and evidence table
| Format | Public documentation | Confidence | Effort | Oracle | In this package |
|---|---|---|---|---|---|
| TIFF/BigTIFF r/w | TIFF 6.0, BigTIFF spec; crate does it | high | S | round-trip + PixInsight black box (T1–T3) | P05a |
| PNG r/w | ISO 15948 | high | S | round-trip + PixInsight | P05a |
| JPEG r/w (+EXIF/XMP) | T.81, JFIF, EXIF 2.32, XMP part 3 | high | S | round-trip PSNR + exiftool/`mdls` read-back | P05a |
| FITS write | FITS 4.0 | high | S | `read_fits` round-trip + PixInsight open (W1) + astropy | P05a |
| SER read | SER v3 doc (text above) | high (except endian flag) | S | synthetic writer in test + PixInsight SER read [ROADMAP: "SER video (confirmed, PJSR)"] | P05b |
| Tiled FITS Rice/GZIP | FITS 4.0 §10, convention v2.3; Rice bitstream **undocumented** | medium (Rice) / high (GZIP, dither) | M | astropy (BSD) `CompImageHDU` writes probes; astropy and PixInsight read back | P05b |
| XISF compressed | XISF spec Rev 2 (local) | high | S–M | PixInsight writes each codec (X1–X3) | P05b |
| DNG (uncompressed/LJPEG) | Adobe DNG 1.7.1 | high | M (reuses `ljpeg`) | rawpy bit-exact on CC0 DNGs | P05c |
| Sony ARW uncompressed / ARW2 | RawDigger article; ExifTool tag table | medium | S–M | rawpy bit-exact | P05c |
| Fujifilm RAF uncompressed + X-Trans CFA | libopenraw format page | medium | S–M | rawpy bit-exact + `raw_pattern` | P05c |
| Nikon NEF uncompressed | TIFF/EP + ExifTool tags | medium | S | rawpy bit-exact | P05c |
| Nikon NEF lossless compressed | lclevy/nikon_nef README, Claff curves; Huffman trees possibly only in source code (U-NEF1) | **low** | M | rawpy | P05c **only if U-NEF1 resolves** |
| Fujifilm compressed RAF | no format document (only a third-party implementer's notes) | low | L | rawpy | deferred |
| Canon CR3 (CRX) | lclevy/canon_cr3 | medium | L | rawpy | deferred → P05d |
| WebP | RFC 9649 | — | S (lossless only) | — | out (§3) |
| JPEG XL | ISO 18181 | — | L | — | out (§3) |

### 4.7 Test data for raws (licences)
- **No user data** exists for non-Canon bodies.
- `research/oracle/tools/fetch_raws.py` downloads **only CC0-tagged** files from https://raw.pixls.us. The licence is checked per file on its page; the archive mixes CC0 and CC BY-NC-SA.
  - At least: 1 DNG (camera-native, e.g. Pentax/Leica/phone), 1 Adobe-converted DNG with lossless JPEG tiles, 1 ARW uncompressed, 1 ARW compressed, 1 RAF X-Trans uncompressed and 1 NEF uncompressed.
  - The script records URL, SHA-256, body and licence in `research/oracle/rawformats.md`.
  - It caches to `$DARKFIELD_RAW_CACHE`, default `std::env::temp_dir()/darkfield-raws`. **Never** the user's data folders, and never the repository (the files are 10–60 MB each).
- `research/oracle/tools/rawdump.py` runs in a scratch venv (`python3 -m venv $TMP/rawpy-venv && pip install rawpy numpy`). It writes `<file>.u16` (`raw_image`, LE), `<file>.json` (`raw_pattern`, `color_desc`, `sizes`, `black_level_per_channel`, `white_level`) and `<file>.visible.u16`. rawpy is LGPL: a test oracle only, and never linked or vendored.
- The tests read the dumps from `$DARKFIELD_RAW_REF`, regenerable by the script. `realdata_cr2.rs` hardcodes a session <scratch> path, a pattern **not** to copy.

### 4.8 Performance budget (16 MP RGB = 4627×3479×3, release, M5 Pro)
| Operation | Budget |
|---|---|
| JPEG q90 write | ≤ 0.8 s |
| PNG 16-bit write | ≤ 2.0 s (deflate fast level) |
| TIFF 16 LZW write | ≤ 1.0 s |
| TIFF F32 none write | ≤ 0.4 s |
| FITS F32 write | ≤ 0.4 s |
| Raster reads | ≤ 1.0 s each |
| Tiled FITS Rice read | ≤ 1.0 s (tiles in parallel with rayon) |
| XISF zlib read | ≤ 1.0 s; lz4 ≤ 0.4 s |
| SER header | ≤ 5 ms |
| SER frame read (640×480×16-bit) | ≤ 5 ms |
| SER extract 1000 frames | ≤ 10 s |
| DNG/ARW/RAF/NEF decode (24 MP) | ≤ 1.5 s |

## 5. Oracle plan
These use the PixInsight black box (headless, `research/oracle/README.md`) plus scratch-venv tools: astropy (BSD) and rawpy (LGPL, oracle only). Use a fresh output directory per experiment.

| Rung | Input | Isolates | Tolerance |
|---|---|---|---|
| T1 | Our TIFF 8/16/F32, PNG 8/16, JPEG q100 of a synthetic ramp + RGB checker | PixInsight opens them (`ImageWindow.open`), saves XISF; values compared | int: exact `v/(2ⁿ−1)`; F32 exact; JPEG PSNR ≥ 45 dB |
| T2 | PixInsight writes TIFF 8/16/32f and PNG 8/16 from a known XISF (`saveAs` with format hints) | our readers' scaling; out-of-range float behaviour (U-TIF1) | exact |
| T3 | PixInsight writes a JPEG at its default quality | our decoder; record its quality/subsampling (U-TIF2, from DQT/SOF bytes) | PSNR vs source reported only |
| T4 | Our JPEG/PNG/TIFF with Metadata | EXIF/XMP readable by macOS `mdls` and by PixInsight (FITS keywords panel or XISF properties after opening) | fields equal |
| W1 | Our FITS F32/I16/U8 (mono, RGB, CFA with BAYERPAT) | PixInsight opens, orientation and Bayer phase (Debayer with Auto pattern gives correct colours on a synthetic RGB mosaic) | exact values; correct channel order |
| W2 | Same files in astropy | standard conformance (`fits.open(..., output_verify='exception')`) | no warnings |
| S1 | Synthetic SER written by the test (mono8, mono16 both flag senses, RGGB16, RGB8, BGR16, with and without trailer) | header/frames/endian detection/trailer | exact |
| S2 | Same SER opened in PixInsight (black box; it reads SER per ROADMAP #18) | orientation, Bayer phase, scaling vs ours | exact or documented diff |
| F1 | astropy `CompImageHDU(compression_type='RICE_1')` on int16 tiles: constant, 0..N ramp, ±1 alternation, large random, single outlier | H-RICE pieces: first value, zero block, FS selection, raw block | bit-exact integers |
| F2 | Same with BYTEPIX 1/4, BLOCKSIZE 16 | FS widths per BYTEPIX | exact |
| F3 | float32 image, `quantize_method=1` (SUBTRACTIVE_DITHER_1), seeds 1 and 9999, multiple tiles | dither schedule | ≤ 1e-6·ZSCALE vs astropy's own decode |
| F4 | DITHER_2 with exact zeros and NaNs; ZBLANK | null and zero handling | exact |
| F5 | GZIP_1, GZIP_2, NOCOMPRESS; non-default ZTILE; image in the 2nd extension | HDU walking, tiles | exact |
| F6 | The same `.fz` opened in PixInsight | PixInsight's normalisation of quantised floats vs ours | report |
| X1 | PixInsight saves XISF with each `compression-codec` output hint: zlib, zlib+sh, lz4, lz4+sh, lz4hc, zstd, zstd+sh (the hint names appear in Format Explorer, a GUI step; record them) | our decoder; default codec (U-XISF1) | exact |
| X2 | A 16 MP noise image (incompressible) with compression on | Rev 2 uncompressed subblocks present? | exact |
| X3 | Checksum hint on | attribute format `sha-256:…` | logged |
| R1 | Each CC0 raw from §4.7: our `decode_raw` vs rawpy `raw_image` | decoders | **bit-exact** (0 differing values) |
| R2 | Our visible crop vs rawpy `raw_image_visible` | U-RAW1 | exact, or per-body table recorded |
| R3 | Our `Cfa` vs rawpy `raw_pattern` + `color_desc` | CFA phase (incl. X-Trans 6×6) | exact |
| R4 | The same raws opened in PixInsight with `raw cfa` hints, saved as XISF | PixInsight's crop and scaling vs ours | report; differences in `rawformats.md` |

"No PixInsight oracle possible" applies to H-RICE bit layout (PixInsight only reads .fz). There the substitute is astropy-encoded probes plus the decoded values astropy itself returns.

## 6. Tests
**Unit tests** (in each new file's `mod tests`)
- `raster::tests`:
  - `tiff_roundtrip_u8_u16_f32_mono_rgb`: exact for ints at quantised values; F32 bit-exact including 1.43 and NaN
  - `tiff_lzw_deflate_predictor_roundtrip`
  - `bigtiff_flag_writes_magic_43`: bytes 2–3 = 43
  - `png_roundtrip_16bit_exact`
  - `png_has_srgb_exif_xmp_chunks`
  - `jpeg_q90_psnr_over_40db_on_smooth_image`
  - `jpeg_mono_is_single_component`
  - `jpeg_xmp_app1_present_and_parses_with_roxmltree`
  - `exif_block_parses_as_tiff_ifd`: parsed with our own IFD reader: tags 270, 305, 33432, and ExposureTime = EXPTIME
  - `export_bakes_stretch_and_clamps`
  - `export_nan_becomes_zero`
  - `read_sets_asdisply_for_integer_sources`
  - `read_rejects_cmyk`
  - `orientation_6_rotates`: a synthetic EXIF Orientation = 6 JPEG
- `fits_write::tests`:
  - `roundtrip_f32_rgb_cfa_keywords_identity`
  - `i16_uses_bzero_32768`
  - `header_is_2880_multiple_and_cards_80`
  - `bayerpat_reanchored_bottom_up`: write, then `io::read_fits`, gives the same `Cfa`, odd and even heights
  - `string_with_quote_escaped`
- `ser::tests`:
  - `header_offsets_match_spec`
  - `frame_i_seek`
  - `mono16_endian_detect_both_flags`
  - `bayer_ids_map_to_cfa`
  - `rgb_bgr_channel_order`
  - `trailer_absent_when_datetime_le_0`
  - `ticks_epoch_0001`: `ticks_to_iso(0)` = "0001-01-01T00:00:00.000"; one known date
  - `truncated_is_err`
  - `cmy_bayer_loads_mono_with_warning`
- `fitstile::tests`:
  - `dither_table_10000th_seed` (1043618065)
  - `dither_schedule_tile_wrap`: I1 = 10000 increments I0; I0 wraps
  - `rice_zero_block`, `rice_raw_block`, `rice_known_vectors` (vectors from F1 probes, checked in as hex)
  - `gzip2_unshuffle`
  - `zblank_to_nan`
  - `dither2_zero_exact`
  - `partial_edge_tiles`
- `xisfcodec::tests`:
  - `lz4_block_literals_and_matches` (hand-built vectors from the block-format doc)
  - `lz4_overlapping_match`
  - `zlib_sh_roundtrip`
  - `uncompressed_subblock_copied`
  - `ci_eq_ui_tries_decompress_first`
  - `wrong_length_is_err`
  - `zstd_without_codec_is_clean_err`
  - `unshuffle_partial_tail_untouched`
- `rawfmt::*::tests`:
  - `dng_tiles_ljpeg_synthetic` (built with our own LJPEG encoder test helper if P00 has one, else a tiny hand-encoded stream)
  - `dng_linearization_table`
  - `arw2_block_decode_vector`: one 16-byte block, hand-computed
  - `raf_magic_and_directory`
  - `xtrans_cfa_6x6_parsed`
  - `nef_uncompressed`
  - `unsupported_variants_are_clean_err`

**Oracle tests** (`#[ignore]`):
- `tests/oracle_formats.rs`: `oracle_formats_raster_t1_t2`, `oracle_formats_fits_write_w1`, `oracle_formats_ser_s2`, `oracle_formats_xisf_codecs_x1_x2`
- `tests/oracle_fitstile.rs`: `oracle_fitstile_rice_f1_f5`, which needs `$ASTROPY_VENV`
- `tests/oracle_rawformats.rs`: `oracle_rawformats_bit_exact_r1_r3`, which needs `$DARKFIELD_RAW_REF`

**Real-data tests** (`#[ignore]`, read-only; outputs under `std::env::temp_dir()`)
- `realdata_formats_rosette_post_jpeg`
  - Read `$DARKFIELD_DATA/RosetteNebula/RosetteNebulaPost.jpg`: RGB 8-bit, dims as reported by macOS `sips -g pixelWidth -g pixelHeight` (recorded in test), and `ASDISPLY = 'T'`.
  - Re-export as JPEG q95: PSNR ≥ 38 dB vs the decoded original.
- `realdata_formats_result_fit_exports`
  - Load `result.fit` (3908×2602×3) and auto-stretch it (`process::auto_stretch_linked`).
  - Export JPEG q90, PNG16 and TIFF16 LZW. Every file reopens with identical dims. TIFF16 and PNG16 are exact after quantisation; JPEG PSNR ≥ 40 dB.
  - Each write is within the §4.8 budget scaled by pixel count (10.2 MP vs 16 MP).
- `realdata_formats_result_fit_fits_roundtrip`: `write_fits` F32, then `read_fits`, is bit-identical including keywords.
- M101: `realdata_formats_m101_master_fits_roundtrip`, on one `Calibration_Masters_G90` float FITS. Same bit-identity, ROWORDER/orientation preserved (Δ = 0).

## 7. Part A: engine deliverables
- **New files:**
  - `src/raster.rs` and `src/fits_write.rs` (P05a)
  - `src/ser.rs`, `src/fitstile.rs` and `src/xisfcodec.rs` (P05b)
  - `src/rawfmt/{mod,tiff,dng,arw,raf,nef}.rs` (P05c)
  - tests as in §6
  - `research/oracle/tools/{fetch_raws.py, rawdump.py, fitstile_probe.py, formats.js}`
  - `research/oracle/formats.md` (rung table, U answers, H-RICE verdict)
  - `research/oracle/rawformats.md` (sample list with URL/SHA-256/licence, per-body crops)
- **`src/lib.rs`** (the controller merges these): `pub mod raster; pub mod fits_write; pub mod ser; pub mod fitstile; pub mod xisfcodec; pub mod rawfmt;`.
- **`Cargo.toml`** (the controller merges it; D1): the four dependency lines of §4.0. `ruzstd` only on D2.
- **Touches on existing files, in two kinds:**
  - **W-pre (visibility only):** the controller merges this once, before any P05 slice starts. It changes no behaviour, and the existing tests must stay green.
    - `src/io.rs`: `fits_cards`, `card`, `carried` and `xml_escape` become `pub(crate)`.
    - `src/cr2.rs`, after P00 is merged: `Ifd`, `ifd`, `tag`, `need`, `ptr`, `num`, `shorts`, `ascii`, `huff_lut` and `ljpeg` become `pub(crate)`.
  - **Per-slice wiring**, merged by the controller **serially**, each right after its slice's Part A passes review. The slices all edit the same `match`, so they never go in parallel.
    - **P05a:** `io::load` and `io::load_header` get the arms `tif|tiff`, `png`, `jpg|jpeg` (header = full decode, small files). They call `raster::read_*`.
    - **P05b:**
      - arms `ser` (into `ser::read_frame(…, 0)` / `read_header`) and `fz` (into `read_fits`)
      - in `read_fits`, when the primary HDU has NAXIS = 0 and a later HDU satisfies `fitstile::is_tile_compressed`, return `fitstile::read_tiled(b)`
      - in `read_xisf`, the compression-rejection `if` is replaced by a `xisfcodec::decompress` call
    - **P05c:** arms `dng|arw|raf|nef`, which call `rawfmt::read` / `rawfmt::header`.
    - Until its wiring lands, each slice's tests call the new module functions directly, so Part A never edits `io.rs`.
- Each slice runs `cargo test --release` and `cargo check --release --target x86_64-pc-windows-msvc` with no warnings.

## 8. Part B: GUI, SPEC, ROADMAP
- **Top bar** (`src/gui/mod.rs`): "Save XISF…" becomes **"Save as…"** (Cmd/Ctrl+S), with the filters XISF, FITS (32-bit float), TIFF (16-bit) and TIFF (32-bit float). `main.rs::save` dispatches by extension to `write_xisf`, `fits_write::write_fits(F32)` or `raster::write_tiff`.
  - **Open:** `FILTER_EXT` gains `tif tiff png jpg jpeg ser fz dng arw raf nef` (plus upper-case variants, as `CR2` has).
- **Finish step, new card** `t::card("Export for sharing", "File > Save As (JPEG/PNG/TIFF)", "Writes a copy for the web or print. Your working image is not changed.")`:
  - **Beginner control:** format combo **JPEG (web)** (default), PNG (lossless), TIFF 16-bit (print).
  - **Primary button:** "Export…", which opens a save dialog with the right extension.
  - **Advanced:**
    - JPEG quality slider (90), bit depth (PNG 8/16, TIFF 8/16/32f), TIFF compression (LZW default), BigTIFF
    - "Apply screen stretch" checkbox: default **on** when the image is linear and the display auto-stretch is on, otherwise off and disabled
    - metadata: embed (on), title (prefilled with OBJECT), artist, copyright
  - **Hint copy:** "Linear data exported as-is looks black. Leave 'Apply screen stretch' on, or stretch first (step 5)."
  - Linear/non-linear: available in both states. The stretch option only matters while linear.
- **Linear state on import:**
  - `ASDISPLY = '?'` (16-bit raster) shows a two-button prompt in the log/status area: "Already stretched" (treated as 'T') or "Linear data" (marker removed).
  - When the loaded image has `ASDISPLY = 'T'`, `load_image` sets `auto_stf = false` and pushes a history marker labelled `"import (display-referred)"`, added to `STRETCHING`, so `stretched()` is true. The chip says "Stretched", and linear-only tools explain why they are disabled.
  - The keyword is then removed from `img.keywords` so it isn't written back.
- **Prepare step, new card "Extract SER frames"** (pi_name "SER (FileFormat)"), shown only when the open file is `.ser`:
  - Range slider; "Extract to folder…" runs `ser::extract_frames` off the UI thread with progress and cancel.
  - Hint: "Planetary videos: extract frames, then stack them on step 1 like any lights."
- **SPEC.md:** under `## File I/O` add:
  - `### Raster formats (TIFF, PNG, JPEG)`
  - `### FITS (write)`, appended to `### FITS`
  - `### SER video`
  - `### Tile-compressed FITS`
  - `### XISF compression`, extending `### XISF` and correcting it: "Compressed blocks are rejected" becomes the codec list
  - `### Camera raw (DNG, ARW, RAF, NEF)`, next to P00's "Camera raw"
  
  Each rule is labelled doc/[oracle]/design choice.
- **ROADMAP:**
  - #18 progress line: "#18 export JPEG/PNG/TIFF (+EXIF/XMP, BigTIFF), FITS write, raster import, SER, tile-compressed FITS, compressed XISF, DNG/ARW/RAF/NEF (uncompressed); not done: CR3, compressed RAF, NEF lossless, WebP, JPEG XL."
  - Correct the Findings line: "XISF Rev 2 = uncompressed subblocks; the SHA-3 fix was Rev 1."
- Op variant `Op::<Tool>(…)` in `src/ops.rs` (5 arms + text form + round-trip test); GUI calls `apply_async` (RECONCILE row 33).

## 9. Acceptance
- [ ] D1 is recorded. `Cargo.lock` package **names** are unchanged (diff shows edges only), unless D2 added `ruzstd`. The release-binary size delta is reported for macOS and Windows.
- [ ] All §6 unit tests pass. The test count grows by ≥ 45. `cargo test --release` is green; the Windows `cargo check` is warning-free.
- [ ] T1/T2: integer formats exact both ways against PixInsight; JPEG PSNR ≥ 45 dB at q100.
- [ ] W1: a FITS F32 written by DarkField opens in PixInsight with Δ = 0 and the correct orientation. A CFA FITS debayers to correct colours with Auto. W2: astropy verify passes with 0 warnings.
- [ ] S1 is exact. S2 matches PixInsight, or the difference is documented.
- [ ] F1–F5: decoded integers are bit-exact vs astropy on every probe. F3 floats are within 1e-6·ZSCALE. The H-RICE verdict is written in `formats.md`.
- [ ] X1: every codec PixInsight writes (except zstd without D2) decodes exactly. zstd without D2 gives the clean error, with no panic.
- [ ] R1: **0** differing raw values for every CC0 sample of every format claimed in §3. R3: CFA equals rawpy's `raw_pattern` (X-Trans 6×6 included).
- [ ] The realdata tests in §6 pass with the stated PSNR/exactness, and every write is within budget.
- [ ] No sample raw files are in the repo. `rawformats.md` lists CC0 licence and SHA-256 per file.
- [ ] Part B: Export card clicked on Rosette `result.fit` (stretched and linear+STF); JPEG opened in Preview looks like the screen. `RosetteNebulaPost.jpg` opens with the "Stretched" chip. Save-as FITS reopens. Report exactly what was clicked.

## 10. Risks and open questions
- **D1 (user, before P05a):** accept `image` (png/jpeg/tiff features), `tiff`, `png` and `flate2` as direct dependencies.
  - Facts: 0 new crates, all MIT/Apache/Zlib, pure Rust; newly compiled on Windows only.
  - The alternative is hand-writing a JPEG encoder, which is not sensible.
  - **Recommend: accept.**
- **D2 (user, before P05b):** add `ruzstd` (pure Rust, MIT) for XISF zstd? Add `sha1`/`sha2` for checksum verification?
  - Without zstd, PixInsight 1.9.6 masters saved with the recommended codec won't open, and X1 tells how likely that is.
  - **Recommend:** `ruzstd` yes, `sha*` later.
- **D3 (user, only if H-RICE fails probing):** may the implementer read the CFITSIO `ricecomp.c` description?
  - CFITSIO is under a permissive NASA/HEASARC licence, and we would not copy it, but RULES says "etc.".
  - Alternatively drop RICE_1 and ship GZIP only. That is risky: most `.fz` files are Rice.
- **U-NEF1:** Nikon lossless (the default on most Nikon bodies) may be unreachable clean-room. If so, NEF support is uncompressed only, and the user should be told that NEF must be converted to DNG with Adobe DNG Converter, whose DNG we read.
- **Camera-raw breadth:** each new body may need a crop-table entry (the P00 lesson). Keep the per-body table in `rawformats.md` and the decoder generic.
- **ARW2 bit order and tone-curve tag:** from a public article and the ExifTool tag table, not a spec. rawpy bit-exactness is the gate.
- **8-bit export banding:** there is no dither in v1 (ponytail). Add triangular dither if a user sees steps in sky gradients.
- **`ASDISPLY` keyword:** an DarkField-private marker. It must never be written to files. Part B strips it, and a test `asdisply_not_written` belongs in P05a's `fits_write` and `raster` tests.
- **P13/P16 coupling:** they call `raster::write_png` and `fits_write::write_fits`. These signatures are frozen at the start of P05a.
