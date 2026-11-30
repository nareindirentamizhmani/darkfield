# DarkField: clean-room behavioral spec

This spec comes from public sources only: no binaries, no decompilation, and no PCL source.
A third kind of source is **[oracle]**: behaviour observed by running the installed PixInsight 1.9.6 as a black box (inputs in, outputs out) through its documented command line and PJSR scripting API. Its binaries and source were never opened. See `research/oracle/`.
It is the only input the implementation uses.

## Sources and provenance

**XISF 1.0 specification** (https://pixinsight.com/doc/docs/XISF-1.0-spec/XISF-1.0-spec.html)
- REA `capture_browser_scenario` loaded the page in a provider-owned Chromium. Evidence: `ev_ec60359530b64ea21f63a2d2f2116ec9ad6d2d376d5da452ded9a4bea920910e`.
- The facts were extracted by fetching the page text, sections 9.2 and 9.5. Confirmed this way: the signature and header layout, the `xisf` root element and namespace, the `geometry`, `bounds`, `location` and `byteOrder` attributes, `pixelStorage` (`Planar` by default, or `Normal`), and `FITSKeyword name/value/comment`.

**FITS Standard 4.0**
- Written from general knowledge of the public standard: card and block layout, BITPIX, BZERO and BSCALE, and row 0 being the bottom row. The standard was not fetched in this session.

**Not from a fetched source**
- The HistogramTransformation documentation URL returned 404.
- The MTF formula and the auto-stretch constants were originally design choices. Both are now confirmed by the official HistogramTransformation and ScreenTransferFunction reference docs (see `research/official-docs.md`).

**Installed PixInsight 1.9.6 as a black box** (`research/installed-inventory.md`, `research/oracle/`)
- Menu inventory: read through the macOS Accessibility API (the visible menus only).
- Process parameter names and defaults: listed with the public PJSR API (`new <Process>`, enumerable properties).
- Numeric behaviour: synthetic XISF inputs, run headless with `PixInsight -n --automation-mode --no-focus-stealing -r=<script>,<dir> --force-exit` (documented in the bundled Command-Line Interface doc §9), and the outputs compared.

**Textbook algorithms**
- Sigma-clipped mean, 2D Kabsch, Fritsch–Carlson monotone cubic interpolation, and bilinear resampling.

## Image model
- An image is `width × height × channels` (1 or 3) of planar `f32`, normalized to the range [0,1].

## File I/O

### XISF (monolithic)
Layout:
- Bytes 0–7: `XISF0100`.
- Bytes 8–11: XML header length, u32 little-endian.
- Bytes 12–15: zero.
- Byte 16 onward: the XML header.

XML header:
- Root element: `<xisf version="1.0" xmlns="http://www.pixinsight.com/xisf">`.
- `<Image>` attributes:
  - `geometry="w:h:c"`
  - `sampleFormat`: `UInt8`, `UInt16`, `UInt32`, `Float32` or `Float64`
  - `bounds="lo:hi"`: required for float formats
  - `colorSpace`: `Gray` or `RGB`
  - `location="attachment:pos:size"`, `"embedded"` (a `<Data encoding="base64|hex">` child) or `"inline:base64|hex"` (element text). PixInsight writes `embedded` for small images [oracle; XISF spec §9].
  - `pixelStorage`: `Planar` (default) or `Normal`
  - `byteOrder`: `little` (default) or `big`
- Compressed blocks are decoded: see "XISF compression" below.

The writer always produces Float32, planar storage, `bounds="0:1"`, and the data block aligned to 4096 bytes.

### XISF compression (`src/xisfcodec.rs`)
- Codecs (doc: XISF 1.0 spec Rev 2 §10.6): `zlib`, `lz4`, `lz4hc`, `zstd`, each optionally `+sh` (byte shuffling with the
  `compression="codec:size:itemSize"` item size). LZ4 follows the public LZ4 block-format description; zstd uses `ruzstd` (decision D2).
- Subblocks (doc, §10.6.1, followed to the letter): `subblocks="c1,u1:c2,u2:…"`. When cᵢ = uᵢ the subblock is tried as
  compressed and copied if that fails (Rev 2 uncompressed subblocks); otherwise it must decompress to exactly uᵢ bytes.
  Σc must equal the block length and Σu the uncompressed size. Unshuffle happens after concatenation; the tail
  (size mod itemSize) is left as is.
- No decoder reads more than uᵢ + 1 bytes, so a forged size cannot balloon memory (design choice).
- [oracle X1] PixInsight 1.9.6 writes all 8 codec variants and every one decodes exactly. Its default codec, with only a
  compression level given, is `zstd+sh`. [oracle X2] It stores incompressible blocks uncompressed instead of writing
  Rev 2 uncompressed subblocks.
- Checksums (`checksum="sha1:…"`, [oracle X3]) are not verified; the log says "XISF checksum present, not verified" (design choice, sha1/sha2 deferred).
- The XISF Revision 2 changes are uncompressed subblocks only; the SHA-3 checksum fix was in Revision 1 (doc).

### FITS
- 2880-byte blocks made of 80-character cards.
- BITPIX values 8, 16, 32, -32 and -64; data is big-endian.
- BZERO and BSCALE are applied.
- With NAXIS3 = 3 the image is read as RGB.
- Integer images are normalized by the full range of their type.
- Float images:
  - Data with a maximum ≤ 2 is treated as normalised and kept as-is (design choice). Siril and other stackers write normalised floats that overshoot 1 slightly: the user's Rosette stacks reach 1.43. An earlier ≤ 1 test divided such files by 65535, so they opened black.
  - Otherwise the data is divided by 65535 (treated as 16-bit ADU). The scale is the same for every frame, so calibration stays valid.
- Rows are flipped on load: FITS row 0 is the bottom row, and DarkField stores images top-down.

### FITS (write) (`src/fits_write.rs`)
- One primary HDU (doc: FITS Standard 4.0). BITPIX −32 (raw values kept, NaN and > 1 included), 16 with BZERO 32768
  (unsigned 16-bit convention, §5.3) or 8; integers are round(clamp(v, 0, 1)·(2ⁿ−1)) with NaN → 0.
- Rows are written bottom-up with `ROWORDER = 'BOTTOM-UP'`, so `read_fits(fits_bytes(img)) == img` for F32 data with max ≤ 2,
  CFA, pedestal and keywords included (design choice; [oracle W1]: PixInsight opens F32 RGB, I16, U8 and F32 CFA files exactly,
  with the right orientation).
- A 2×2 CFA writes `BAYERPAT` with `XBAYROFF = YBAYROFF = 0` for the stored grid. [oracle W1] PixInsight's Debayer (Auto) on our
  flat-colour mosaics gives the right colours for all four patterns at odd and even heights. Larger CFAs (X-Trans) have no
  FITS form and are not written (logged).
- Keywords are carried except the structural ones, COMMENT/HISTORY and the private `ASDISPLY`/`LOADNOTE` markers.
  Names longer than 8 characters or with characters other than A–Z, 0–9, '-' and '_' (after upper-casing) are skipped; non-ASCII becomes '?'; strings are quoted with
  `''` escapes and truncated to the card (doc §4.1–4.2).
- [oracle W2] astropy `verify('exception')` with warnings as errors: 0 warnings on F32 RGB, I16 RGB, U8 CFA and F32 CFA.
- F32 data with max > 2 is written raw with a warning, since DarkField's reader would divide it by 65535 (design choice).

### Tile-compressed FITS (`.fz`, `src/fitstile.rs`)
- Doc: FITS Standard 4.0 §10 and the Tiled Image Convention v2.3. A dataless primary HDU with a `ZIMAGE = T` BINTABLE
  extension; the first image HDU is read. Tiles are decoded into an in-memory plain FITS and passed to the normal reader, so
  normalisation, the bottom-up flip, BAYERPAT and keywords match uncompressed files.
- Codecs: RICE_1 (BYTEPIX 1/2/4, BLOCKSIZE 16 or 32), GZIP_1, GZIP_2 and NOCOMPRESS; GZIP_COMPRESSED_DATA fallback rows hold
  raw pixels. Dequantisation: NO_DITHER, SUBTRACTIVE_DITHER_1 and _2 with ZZERO/ZSCALE and ZBLANK → NaN.
- RICE_1's bitstream is in neither document. [oracle F1/F2, H-RICE] Fixed by black-box probes of astropy-written files:
  first value raw big-endian; differences wrap at the BYTEPIX width; mapping d ≥ 0 → 2d, else −2d − 1; an FS field of
  3/4/5 bits stored as fs+1, with 0 = an all-zero block and the maximum = a raw block; values are a unary run then fs low bits.
  Bit-exact on every probe and on a real M101 light.
- Dither, decided by probes against the texts [oracle F3/F4]: the I1 wrap limit is 10000 (the Convention), not 500 (FITS 4.0
  text); I0 = (t + ZDITHER0 − 1) mod 10000 with t the 0-based tile index; DITHER_2 stores exact zeros as −2147483646 (both
  documents say −2147483647); both codes decode to 0.0.
- Allocation guards: a tile cannot claim more pixels than 8·BLOCKSIZE per stored byte (design choice).
- [oracle F6] PixInsight opens the same `.fz` with FITS row 0 at the top; DarkField's FITS convention is row 0 at the bottom, as for plain FITS.

### SER video (`src/ser.rs`)
- Doc: SER format description v3 (Wilkens & Hahn 2014). 178-byte little-endian header, frames stored top row first and
  interleaved per pixel, optional trailer of per-frame UTC timestamps (100 ns ticks since 0001-01-01, low 62 bits).
- Colour IDs: 0 mono, 8–11 Bayer RGGB/GRBG/GBRG/BGGR (→ CFA), 100 RGB, 101 BGR (stored blue first; planes are always R, G, B).
  CMY Bayer (16–19) loads as mono with a note (design choice).
- Values: 8-bit / 255; 9–16 bit / (2^depth − 1); values above the depth clip to 1 (doc: PixInsight SERReader).
- Byte order (design choice, U-SER1): the header's flag is unreliable in the wild, so for depth > 8 frame 0 is decoded both
  ways and the order with the smaller mean |Δ| between adjacent same-colour samples wins; ties follow the flag (0 = little).
- Incomplete recordings use the complete frames present, with a note (doc: SERReader "damaged and incomplete files").
  The trailer is used only when DateTime > 0 and the file size is exactly header + frames + 8·frames.
- Opening a `.ser` shows frame 1 without reading the whole file. Keywords: INSTRUME, TELESCOP, OBSERVER, DATE-OBS (frame stamp,
  else DateTime_UTC), `SERFRAME` (0-based index) and `SERNFRMS` (frame count; the spec's "SERFRAMES" is longer than the 8 characters FITS allows).
- Load notes (byte order, truncation) are logged, not kept as keywords (see "Import markers").
- GUI (design choice): on Prepare, an "Extract SER frames" card appears for a `.ser` file. It writes a 1-based inclusive range as
  `<stem>_<index>.xisf` on a worker with progress and Cancel; the frames then stack on step 1 like any lights.
- [oracle S2] not run: PixInsight 1.9.6 has no SER reader in this build.

### Raster formats (TIFF, PNG, JPEG) (`src/raster.rs`)
Codecs from the `image`, `tiff` and `png` crates (pure Rust); EXIF and XMP blocks are built here.
- **Read** (doc: TIFF 6.0, PNG ISO 15948, JPEG T.81/JFIF): 8-bit /255, 16-bit /65535, 32/64-bit integers by their full range,
  signed integers shifted to unsigned first. Float TIFF follows the FITS float rule (max > 2 → /65535). Palette PNG is
  expanded; alpha and extra samples are dropped; YCbCr TIFF is converted with JFIF full-range BT.601; CMYK and palette TIFF are
  rejected cleanly. EXIF Orientation 2–8 is applied so pixels are upright.
- [oracle T2] PixInsight-written 8/16-bit TIFF/PNG and 32f TIFF read back exactly (integers are round(v·(2ⁿ−1))).
- **Write** (`export`, by extension): JPEG 8-bit only, baseline 4:4:4, quality 1–100 (default 90); PNG 8 or 16-bit (fast
  compression, sRGB chunk unless an ICC profile is given); TIFF 8/16-bit or 32-bit float with Deflate (default, + horizontal
  predictor for integers), LZW or none, BigTIFF on request or automatically above 4 GiB. 32-bit float keeps raw values.
  Integers: NaN → 0, clamp to [0,1], round(v·(2ⁿ−1)); no dither (ponytail).
- Design choices against PixInsight [oracle T3]: PixInsight's default JPEG is quality ≈ 80 at 4:2:0; DarkField writes 90 at 4:4:4.
  The spec's LZW default for TIFF became Deflate (ledger ruling): on the Rosette 16-bit export LZW was 0.64 s and larger than
  uncompressed, Deflate 0.16 s and 12% smaller.
- [oracle T1] PixInsight opens our TIFF 8/16/32f and PNG 8/16 exactly, and our q100 JPEG at 71 dB PSNR.
- **Metadata** (doc: EXIF 2.32 / CIPA DC-008; XMP ISO 16684-1, embedding per XMP spec part 3): IFD0 ImageDescription, Software,
  DateTime, Artist, Copyright; Exif IFD ExposureTime (from EXPTIME), ISOSpeedRatings (ISOSPEED), DateTimeOriginal (DATE-OBS).
  XMP: CreatorTool, `dc:title` from OBJECT, description, creator, rights, and every FITS keyword in an `darkfield:FITS` bag.
  JPEG: EXIF APP1 then XMP APP1 (the FITS bag is dropped if the packet exceeds one segment); PNG: eXIf + iTXt
  `XML:com.adobe.xmp`; TIFF: tags plus XMP tag 700. GPS is never written (design choice, privacy). An ICC profile, when
  given, goes into PNG iCCP, JPEG APP2 and TIFF tag 34675. [oracle T4] macOS ImageIO reads the Exif IFD, Copyright and XMP
  title; it ignores IFD0 description/artist in JPEG/PNG (ImageIO policy).

### Import markers (design choice)
- `ASDISPLY` is an DarkField-private keyword set by the raster reader: 8-bit TIFF/PNG/JPEG → `'T'` (display-referred);
  16-bit integer → `'?'` (ambiguous); float → none (design choice).
- On load the GUI consumes it and removes it from the keywords, so it is never written back (the writers also skip it):
  - `'T'`: a History marker "import (display-referred)" is pushed, which counts as a stretch: the screen stretch turns off, the
    chip says "Stretched" and linear-only tools explain why they are hidden. Undo returns to linear.
  - `'?'`: the status bar asks "16-bit image: is it already stretched?" with two buttons: "Already stretched" (as `'T'`) or
    "Linear data" (marker dropped).
- `LOADNOTE` keywords (SER byte order and truncation, unverified XISF checksums) are moved to the log on load and removed
  from the keywords (ledger ruling); the writers never write them.

### Saving and exporting (GUI, design choice)
- **Save as…** (top bar, Cmd/Ctrl+S repeats the last format): XISF, FITS (32-bit float), TIFF (16-bit) or TIFF (32-bit float).
  It is the full-precision working copy: no stretch is baked in. The format is chosen before the file dialog because TIFF 16
  and 32f share an extension. TIFF saves carry the FITS keywords in XMP only, so they don't come back on reopen.
- **Export for sharing** (Finish step): JPEG (web, default, quality 90), PNG (8 or 16-bit) or TIFF (8/16/32f, Deflate default,
  LZW, none, BigTIFF). "Apply screen stretch" (on by default) bakes in the same per-channel auto stretch the preview shows, so
  linear data doesn't export black; it is available only while the image is linear and the screen stretch is on. Metadata
  (on by default): title (default OBJECT), artist and copyright. Export runs on a worker; the working image is unchanged.
- **Typed extensions:** the macOS save panel hides the extension and adds it again, so typing "name.jpg" came back as
  "name.jpg.jpg". Save as and Export drop a doubled required extension (case-insensitive); because the panel's overwrite
  prompt was for the doubled name, DarkField asks before replacing an existing file of the corrected name. "Keep existing
  file" is the default button, so Enter and Esc keep it (with Yes/No, Esc answered Yes in rfd's macOS alert and replaced the file).

### Camera raw (Canon CR2) (`src/cr2.rs`)
Hand-written decoder, no dependency. Sources: TIFF 6.0 spec (doc), ITU-T T.81 Annex H lossless JPEG (doc), the published
"Understanding What is stored in a Canon RAW .CR2 file" write-up (doc), and rawpy/LibRaw raw dumps of the user's frames as a
black-box test oracle only ([oracle]; no dcraw/LibRaw/rawloader source read).
- **Container** (doc): little-endian TIFF with `CR` version 2 at byte 8. IFD0 holds Model (0x0110) and the EXIF pointer (0x8769).
  The raw IFD's offset sits at byte 12; its StripOffsets/StripByteCounts (0x0111/0x0117) point at one lossless JPEG.
  The EXIF MakerNote (0x927C) is a TIFF IFD whose tag 0x00E0 (SensorInfo) gives the full sensor width and height (indices 1 and 2).
- **Lossless JPEG** (doc, T.81 H.1.2): SOF3, one DHT segment may hold several tables, every component at 1×1 sampling, interleaved, predictors 1–7.
  Predictor 2^(P−Pt−1) on the first sample; first row uses Ra, first column Rb. Differences are mod 2^16, SSSS 16 = 32768 with no extra bits, FF 00 unstuffed.
  Restart intervals and multi-scan files are rejected (none seen on Canon CR2).
- **Slices** (doc, write-up): tag 0xC640 `[n, w, last]` = n vertical slices of width w then one of width `last`. The JPEG stream is slice after slice,
  each slice being all sensor rows at its width. JPEG line boundaries do not line up with slice rows (40D: JPEG 1972×2 components vs slices 1952/1952/1992),
  so the stream is decoded flat and then remapped. Absent tag = one slice. Slices must sum to the sensor width, else error.
- **Pure raw values** (design choice): no black-level subtraction, white balance, clipping or demosaic. Value = ADU / 65535 for every frame type,
  so bias/dark subtraction and dark scaling stay valid across frames.
- **Visible area**: masked (optically black) borders are discarded.
  - Canon EOS 40D (3944×2622): left 30, top 18, 3908×2602 ([oracle], rawpy `sizes`; matches Siril's 3908×2602 stack).
    No field in the file holds this rectangle (the bytes before the raw strip were searched), and SensorInfo's borders (40, 23)–(3927, 2614) are a narrower crop, so it is a per-body table.
  - Other bodies: SensorInfo borders (indices 5–8, inclusive) (design choice, **unverified**). If those are zero, inverted or
    outside the sensor, the whole raw frame is kept (design choice: an unknown body still opens).
  - The source used is recorded in keyword `CR2CROP` = `table` | `sensorinfo` | `full` (design choice), so it shows in the header.
  - ponytail: the masked columns could feed an overscan bias estimate later.
- **Bayer phase**: raw (0,0) is R of RGGB ([oracle] on the 40D, rawpy `raw_pattern`; no CFAPattern tag in the file; other bodies **unverified**).
  The stored CFA is the phase after the crop, so an odd offset flips it. 40D (30, 18) → RGGB.
- **Orientation** (design choice): the EXIF rotation flag is ignored. Data stays in sensor order, as in astro stackers.
- **Keywords** from EXIF (design choice for names; the batch planner reads them): EXPTIME = ExposureTime 0x829A in decimal seconds,
  ISOSPEED = ISOSpeedRatings 0x8827, INSTRUME = Model, DATE-OBS = DateTimeOriginal 0x9003 as `YYYY-MM-DDTHH:MM:SS` (camera clock, no time zone).
- `load_header` reads only the first 256 KB (metadata sits before the strips; whole file as a fallback). It returns the cropped size, 1 channel and cfa = true.
- Malformed or truncated input returns an error and never panics. DATE-OBS is only built from a pure-ASCII 19-character value.
  A frame size claimed by the header is refused before allocation if the JPEG stream has fewer than size/8 bytes
  (every sample costs at least one Huffman bit) (design choice). A TIFF without the CR2 marker is rejected.
- **Deferred**: CR3.

### Camera raw (DNG, ARW, RAF, NEF) (`src/rawfmt/`)
Same contract as CR2: a 1-channel CFA image of the visible area, value = ADU / 65535, no black level, white balance, clipping
or demosaic. Hand-written; rawpy/LibRaw used only as a black-box test oracle ([oracle] = bit-exact against `raw_image` on the
CC0 samples listed in `research/oracle/rawformats.md`; no decoder source read).
- **Container** (doc: TIFF 6.0): IFDs, strips or tiles, either byte order.
- **DNG** (doc: Adobe DNG Specification 1.6): the raw IFD is the NewSubFileType 0 one; CFA origin = ActiveArea top-left;
  BitsPerSample packing MSB-first; Compression 1 (uncompressed) and 7 (lossless JPEG, T.81 Annex H, decoder shared with CR2);
  LinearizationTable applied (values past the table → last entry). LinearRaw with one sample = mono, no CFA.
  Lossy (34892) and JPEG XL (52546) DNGs are rejected before decoding. [oracle] Exact on 5 DNGs (Canon 5D III via Adobe DNG
  Converter, Pentax K-5, Leica M Monochrom, Canon S100 CHDK, iPhone 7 Plus).
- **Visible area** (U-RAW1): a per-body table (rawpy `raw_image_visible` [oracle]) → the file's own tag → the full frame,
  recorded as keyword `RAWCROP` = table/file/full. DNG uses ActiveArea only, not DefaultCrop (design choice: keep every light-sensitive
  pixel, as CR2 does; [oracle] ActiveArea equals rawpy's visible area on the 5D III). ARW, RAF and NEF only declare a narrower
  recommended crop, so the table is needed.
- **Sony ARW** (doc: RawDigger "Inside SONY cRAW", ExifTool Sony tags): cRAW (ARW2) 16-byte blocks of 32 pixels.
  [oracle] Each block is one little-endian 128-bit integer: max bits 0–10, min 11–21, max index 22–25, min index 26–29, then
  14 × 7-bit deltas in pixel order skipping the two index slots; step = smallest power of 2 with 128·step > max − min (≤ 16);
  value = min(min + delta·step, 2047); block k of a row covers columns (k/2)·32 + k%2 + 2i. The tone curve from tag 0x7010
  (knots k/8, slopes 1, 2, 4 … 32, output 2·∫slope) [oracle, one knot set seen; applied to any]. Uncompressed ARW = little-endian
  16-bit words. [oracle] Exact on 5 Sony bodies plus the user's ILCE-6600.
- **Fujifilm RAF** (doc: libopenraw RAF page, ExifTool FujiIFD tags): uncompressed only. [oracle] 12-bit = LSB-first packing,
  14-bit = little-endian words; X-Trans pattern from meta record 0x131, stored reversed (raw (x, y) = byte 35 − (6y + x)).
  Bayer RAF phase is per body; an unknown Bayer body loads as RGGB with keyword `RAFCFA` (design choice). Compressed RAF → clean error.
- **Nikon NEF** (doc: libopenraw NEF page): the raw SubIFD is the CFA one (PhotometricInterpretation 32803). [oracle] 14-bit =
  big-endian words, 12-bit = MSB-first packing. Lossless NEF (34713) is not decodable clean-room (U-NEF1): clean error advising
  Adobe DNG Converter.
- `header` reads metadata only; EXIF never fails a load. Every malformed input returns an error, never a panic (fuzz tests).

### Colour filter arrays (one-shot colour cameras)

**XISF**
- The XISF 1.0 spec (fetched) defines `<ColorFilterArray pattern width height [name]/>` as a child of `<Image>`.
- Pattern characters are `0 R G B W C M Y`, read row by row, with the first element at pixel (0,0).
- The spec text that was fetched does not say whether the matrix tiles across the image. **Assumption:** it tiles.
- DarkField reads and writes this element for single-channel images.

**FITS**
- `BAYERPAT`, with `XBAYROFF`/`YBAYROFF`, is a capture-software convention, not part of the FITS standard.
- Source: the Siril "FITS orientation" page (https://free-astro.org/index.php?title=Siril:FITS_orientation), fetched. It says:
  - Siril always displays bottom-up, with the first FITS pixel at the lower-left.
  - With `ROWORDER=TOP-DOWN`, Siril demosaics with a corrected pattern ("RGGB becomes GBRG if the image is upside-down").
  - The keywords "XBAYROFF/YBAYROFF … offset to the Bayer matrix".
  - ROWORDER must not be used to unflip pixel data.
- What DarkField does, which matches that page:
  - Pixels are always displayed bottom-up, and ROWORDER never changes pixel loading.
  - BAYERPAT is taken as-is for the displayed top-left.
  - When `ROWORDER=TOP-DOWN`, the pattern is anchored at file row 0, which appears at the bottom of the display, so the phase swaps on even heights.
  - X/YBAYROFF shift the matrix.
- **Unverified:**
  - The page never names BAYERPAT. DarkField assumes it is the matrix the page describes.
  - Files without ROWORDER are treated as-is.
- An invalid or non-2×2 BAYERPAT loads as a plain mono image rather than failing.
- Because headers vary, the GUI has a manual override, labelled "top-left as displayed": Auto, RGGB, BGGR, GRBG or GBRG.

**Debayer**
(`src/debayer.rs`, Debayer doc + Chang, Cheung & Pan 1999 + [oracle], P06; GUI "Colour reconstruction" on Prepare and in Stack → Fine-tune → Calibration.)
- **Methods:** VNG (default), Bilinear, Superpixel. Any 6×6 pattern uses X-Trans interpolation and ignores the method (doc). Other patterns return an error.
- **Bilinear** [oracle exact]: each missing colour is the mean of the finite same-colour samples in the 3×3 neighbourhood.
- **VNG:** eight gradients over the 5×5 window (the published |B25 − R13| typo is fixed to |R25 − R13|); threshold T = 1.5·Min + 0.5·(Max − Min) and the kept set is {g ≤ T} [oracle]. Red/blue-centre region averages follow the paper; green-centre averages are a design choice (nearest same-colour samples per direction), [oracle]-exact on ramps, constants and R/B impulses. Result: centre + (Σother − Σcentre)/n. NaN-aware with a bilinear fallback; no clamping. The 2-px border copies the missing channels from the same-phase pixel 2 rows or columns inward; images under 6×6 use bilinear.
  - Differs from PixInsight 1.9.6 near green-site impulses (≤ 3.6e-3) and next to axis-aligned edges (≤ 0.06).
  - Rosette (IMG_7568): star FWHM 3.91 vs 4.14 px bilinear, chroma noise 0.67×, colour fringing 0.72×; 0.11 s on 16 MP.
- **Superpixel** [oracle exact]: one RGB pixel per 2×2 cell, green = mean of the finite greens; output ⌊W/2⌋×⌊H/2⌋.
- **X-Trans** (design choice): inverse-distance mean of same-colour samples in the 3×3, otherwise the 5×5. Not oracle-tested (PixInsight produced no headless output).
- Workflows saved before P06 have no method and replay as Bilinear.
- The output is RGB, with no CFA metadata.

## Processes

### Midtones transfer function
`mtf(m,x) = (m−1)x / ((2m−1)x − m)`

This gives `mtf(m,0)=0`, `mtf(m,m)=0.5` and `mtf(m,1)=1`.

### Histogram transform
Parameters: shadows `c0`, midtones `m`, highlights `c1`.

`x' = mtf(m, clamp((x−c0)/(c1−c0), 0, 1))`

### Auto stretch (display only)
Computed per channel:
- `med` = median.
- `σ` = 1.4826 × MAD.
- `c0 = clamp(med − 1.25σ, 0, 1)`. The −1.25σ shadows clip and 0.25 target are the documented ScreenTransferFunction defaults (official reference docs, `tools/ScreenTransferFunction`).
- `m = mtf(0.25, (med − c0)/(1 − c0))`. This maps the median to 0.25.
- `c1 = 1`.

**Applied auto stretch** (design choice): the Stretch step's beginner "Apply auto stretch" applies this same rule to the data as a histogram transform, with the target (default 0.25) as its Brightness control, so the result matches the screen preview. The target-median AutoHistogram (`edit::auto_histogram`) stays available under Advanced.

**Colour-safe linked auto stretch** (design choice, `process::auto_stretch_linked`; the Stretch step's default for RGB). Each channel gets its own shadows clip, median − 1.25σ of its own background, so the sky is always neutral. One shared midtones value, solved on the mean of the per-channel normalised medians, keeps the colour balance of stars and nebula. A single shared black point clipped the user's lower red background to 0 and turned the whole Rosette sky cyan. Per-channel stretching instead re-tints stars. The beginner default brightness is 0.12, set from the user's Rosette data so the sky is dark as in their finished image.

### Curves
- Control points in [0,1]², always including the endpoints (0,0) and (1,1).
- Interpolated with monotone cubic Hermite, so the curve never overshoots.

### Star white balance (design choice, `edit::star_white_balance`)
Uses the average star as the white reference, so no boxes need drawing. For each channel:
- Background = median.
- Signal = the sum over up to 500 detected stars of their 3×3 core minus background. Stars with any core value ≥ 0.95 (saturated) or non-finite are skipped.

Factors are normalised so the largest is 1 and applied about the background, as ColorCalibration does. At least 10 usable stars are needed. On the user's Rosette stack the factors are R 1.000, G 0.740, B 0.772. The box-based ColorCalibration stays available.

### Colour saturation (CurvesTransformation "S" and ColorSaturation docs; design choices labelled; `src/color.rs`)
The doc's goal is to change saturation with full preservation of the luminance and no hue changes, working in the RGB working space.
- **Working space** (doc/parameter dump): PixInsight's default RGBWorkingSpace, with sRGB gamma, chromaticities R (0.6484, 0.3309), G (0.3212, 0.5979), B (0.1559, 0.0660) and luminance weights 0.2225 / 0.7169 / 0.0606. The RGB→XYZ matrix is built from these; white is XYZ of RGB (1,1,1).
- **Method** (design choice): convert to CIE L*a*b* and scale a* and b* by k = 1 + amount × hue weight × dark protection. L* and the hue angle are unchanged; out-of-gamut values clip to [0,1].
- **Hue weight:** the "Reds and magentas only" option gives full weight within 60° of a*b* hue 0°, fading to 0 at 90°.
- **Dark protection:** k fades linearly to 1 below L* = `protect_dark`, default 25, so sky noise isn't coloured. This stands in for the luminance mask PixInsight users apply.
- **Not compared with PixInsight yet.** PixInsight's own S curve uses an HSV saturation curve, not L*a*b* chroma, so exact parity isn't expected.
- **By hue** (Advanced): a six-knot ColorSaturation-style hue curve; see "Local contrast and sharpening → Hue-curve saturation".

### Channel combination (ChannelCombination doc, RGB case; `color::combine`)
- **Combine** (doc): mono R, G and B masters become the three channels of one RGB image. Sizes must match, and every input must be mono.
- **Alignment** (design choice): PixInsight expects inputs that are already registered. DarkField star-aligns G, B and Ha to R with a Similarity model, so masters from separate runs still line up. Offsets under 0.05 px are not resampled. The result is then cropped with the geometry auto-crop (see "Geometry → Auto-crop", edge-connected rule) over R, G, B and Ha together: the largest rectangle free of no-data connected to the border, minus 2 px, so there are no single-colour fringes. Isolated no-data holes inside become 0, and where Ha has no data the red channel is left unchanged. On the M101 masters this keeps 99.15 % (RGB) and 96.68 % (+Ha) of the frame, against 98.74 % and 93.43 % with the earlier edge-peel (design choice).
- **Ha** (design choice): red = R + k·(Ha − median(Ha)), clamped to [0,1], with k from 0 to 5 (GUI default 0.5). Only Ha signal above its background is added, so the sky colour is unchanged.
- **Batch common reference** (design choice): every light group registers to the first group's reference frame, so the per-filter masters come out aligned, as PixInsight users get by picking one reference for all filters. A group of a different size, or whose reference won't match, keeps its own framing and the log says so.
- **Master background level** ([oracle] rule, observed on M101): integration rescales [min, max] to [0,1] whenever a value is below 0, so a master's sky level depends on its single lowest pixel. This varies between runs (M101 Green 300 s: median 0.00097 vs 0.00645). It is linear and harmless: gradient removal and the stretch set the background.
- **Pre-made masters:** a calibration file whose IMAGETYP contains "master" (for example 'Master Dark') is used as it is, without the "group of 1 frame" warning.

## Adaptive and multiscale stretches (`src/stretch.rs`)
Sources: the MultiscaleAdaptiveStretch and AdaptiveStretch tool docs and the LocalFuzzyHistogramHyperbolization script doc (equations read from its rendered SVGs), parameter names and defaults from `research/oracle/process-parameters.md`, the official NGC 7023 HDR tutorial for MaskedStretch (no local doc), and black-box runs of PixInsight 1.9.6 (`research/oracle/stretch.md`, harness `research/oracle/tools/stretch.py`, parity test `tests/oracle_stretch.rs`). The LFHH script's source was not opened. Labels: (doc), [oracle], (design choice).

GUI: Stretch step. "Smart stretch" (MAS) is the top card, marked Recommended, above "Auto stretch". "Masked" and "Adaptive" are pills next to Arcsinh / GHS / Levels / Curves. "Fuzzy local contrast" (LFHH) is on the Finish step. Gating (design choice): Smart, Masked and Adaptive need linear data (disabled once stretched, "Needs linear data: undo the stretch first"; `Op::linear_only`); GHS, Arcsinh, Levels, Curves and Auto stretch work in any state; LFHH is non-linear only. Every stretch flips the state chip to Stretched (`Op::stretches`, `STRETCHING`).

**MultiscaleAdaptiveStretch** (`mas`; card "Smart stretch", primary "Stretch")
- Parameters (dump): target background 0.15, aggressiveness 0.7, dynamic range compression 0.4, contrast recovery on, scale separation 1024 px (range [8, 1024] [oracle]: the PJSR parameter is pixels; the doc prose "7 (128 pixels)" is a UI index), recovery intensity 1, saturation on (amount 0.75, boost 0.5, lightness mask on), optional background ROI.
- Background statistics [oracle]: med = median with the even-count convention (mean of the two middle values); σ = 1.4826 × median{med − x : x < med} (a lower-half MAD; the full MAD missed by 1–2 %).
- Shadows clip [oracle]: c0 = (1 − a)·max(0, med − 10σ) + a·(med − σ).
- Midtones [oracle]: m = MTF(target, med − c0), using the *unnormalised* distance, so the background lands slightly above the target (0.151–0.155 for 0.15), as in PixInsight.
- With DRC 0, recovery off and saturation off, MAS is a plain HT (doc). Mono matches PixInsight to ≤ 4.2e-7 over 14 cases (3 fields × aggressiveness 0/0.35/0.7/1, plus targets 0.1 and 0.25) [oracle].
- RGB (design choice, differs from PixInsight): PixInsight uses one c0 from the pooled R+G+B samples and one m [oracle], which keeps a background colour cast. DarkField averages the per-channel normalised clip distance xm and places each channel's clip so its own median lands at xm, then uses one shared m. Sky neutral, star colour ratios kept.
- Highlight compression (design choice, **differs from PixInsight**): above the background x_b the curve is MTF + w·(chord − MTF), with the chord the straight line from (x_b, MTF(x_b)) to (1, 1) and w = d·(2 − d); d = 0 is exactly the MTF (doc). PixInsight's DRC curve stays concave and log-like; DarkField's differs by up to 0.23 at d = 0.4/0.8 on the oracle ramp. It was chosen because it keeps star profiles: the Rosette star FWHM is 0.54× the linked auto stretch's; a log/arcsinh compression tried first widened stars.
- Contrast recovery (design choice): L = the large-scale component of the clipped linear data; out = S_d(x) + r·(MTF(L) − S_d(L)), so large structures get back the contrast the compression took and stars keep the compressed profile. L is a **binned-median approximation** of the doc's "variant of the MultiscaleMedianTransform": block medians on scale/8 px cells, a 9×9-cell median, bilinear upsampling. It is swapped to MMT after P07a (`ponytail:` in `large_scale`). Not oracle-matched (U4 captured, not fitted).
- Saturation (design choice, not oracle-fitted): chroma in CIE L\*a\*b\* × (1 + amount·g(s)·mask), with s the HSV saturation, g(s) = s^p·(1 − s) normalised to peak 1, p = 1 − boost (higher boost moves the gain to less saturated pixels, doc), and lightness mask clamp((L\* − 10)/30, 0, 1).
- **GUI defaults (design choice, ledger: judge MAS defaults on real data):** aggressiveness **0.95** and scale separation **128 px**; everything else as the dump. Measured against the linked auto stretch at the same 0.15 sky (`realdata_p04_mas_tuning_probe`), the dump defaults (0.7 / 1024) gave nebula/galaxy median-minus-sky contrast 0.32× (Rosette) and 0.49× (M101) of the auto stretch, which looked flat and washed out. Recovery or scale alone can't fix it: with DRC 0 (a plain MTF) the contrast is still only 0.44× on Rosette, because the clip at a = 0.7 sits far below the sky. With 0.95 / 128 the contrast is 1.00× / 1.00× and star FWHM 0.55× / 0.65× of the auto stretch. The engine default (`MasParams::default`) stays the dump, for parity.
- Card: Beginner *Background brightness* (0.05–0.4). Advanced: aggressiveness, highlight compression, contrast recovery on/off with scale (log slider 8–1024) and intensity, colour boost on/off with amount, boost and "Protect dark sky", and "Use blue box as background reference" (`SelTarget::Background`).

**MaskedStretch** (`masked_stretch`; pill "Masked", primary "Apply masked stretch")
- Parameters (dump): target background 0.125, 100 iterations (≥ 2 [oracle]), clipping fraction 0.0005, background range (0, 0.05], mask type Intensity, optional ROI.
- Law (hypothesis close to [oracle]): shadows are clipped at the clipping-fraction quantile and rescaled; the background b0 is the mean of the mask values in (low, high] ([oracle]: the mean fits better than the median); one midtones m for all passes is found by bisection so that N masked passes take b0 to the target; each pass is x ← x·M + MTF(m, x)·(1 − M) with M = the pixel's own mask (Intensity = channel mean, Value = channel max). Matches PixInsight to 2.6e-4 at N = 100, 1.97e-3 at N = 10, 6.6e-3 at N = 2.
- Clipping fraction (design choice, **differs from PixInsight**): DarkField clips at the stated quantile; PixInsight's best-fit clip sits at about 0.0009 (U10 not matched). Mask type Value is not fitted (U9).
- All channels share one clip and one m (design choice). On the Rosette after star white balance only, the linear sky medians are R 0.0078 / G 0.0123 / B 0.0114 and the shared curve gives a green-tinted 0.098 / 0.148 / 0.138; after Neutral sky it is 0.128 / 0.128 / 0.128.
- At the defaults it is a gentle stretch: on the neutralized Rosette the nebula sits only 0.004 above the sky (Smart stretch: 0.15), so the nebula is barely visible. Cropping the stacking edges first changes nothing (the 0.0005 clip is already ≈ 0). The law matches PixInsight's (2.6e-4), so this is the process's behaviour at its defaults, not a fault; the card says to follow with GHS or Curves.

**AdaptiveStretch** (`adaptive_stretch`; pill "Adaptive", primary "Apply adaptive stretch")
- Doc: forces from adjacent-pixel differences above the noise threshold (contrast) or below it (protection) build a monotone curve; no clipping (0 → 0, 1 → 1); optional contrast protection; ROI ignored below 16×16. Dump: threshold 1e-3, protection 0.01 when on, 10⁶ curve points.
- Curve (design choice, Petrou & Petrou not available, **differs from PixInsight by 0.6–1.0** on synthetic ramp+noise inputs, where PixInsight's curve jumps sharply at the noise band): every horizontal and vertical neighbour pair adds +1 to the positive force P (difference > threshold) or the negative force Q over the curve bins between the two values; slope = max(0, P − Q), capped at mean(nonzero slopes)/protection when protection is on; the curve is the normalised cumulative slope; RGB uses one curve built from the luminance.
- **Default threshold (design choice, ledger ruling): derived from the noise**, 1.0 × the per-pixel noise σ of the luminance (`grade::pixel_noise`; `ops::AS_AUTO_K`), and never the dump's 1e-3, which left the Rosette sky at 0.011. Measured (`realdata_p04_adaptive_threshold_probe`, `realdata_p04_masked_adaptive_neutral_probe`): Rosette after Neutral sky σ 7.6e-5 → threshold 7.6e-5, sky 0.15–0.17, nebula − sky 0.12 (Smart stretch: 0.15); M101 σ 5.1e-5 → 5.1e-5, sky 0.16. 1.5σ gave a sky of 0.07–0.08 on both. In the text form `threshold=none` means "from the image noise". "Noise threshold from the image" can be turned off for the doc's coefficient (1–9.99) × 10^exponent control.
- The applied curve (≤ 64 points, spaced evenly in output) is drawn in the card; "Open in Curves" copies it into the Curves tool. Through CurvesTransformation's monotone cubic it reproduces the stretch: Rosette sky 0.1798 via Curves against 0.1796 direct.
- One curve for all channels (design choice): an uneven linear sky is amplified (Rosette after star WB only: R 0.012 / G 0.288 / B 0.239, a teal sky). After Neutral sky it is neutral (0.17 / 0.14 / 0.15). The card hint says to run Neutral sky first.

**LocalFuzzyHistogramHyperbolization** (`lfhh`; Finish card "Fuzzy local contrast", primary "Enhance") — **no oracle** (a script; its headless parameter interface was not used)
- Doc equations: g′ = λ·(e^(−μ(g)^β) − 1), λ = 1/(e^−1 − 1). Membership: linear μ = (g − gmin)/(gmax − gmin); sigmoid μ = 1/(1 + e^(γ·(x0 − (g − gmin)/(gmax − gmin)))); Gaussian μ = exp(−½·(gmax − g)²/(σ²·(gmax − gmin)²)); normalised Gaussian f = e^(−μ^β) − 1 − y0, λ = 1/(e^−1 − 1 − y0), y0 = e^(−(e^(−1/(2σ²)))^β) − 1. Local version: an n×n grid, per-segment gmin/gmax bounded by glb/lub, global or local β, optional clustering, final interpolation, final HT to a target median.
- Design choices (U12–U15): gmin = min(glb, p0.1), gmax = max(lub, p99.9) per segment; local β_s = β·(0.5 + mean_s)/(0.5 + mean), clamped to [0.5, 3]; clustering averages a segment's (gmin, gmax, β) with 4-neighbours whose gmin and gmax both differ by < threshold; per-pixel bilinear blend of the four nearest segment transfers (as tiled CLAHE); star mask out = x + (1 − mask)·(out − x); RGB works on L\* with a\*b\* kept. Defaults from the doc's typical values and M16 example: grid 15, clustering 0.05, glb 0.3, lub 0.8, β 1.1, local β on, linear, target median 0.23.
- "Protect stars" (default on) uses `mask::star_mask` with default settings. On the Rosette after Smart stretch the defaults give strong nebula contrast but lift the sky (median target 0.23) and its grain; the hint says to reduce noise first.

**GHS card** (engine `edit::ghs`, Payne & Cranfield per the ghsastro.co.uk docs; helpers in `stretch.rs`, design choices)
- Live plot (160 px): the GHS curve (`ghs_curve_points`, 256 points) over the image histogram (√ height), with LP, SP and HP markers that drag on the plot.
- Presets (`ghs_preset`, SP from the luminance background median, σ = 1.4826 MAD): Initial (ln(D+1) 3, b 6, SP = bg, HP 0.95), Gentle (1, b 2, SP = bg), Boost faint (1.5, b 10, SP = bg + 1σ).
- "Pick SP on image": one click on the preview sets SP to the 5×5 luminance median there.
- Colour: Per channel (`Op::Ghs`) or Luminance (`Op::GhsLuminance`, `ghs_luminance`): Y = channel mean, RGB × GHS(Y)/Y, then the whole image is divided by its max if anything exceeds 1 (the ArcsinhStretch pattern). It keeps colour ratios, including a linear sky's tint, so use it after Neutral sky.
- "Apply and continue" applies, logs the pass's parameters ("GHS pass: …") and resets the stretch amount to 0 for the next pass.

## Narrowband and channel tools (`src/narrowband.rs`)
Sources: the LinearFit, ChannelExtraction, ChannelCombination and LRGBCombination docs, the CorrectMagentaStars script's public documentation (not its source), parameter names and defaults from `research/oracle/process-parameters.md`, and black-box runs of PixInsight 1.9.6 (`research/oracle/narrowband.md`, harness `tools/narrowband.py`, parity test `tests/oracle_narrowband.rs`). No source of CorrectMagentaStars, NarrowbandNormalization or the Foraxx scripts was opened. GUI: Colour step ("Combine filter masters" mode pills, "Match channel levels", "Balance narrowband palette") and Finish step ("Fix magenta stars"; "Extract channels" under PixelMath → Advanced).

**LinearFit** (`linear_fit`; card "Match channel levels", primary "Match levels")
- Fit reference ≈ A + B·target per channel by least absolute deviation (the "medfit" robust line of Press et al., *Numerical Recipes* §15.7); out = A + B·target clipped to [0,1]. [oracle: A and B to ≤ 1e-8; pixels ≤ 6e-8 at the default reject range]
- Sample: pixels with lo < v ≤ hi in **both** images; defaults lo 0, hi 0.92. [oracle] When the reject window cuts through the data (rejectLow 0.2 or rejectHigh 0.3), the slope differs by ~1e-4 and pixels by ≤ 1.3e-4 (unresolved, time-boxed).
- A mono reference serves every channel of an RGB target. (design choice: PixInsight refuses that combination)
- GUI: the reference is one channel of the open RGB image, by default the one with the brightest median (design choice). The card is shown for RGB images and disabled once stretched, with the hint "Linear data only: undo the stretch or use White balance". `Op::LinearFit` is `linear_only`.

**Palettes** (`Palette::exprs`; PixelMath over operands Ha, OIII, SII)
- SHO: R = SII, G = Ha, B = OIII (the "Hubble palette" of the 1995 HST WFPC2 Eagle Nebula image).
- HOO: R = Ha, G = OIII, B = OIII. HSO: R = Ha, G = SII, B = OIII. (common bicolour/tricolour mappings; design choice of which to offer)
- Foraxx (community "dynamic narrowband combination", telescope.live; design choice): HOO R = Ha, G = ((OIII·Ha)^~(OIII·Ha))·Ha + ~((OIII·Ha)^~(OIII·Ha))·OIII, B = OIII; SHO R = (OIII^~OIII)·SII + ~(OIII^~OIII)·Ha, the same G, B = OIII. These expect stretched inputs.

**Narrowband combine** (`narrowband_combine`; Combine card, mode "Narrowband", primary "Combine")
- Inputs are **linear** mono masters of one size, loaded from files only, never the open image. A master marked display-referred (ASDISPLY 'T', e.g. an 8-bit raster) is refused (design choice).
- OIII and SII are star-aligned to Ha with `color::align_to`, as channel combination does. (design choice)
- Static palettes: OIII and SII are LinearFit to Ha first (default on; Advanced checkbox). Foraxx: each aligned channel gets its own screen auto-stretch (background 0.25) before the expression, and the result opens as "Stretched". (design choice)
- The result is cropped with the geometry auto-crop, edge-connected rule, 2 px inset, as `color::combine` (design choice; the edge-connected rule keeps LinearFit's clamped zeros inside the frame from splitting the crop). The bounds are measured on the aligned **linear** channels, before LinearFit and the Foraxx stretch, so the Foraxx crop equals the static palettes'. Interior holes become 0. M101 stand-ins (Ha, Blue as OIII): HOO and Foraxx HOO both keep 4583×3477 at (68, 39).
- The result carries a private ASPALETT load marker, consumed on load, that shows the "Balance narrowband palette" card. It never reaches a saved file.
- GUI: the palette pills are SHO, HOO and Foraxx (the SHO form when an SII master is set, else HOO); HSO is under Advanced. "Pick masters…" sorts OIII, SII and L files by FILTER keyword or name.

**Balance narrowband palette** (`nb_normalize`; primary "Balance") — **DarkField's own design** (user ruling; NarrowbandNormalization is third-party with no published algorithm and was not run)
- Each channel's background (median) moves to the common black point min(medians); the OIII- and SII-dominated output channels' signal above background is scaled by the oxygen and sulphur boosts; optional SCNR average-neutral; a highlight knee t + (v − t)/(1 + k(v − t)/(1 − t)) with t 0.8, k = 4·reduction; brightness MTF(1 − brightness). Clipped to [0,1].
- Beginner control: oxygen boost (0.5–3). Shown only for an image that came from narrowband combine.

**LRGBCombination** (`lrgb_combine`, `lrgb_from_masters`; mode "LRGB", primary "Combine LRGB")
- [oracle, ≤ 9e-7 on synthetic charts] R, G, B weights divided by the smallest, each weighted channel clipped at 1, giving a\*, b\*; lightness l = w_L·L + (1 − w_L)·L\*₀/100, then l′ = MTF(mL, l); saturation c = 0.002154066·c\*, c′ = (1 − l′)·c + l′·MTF(mc, c), a\*b\* scaled by c′/c; back to RGB with L\* = 100·l′, clipped.
- Chroma noise reduction: starlet ([1,2,1]/4 à trous) of a\* and b\*, removing the first n − p of n layers. [oracle for p = 0; with p > 0 it differs by up to 3.6e-2 on one star field, unresolved]
- `lrgb_from_masters` (design choice): star-registers L to the RGB (Similarity) and resamples it into the RGB frame (Lanczos-3), so a full-size L master works with an RGB that channel combination already cropped; crops both to the area they cover, with bounds measured on linear planes only (L alone when the RGB is already stretched, because a stretch clips sky to 0, which reads as no-data); screen-stretches L (background 0.25) unless it is display-referred, and the RGB too (linked, 0.25) when it is linear, so both sit at similar brightness as the doc asks. The result is stretched (`Op::Lrgb` stretches). On the stretched M101 combine with a synthetic L: 171 stars matched, rms 0.41 px, crop 4620×3506 → 4617×3503.
- GUI: an L row plus R/G/B rows, or the open RGB image when one is open. Beginner toggle "Reduce colour noise", default on (4 layers removed, 2 protected; design choice). Weights, midtones, clip highlights and NR layers under Advanced.

**CorrectMagentaStars** (`correct_magenta_stars`; Finish card "Fix magenta stars") — **not oracle-tested** (it is a script; running it headless needs its source, which was not opened)
- G′ = G + a·max(0, N − G) with N the neutral target from R and B (Average, Maximum or Minimum), a = Amount · auto-mask · active mask; optional restore of the original L\*. (doc formula)
- Auto-mask constants are design choices: pre-blur σ 2 px, relative green-deficit smoothstep 0.15–0.35, intensity gate 0.02–0.08, Gaussian feather σ 2 px. On linear data the mask is measured on an auto-stretched copy (the GUI passes whether the image is stretched instead of the script's FWHM test).
- GUI defaults: **Amount 0.8, neutral Average** (doc; ledger ruling). Maximum/1 turned the white-balanced M101 sky green (R/G/B medians 0.132/0.108/0.120 → 0.113/0.117/0.101); Average/0.8 gave 0.127/0.110/0.115. Maximum stays under Advanced for stubborn SHO halos. Preserve lightness and auto-mask on. "Show auto-mask" puts the mask in the mask slot. The active mask is applied by the usual `maskable` blend, not by the engine's mask argument, so it is never applied twice.

**ChannelExtraction** (`extract_channels`; PixelMath → Advanced → "Extract channels")
- RGB, CIE XYZ, L\*a\*b\*, L\*c\*h\*, HSV and HSI, one mono image per component with the doc's id suffix. [oracle: ≤ 5.4e-7] Normalisations: XYZ relative to the working-space white; L\*/100; a\* → 0.5 + 0.00116·a\*; b\* → 0.5 + 0.0029·b\*; c\* → 0.002154066·c\*; h\* and H = angle/360°. Exact greys get h\* 0 (PixInsight: 0.4394, a rounding residue).
- GUI: writes `<name>_R.xisf` … into a picked folder on a worker; the files can be added back as PixelMath operands. Not an edit, so no `Op`.

**Not done:** byte-exact NarrowbandNormalization, NBRGBCombination, OSC dual-band extraction, LinearFit's divergence when the reject window cuts through the data, LRGB chroma NR with protected layers on star fields.

## Geometry (`src/geometry.rs`, `src/interp.rs`)
Sources: PixInsight "Interpolation Algorithms" doc (§3–§8, equations read from its figures) and the Rotation, FastRotation,
Resample, IntegerResample and DynamicCrop tool docs; [oracle] = PixInsight 1.9.6 run headless on synthetic inputs
(`tests/oracle_geometry.rs`, `research/oracle/geometry.md`).

**Common rules**
- Pixel centres sit at integer coordinates; the image centre is ((W−1)/2, (H−1)/2) [oracle U4].
- A source point is sampled iff 0 ≤ x < W and 0 ≤ y < H; outside it gets the fill (black in the GUI) [oracle U4]. Neighbours past
  the edge follow the doc's border rules (§5.1): bicubic mirrors with repetition horizontally and replicates vertically [oracle, bit-exact on edge pixels].
- Interpolating ops refuse a CFA mosaic ("debayer first") and clip results to [0,1] (doc §5.3). Fast rotations and crops are lossless and allowed on mosaics.
- Every geometry op strips the WCS and SIP keywords and never edits CRPIX (RECONCILE row 45, design choice until plate solving lands).
  Each op exposes its OLD→NEW `*_transform` so astrometry can re-derive them later.
- GUI (design choice): a geometry op is never blended through the active mask, and it clears the mask and selections even when the
  size is unchanged (180°, mirrors), since they no longer line up.

**Interpolation** (`interp.rs`; doc + [oracle])
- Separable kernels, rows first: nearest, bilinear, bicubic spline (Keys a = −½), bicubic B-spline, Lanczos-3 and -4,
  Mitchell–Netravali (B = C = ⅓), Catmull-Rom, cubic B-spline filter, cardinal quintic B-spline (doc equations).
- Lanczos weights are moment-corrected (eqn_0021: Σw = 1, Σw·(k − d) = 0) [oracle exact].
- Clamping, threshold c (default 0.3): the Keys clamp (eqn_0087) applies per 1-D pass; the Lanczos clamp (eqn_0093) applies once to
  the full 2-D sum split by sign [oracle: per-pass differed by up to 1.3e-2, the 2-D rule is exact].
- Scaled cubic filters (eqn_0068) use (2r+1)² taps around the nearest pixel, s = 2/(r + ½), per-axis normalisation, with
  r = max(2, ⌊σ·f⌋) from eq. 16 (σ = smoothness, default 1.5; f = reduction factor), for Auto and explicit MN/CR/CBF alike [oracle exact].
- **Auto** (doc §8.1, [oracle U1]): Mitchell–Netravali when shrinking with r > 2, otherwise bicubic spline, rotations included
  (the Rotation and DynamicCrop pages that say Lanczos-3 are outdated: Auto is bit-identical to bicubic spline in 1.9.6).
- **Gamma** (optional): interpolate in linear light via the sRGB transfer function [oracle, bit-exact; a 2.2 power was off by 6e-3].
  GUI default (design choice): on when the image is stretched (the Rotation doc asks for it on non-linear data), off for linear data.
- **Quintic B-spline** (doc): prefilter with Unser's poles, gain 120, mirrored initial conditions [oracle exact without clamp].
  Its clamp (floor m − c(M − m) and the eqn_0104 ceiling) was time-boxed and **differs from PixInsight by up to 7e-3**
  (6.85e-3 at c = 1, 3.55e-3 at c = 0.3 on stars ×2); the doc paraphrases the second-difference terms (design choice, documented gap).

**FastRotation** (doc, [oracle F1 exact]): 90° CW (the left side becomes the top), 90° CCW, 180°, horizontal and vertical mirror.
Lossless; dimensions swap for 90°; a CFA pattern is re-anchored (and transposed).

**Rotation** (doc, [oracle G2 exact])
- About the image centre; a positive angle turns counter-clockwise on screen; "Clockwise" negates it (PixInsight has no such flag).
- The canvas grows: W′ = round((W−1)|cos θ| + (H−1)|sin θ|) + 1, and H′ likewise [oracle U2, 8/8 sizes].
- Exact multiples of 90° go through FastRotation (optimizeFast, on in the GUI). Source coordinates within 1e-9 of the grid are
  snapped, so the slow path equals the fast one (design choice; PixInsight fills half of column 0 at 90° with optimizeFast off).

**Resample** (doc, [oracle R1–R5 exact])
- Output size round(W·k) × round(H·k), at least 1 px [oracle U5]; or absolute pixels with the other side from the aspect ratio; or a total area.
- Mapping from pixel 0: X = u·W/W′ [oracle U4], so enlarging replicates the last columns (not pixel-area aligned).
- GUI (design choice): percent (default 50 %) up front; long edge in pixels under Advanced.

**IntegerResample** (doc, [oracle I1 exact])
- Factor −n bins n×n blocks (⌊W/n⌋ × ⌊H/n⌋; partial edge blocks dropped) by average, median, maximum or minimum; +n replicates pixels.
- The median of an even count is the mean of the two middle values [oracle U6]. NaN is ignored inside a block, an all-NaN block
  stays NaN (design choice). Optional gamma (sRGB) binning. Replication scales a CFA pattern.

**DynamicCrop** (doc, [oracle D1–D3 exact]; engine only, no GUI yet)
- PixInsight's centre and size are fractions of the image; DarkField's `CropBox` holds absolute pixels (cx = centerX·W).
- Output round(w·scale_x) × round(h·scale_y); out(u, v) samples centre + R(θ)ᵀ·((u − W′/2)/sx, (v − H′/2)/sy) (note W′/2) [oracle U7].
- Unrotated and unscaled: the top-left cx − w/2 is floored and pixels are copied losslessly [oracle D1]. Area outside the image gets the fill [oracle D3].

**Auto-crop** (design choice, `auto_crop_bounds`)
- No-data = per channel `deconv::nodata_mask` (NaN, ≤ 0, or the most common positive edge value spread over a constant region,
  as integration fill leaves).
- The largest axis-aligned rectangle free of it in every channel (maximal-rectangle histogram method, O(W·H); proven against brute force),
  shrunk by 2 px on each side that doesn't touch the image edge to drop the partial-coverage ramp. None when there is no no-data.
- Every no-data pixel counts, unless that keeps under 90 % of the area the edge-connected rule keeps (only no-data 4-connected
  to the image border; the whole frame when there is no edge no-data); then isolated interior no-data is ignored, and a frame
  with interior holes only is not cropped. Strict alone kept 59 % of two Rosette CR2 stack masters
  (interior zero pixels split it) against 91 %; edge-only alone left the Rosette Siril stack's dark bottom wedge in.
  Channel combination always uses the edge-connected rule.
- Rosette Siril stack: removes 5.88 % (3759×2546 at (149, 0)) in about 0.1 s, 0 no-data pixels inside. Known limit: a dim
  wedge (≈ 0.0008 against a sky of ≈ 0.008) and a cyan fringe on the right edge are not no-data under this rule, so a narrow
  strip of them stays visible; crop it by hand.
- GUI: linear data only (design choice). On stretched 8-bit images dark sky clips to exactly 0 and reads as no-data
  (RosetteNebulaPost.jpg would keep 0.24 %), so the button is disabled with a hint once the image is stretched. GUI: Prepare → "Crop the edges" → "Auto-crop stacking edges" (primary);
  "no ragged edges found" is logged when there is nothing to crop.

## Stacking

### Calibration
Sources: the official ImageCalibration and ImageIntegration reference docs. See `research/official-docs.md`.

**Pedestal**
- `PEDESTAL` is a keyword in 16-bit DN, divided by 65535 into DarkField's [0,1] range.
- It is read from FITS cards and XISF `FITSKeyword` elements, and written to XISF when non-zero.
- The input pedestal is subtracted from every frame (lights and calibration frames) as the very first step.

**Master bias and master dark**
- Combined per pixel with Winsorized sigma rejection. The algorithm comes from the ImageIntegration reference doc; the low 3 and high 3 limits come from the official calibration tutorial (`research/official-tutorials-and-releases.md`):
  1. Clamp the samples to m ± 1.5s.
  2. Re-estimate m as the median and s as 1.134 × stddev, until s changes by no more than 5·10⁻⁴.
  3. Reject samples outside [m − 3s, m + 3s], and repeat while samples are rejected and N > 3.
  4. Take the mean of the samples that remain.
- The master dark is built from darks after bias subtraction.
- **Design choices:**
  - Stacks of 3 or fewer frames fall back to the median.
  - The re-estimation loop stops after at most 50 passes.
  - If σ collapses to zero, any sample off the median is rejected.

**Master flat**
- Bias is subtracted from each flat.
- Each flat is then divided by its own median, per channel or per CFA filter colour, so that changes in panel brightness aren't rejected as outliers.
- The flats are combined with Winsorized rejection, and the result is normalised to mean 1 per channel or CFA colour.
- Dividing a light by this flat is therefore equivalent to the documented `light / flat × mean(flat)`.

**Dark scaling (optimisation)**
- Only the dark-current part is scaled, by a factor k that minimises noise in the calibrated light.
- This runs only when a master bias exists. Without one, the master dark still contains bias, so k is 1.
- The docs say only "relatively bright" dark pixels are used, so read noise in the masters doesn't dominate. Pixels below a median ± t·σ threshold are ignored. The docs give no default t.
- A checkbox in the Stacking window turns it off. The docs advise against dark scaling for sensors with amp glow.
- **Design choices** (the docs don't give the estimator):
  - Pixels used: those where the dark is above median + 3σ, i.e. warm and hot pixels.
  - Each is paired with its same-colour horizontal neighbour (stride 2 on a CFA mosaic), which cancels sky and object signal.
  - k minimises the RMS of the paired difference in (light − bias − k·dark). In closed form, k = ΣΔl·Δd / ΣΔd².
  - k is clamped to [0, 3], and falls back to 1 when fewer than 50 pixels are usable.
  - RMS is used instead of MAD because the hot-pixel residuals are exactly what must be minimised. A first version used a MAD-based search over all pixels and **under-estimated k (0.64 instead of 1.0)** on realistic data.
- k is logged for every light.

**Light calibration**
- `(L − pedestal − bias − k·dark) / flat`. Where the flat is ≤ 10⁻⁶, the result is NaN.

**Automatic output pedestal**
- Per the docs, this applies only when more than 0.0001 of the pixels are ≤ 0 after calibration.
- **Design choice** (the docs call it a "robust additive value" without giving the estimator):
  - The image is lifted by minus its 0.01 % quantile, rounded up to whole DN, plus 1 DN.
  - The `pedestal` field records the amount.
- The final stack keeps frame 0's pedestal, because integration normalises every frame to frame 0.

### Star detection
Runs on the channel-mean luminance:
- Threshold: background median + 5σ (MAD-based).
- Candidates are the local maxima in a 5×5 window.
- Each star's position is its intensity-weighted centroid over a 7×7 window, with the background subtracted.
- The brightest N are kept (N = registration `max_stars`, default 200, **design choice**; grading uses its own counts).

### Registration (`src/stack.rs` `register`, `warp`)
Pipeline per StarAlignment doc: star matching by triangle similarity, then RANSAC, then a least-squares model fit.
- **Model** (`RegParams.model`): Projective (doc default model) | Affine | Similarity | Rigid. Expert choice; default Projective (doc). Transform maps target → reference, 3×3 homogeneous, h₈ = 1.
- **Defaults**: ransac tolerance 1.9 px and max iterations 2000 (doc/[oracle] StarAlignment defaults); 200 stars (design choice; doc uses all triangles among the 200 brightest); Lanczos-3 (design choice).
- **Triangle matching** (doc: "initial matching by triangle similarity"; invariants from Groth 1986 / Valdes et al. 1995):
  - Design choice: each star forms triangles with pairs of its 8 nearest neighbours (local, like the doc's "nearest neighbours" trick for faint stars), so missing stars and partial overlap only lose local triangles.
  - Invariants: sides a ≥ b ≥ c → (b/a, c/a), scale- and rotation-invariant; vertices ordered by opposite side. Triangles with c ≤ 3 px, c/a ≤ 0.1, or near-isosceles (side ratios within the match tolerance) are dropped as ambiguous (design choice).
  - Match tolerance 0.01 in invariant space (design choice; doc's matcherTolerance default is 0.05 but its exact metric is undocumented).
  - Orientation must agree: mirror images are not physical, so reflections are never matched (design choice).
  - Each matched triangle pair votes for its 3 vertex pairs; putative correspondences are mutual-best vote pairs (design choice).
- **RANSAC** (doc: tolerance in px, early abort above 98 % inliers):
  - Minimal samples: 2 pairs (Rigid/Similarity), 3 (Affine), 4 (Projective) — the minimum each model needs (design choice). Inlier = residual < tolerance (doc).
  - Stops at max iterations, at > 98 % inliers (doc), or at the standard adaptive bound for 99.9 % confidence plus 50 (design choice). Fixed-seed RNG: results are reproducible.
  - Refit by least squares on all inliers (f64), re-collect one-to-one nearest-star inliers over the full lists, refit once more (design choice).
  - `rms` = RMS residual over the final inliers; `matches` = their count (design choice).
- **Fits** (design choice; standard published estimators): Rigid = 2D Kabsch; Similarity = Umeyama; Affine = linear least squares; Projective = DLT with Hartley normalisation (Hartley 1997).
  - Any fit with a reflection (local Jacobian det ≤ 0) or a horizon among the stars is rejected (design choice).
  - Projective falls back to Affine when there are fewer than 8 candidates, every projective RANSAC sample is degenerate, or the final fit is ill-conditioned (design choice).
- **Failure**: fewer than 6 final matches (4 if either list has < 10 stars) returns an error such as "only 3 stars matched — frame may be cloudy, trailed, or of a different field" (design choice).
- **Warp** (`warp`, `warp_with`, P08): inverse mapping through the transform (plus the distortion field when one was fitted), parallel over rows, on the shared interpolation layer (`src/interp.rs`, see "Geometry").
  - `stack::Interp` has 12 variants mapping 1:1 onto `interp::Algo`, including Lanczos-5 (registration only; doc §4.7). Default Lanczos-3. `warp_with(img, t, distortion, out_w, out_h, opts, interp)` sets an explicit output size.
  - Auto (doc §8.1): r = max(2, ⌈1.2·‖J‖/√2⌉) from the reference→target Jacobian at the output centre; r > 4 → cubic B-spline filter, r > 2 → Mitchell–Netravali, otherwise Lanczos-3.
  - Clamping threshold default 0.3 (doc); `RegParams.clamp = None` turns it off (doc: StarAlignment threshold 1 disables clamping). GUI: "limit ringing".
  - Range (design choice; doc §5.3 clips to the sample range): each channel is clipped to its source plane's finite [min, max], replacing the earlier 2×2 neighbour clamp.
  - Footprint (design choice): a registered pixel is NaN unless the kernel footprint lies fully inside the source and touches no NaN; integration skips NaN. Points behind the projective horizon are NaN.
- **Distortion correction** (`src/distortion.rs`, P08; GUI "correct lens distortion", off by default as in StarAlignment):
  - Model: the global transform plus a smoothing thin-plate spline of the residual displacements (doc: StarAlignment `rbfType` 0; Bookstein 1989). Smoothness λ is DarkField's own scale on coordinates normalised by the larger image side, default 0.005 (design choice).
  - Growth (doc `distortionMaxIterations` 20, `distortionMatcherExpansion`): predict every reference star, match mutual-nearest within tolerance × expansion, reject local outliers on residuals (radius 160 px, at least 4 neighbours, 5σ: design choices), thin to one pair per 16 px (cap 1500), refit; stop when the set repeats.
  - The field is stored on an 8 px reference grid and evaluated bicubically (< 0.01 px from direct evaluation); `Distortion::invert` uses 5 fixed-point iterations. Model file: a 46×46 lattice as the doc describes, in DarkField's own CSV format.
  - Measured: synthetic worst corner 1.35 → 0.10 px. On M101 the spline gives 0.651 px against 0.854 px projective at the corners (target 0.25 px not met; parked).
- **FFT registration** (`src/fftreg.rs`, FFTRegistration doc §1, P08): channel-mean feature image with normalised-convolution fill of zero regions, k = 5 defect clipping, difference of Gaussians; binned to ≥ 1024 px, asinh-compressed, apodised; Gaussian-weighted phase correlation (σ_ω 0.2, 0.25 log-polar) with a 3-point sub-pixel fit; Fourier–Mellin for rotation and scale (3 peaks and their 180° twins); full-resolution tile refinement (≤ 3 iterations, tiles with ≥ 75 % coverage and q ≥ 8, convergence 0.02 px).
  - Design choices: Fourier–Mellin on a ≤ 512 px working image; tiles resampled with Lanczos-3 (the doc says bicubic); unweighted least squares with a 3σ MAD clip in place of information-matrix weights and Chauvenet; own radix-2 FFT (no new dependency).
  - Batch: when star matching fails and `fft_fallback` is on (default; GUI "rescue frames without matched stars"), the frame is registered by FFT (Similarity) and logged; it is dropped only if both fail. Measured 0.13–0.29 px from the star solution (target 0.1 px; parked).
- **Deferred**: recursive splines and RBF types 1/2, feature-based registration, information-matrix weighting in the FFT refinement, mosaics and frame adaptation, a smarter "auto" star count (`max_stars = 0` means 200).
- **Quality evidence** [oracle]: `tests/oracle_registration.rs` registers 4 synthetic cases (shift+rotation, 180 deg flip, scale 1.02, keystone) with ours and PixInsight 1.9.6 StarAlignment. With the P08 warp our median centroid residual is at or below PixInsight's in every case (rotation 0.092 vs 0.103 px, flip 0.088 vs 0.093, scale 0.102 vs 0.103, keystone 0.121 vs 0.124) and our recovered transform is within 0.2 px of ground truth at the corners (an 8-parameter projective fit extrapolates noise to the corners; Similarity fits the same cases within 0.05 px, so pick it in Advanced for frames that only shift and rotate). See `research/oracle/registration.md`.

### Integration (official ImageIntegration doc + [oracle], `src/integrate.rs`)
Quick stack still uses the older additive median offset plus iterative 3σ (`stack::integrate`). The batch wizard and future tools use `integrate::integrate` / `integrate_stream`.

Order of operations for each pixel stack:
1. **Range rejection** on raw values: drop x ≤ low and x ≥ high. Range rejections count in the rejection maps [oracle].
2. **Normalisation**, relative to frame 0, per channel. Location is the median of the frame's non-zero samples [oracle]; an even-length median averages the middle pair.
   - None; additive x − m_k + m₀ [oracle exact]; multiplicative x·m₀/m_k [oracle exact].
   - Scale estimator (`ScaleEstimator`, default `Bwmv`; GUI "Scale estimator" for the scaling modes): two-sided biweight midvariance. σ_low and σ_high are √BWMV of the samples below and above the median, each mirrored about it (Beers et al. 1990, c = 9); the frame factor is f_k = ½(σ_low,0/σ_low,k + σ_high,0/σ_high,k) [oracle exact ≤ 1.5e-8]. `Mad` and `AvgDev` remain selectable.
   - Additive with scaling: (x − m_k)·f_k + m₀ [oracle]. Multiplicative with scaling: x·(m₀/m_k)·f_k [oracle].
3. **Rejection**, judged according to `reject_norm`: `None` (raw) and `EqualizeFluxes` (x·m₀/m_k) [oracle exact]; `Scale` = (x − m_k)·f_k + m₀ (design choice; differs from PixInsight's "scale + zero offset"); `Legacy` uses the `reject_normalized` bool. The output always combines the normalised values. Algorithms:
   - Min/max, percentile and sigma clipping are exact [oracle]. Sigma clipping (median centre, sample SD with N − 1) repeats while anything is rejected and N > 2 [oracle].
   - Winsorized sigma follows the FastIntegration doc pseudocode: t is Winsorized cumulatively; on the first outer pass only, samples beyond `winsorization_cutoff`·σ (default 5; GUI "Winsorization cutoff") become the median before the 1.5σ clamp; 1.134 correction, convergence 5e-4. Differs from PixInsight 1.9.6 near the boundary (16–18 of 3600 pixels in the oracle stack).
   - Linear fit follows the doc; differs from PixInsight 1.9.6. ESD is the textbook generalized ESD (Rosner 1983; 990 of 1000 pixels match PixInsight); `esd_low_relaxation` multiplies the low-side critical value (design choice).
   - Large-scale rejection (`large_scale`, per side (protected layers, growth); GUI "large-scale rejection (trails)", high side, default 2 layers / 2 px): each frame's rejection mask is smoothed to starlet scale L (B3 à trous); rejected pixels whose smoothed value is ≥ 1/3 are kept, dilated by the disc dx² + dy² ≤ g(g+1), and those samples are rejected [oracle exact at the oracle stack's setting; at L = 2–3, 8–24 of 12288 pixels differ at trail corners]. About 2× slower than plain rejection (budget was +30 %; parked).
   - Clip low and clip high switch each side off. With clip low off, PixInsight writes no low map [oracle].
4. **Combination**: weighted mean, median, minimum, maximum [oracle exact], or biweight location (GUI "biweight"): start at the median, iterate the mean of samples within cutoff·√BWMV of the centre (≤ 50 iterations, change < 1e-9); if more than max(guard_samples, ⌊guard·N⌋) samples lie outside, the plain mean (35 of 3600 pixels differ from PixInsight). If every sample is rejected, the output is the median of all normalised samples [oracle].
5. **Out-of-range output** (`out_of_range`; GUI Output tab "If values leave 0–1"):
   - `RescaleRobust`, "Keep background level", the **default** (design choice, user ruling): if fewer than 1e-4 of the pixels are out of range they are clamped; otherwise the low side adds a pedestal of −(0.01 % quantile), recorded in `stats.pedestal_added` and `image.pedestal`, and the high side divides by the max.
   - `RescaleMinMax`: PixInsight's default; the whole image is mapped from [min, max] to [0, 1] [oracle]. `Truncate`: clamp [oracle].
   - Rationale [oracle]: in PixInsight one normalisation-negative pixel moved a master's median from 0.00396 to 0.916. On M101, one dead pixel moves the MinMax master's median by 5.9e-2 and the Robust master's by 9e-10. `stats.rescale` reports the (lo, hi) mapped to [0, 1].
6. **Rejection maps**: per pixel, the number of frames rejected low or high divided by N [oracle].

**Streaming** (P09): `integrate_stream` reads each pixel stack from a `RowSource` one row strip at a time, with whole-frame statistics computed once per frame (`frame_stats_for`); results are identical to in-memory integration for any strip height (unit test). The batch writes each aligned frame to a raw f32 temp file and integrates in strips of about 256 MB / (N·w·ch·4) rows, so memory no longer grows with the frame count: 120 Rosette lights (3908×2602 RGB) peak at 3.8–4.0 GB, against about 14.6 GB with whole frames in RAM. `Plan::peak_bytes` budgets 34 frame-equivalents for the light phase (measured, design choice).

**FastIntegration**: groups larger than `RunOptions.fast_integration_above` (default 150, the WBPP 2.8 auto-threshold; GUI Output tab "fast integration above") are rejected in consecutive batches of 50 frames (`integrationBatchSize`, doc) and the survivors of all batches combined. Batches follow frame order (design choice). Within 1e-5 of full integration on clean data; mean difference 6e-6 on Rosette. Fast alignment is not implemented.

**Weights optimiser** (`src/weights_opt.rs`, WeightsOptimizer doc §2.2; engine only, no GUI yet): forward finite-difference gradient (step 0.01), normalised step with learning rate 0.5, clip to 0.005, normalise so the best weight is 1; halve the rate on no improvement (≤ 8 times); stop at |ΔC|/C < 1e-4 or 50 iterations; optional ROI. Objectives: SNR = s²/σ² (ImageWeighting doc §2.8), FWHM, or custom. Defaults are design choices.

Batch wizard: each light is divided by its transparency scale, then integrated with the chosen settings. Defaults: Winsorized 4/3 with cutoff 5, additive normalisation, BWMV scale, range-low at 0, rejection on normalised values, "Keep background level". Rejection maps can be written next to the master.

**Parity:** `tests/oracle_integration.rs` uses an 11-frame RGB stack with per-frame offsets and scales, planted outliers and a range-rejected pixel. 12 asserted cases (mean, median, sigma with additive and multiplicative normalisation, range, min/max with clip low off, percentile, BWMV additive and multiplicative scaling, minimum, maximum, truncate, flux-equalised rejection, large-scale at the tested setting) match PixInsight 1.9.6 within 1.2e-7 for the image and exactly for the rejection maps. Winsorized with cutoff and biweight are reported as differing.

**Not implemented:** adaptive normalisation and local normalisation inside ImageIntegration (DarkField normalises frames beforehand; see "Local normalisation"), PixInsight's weight modes (DarkField passes its own grading weights), averaged sigma, CCD noise model, RCR, drizzle data.

**Tests:**
- A strong plane with stars is flattened to within 0.003.
- A quadratic gradient with a blob covering about 15 % of the frame flattens while keeping the blob's height (0.0991 against a true 0.1).
- Divide mode removes vignetting.
- With RGB, per-channel levels are preserved.
- Edge cases: NaN regions, zero borders, protected regions, a tiny image (error) and a CFA mosaic (error).

## Drizzle integration (DrizzleIntegration doc + Fruchter & Hook 2002 + DrizzlePac Handbook + [oracle], `src/drizzle.rs`)
P06. GUI: Stack → Fine-tune → Output → "also make a drizzled master" (scale 1×/2×/3×, drop shrink, drop shape, fast). Off by default.
- **Model:** I = Σd′·a·w / Σa·w, with d′ = (d·pre_scale − off)·fac + add. The (off, fac, add) triple plays the role of the `.xdrz` location estimates, scale factors and reference location [oracle D2/D7: within 4.8e-5 and 5.6e-5; spec 1e-5 not met]. The output is flux-normalised (doc eq. 3); PixInsight 1.9.6's level was ours × shrink² in D3/D4.
- **Coordinates** [oracle D1 exact, 6e-8 with `useLUT` off]: input pixel (i, j) covers [i ± ½]×[j ± ½]; reference (u, v) maps to output (s(u + ½) − ½, s(v + ½) − ½). Output size ⌈sW⌉×⌈sH⌉; the ROI is in reference pixels.
- **Drop:** side `drop_shrink` input pixels (default 0.9). Kernels: Square (exact quadrilateral clipping, default), Circular (disc of radius ½·shrink), Gaussian / VarShape(k): V = exp(−d^k/(k·σ^k)) with V = 0.025 at the drop edge, scaled to the disc area. Non-square exact kernels use per-frame stencils at 1/16-px phases (design choice). Kernel residuals 0.7–1.5 % (doc tolerance 2 %).
- **Fast drizzle** (design choice, after DrizzlePac `turbo`; default on): an axis-aligned box of side shrink·s·√|det J|. Star aperture flux within 1 % of the exact square. PixInsight 1.9.6 has no fast mode; `useLUT` is its only approximation switch [oracle D5].
- **CFA drizzle:** each mosaic sample feeds only its own colour channel; on by default for colour-camera data (doc recommendation for OSC). Bayer drizzle produced no PixInsight output headless (D6 not run).
- **Output:** dry pixels are NaN. Weight map: W / max W per channel [oracle]. In the batch, the drizzled master gets the regular master's out-of-range mapping (`finish_mapped`, design choice: otherwise the Rosette drizzle background came out 5.5× the master's).
- **Keywords:** DRIZSCAL, DRIZSHRK, DRIZKERN, DRIZFAST, DRIZCFA, NCOMBINE, DRIZCOV, and DRIZRSCL when rescaled.
- **Rejection** (design choice, after DrizzlePac Handbook §4.2.7 `driz_cr`): against the master blotted to each input pixel, |d′ − m| > 1.2·deriv + k·noise with k = (4, 3) low/high; a second pass on neighbours of flagged pixels uses k·3/3.5 and 0.7·deriv. PixInsight instead uses ImageIntegration's stored rejection flags. On Rosette, drizzled star flux is 0.968× the master's with rejection (1.062× without); unresolved.
- **Batch:** CFA lights keep their pre-debayer mosaic (temp `tmp_cal*.cfa.xisf`) and are Bayer-drizzled; each frame uses its registration transform and distortion, integration weight, 1/transparency and normalisation triple (`integrate::normalization_from_stats`, the same statistics the streamed integration uses). Frames are streamed one at a time. With local normalisation on, drizzle uses the global triple and rejection is off (both logged). Writes `MasterLight_<key>_drizzle<s>x.xisf` and `…_weights.xisf`. The log adds a FWHM < 2.5 px recommendation (doc), the dither spread and a warning under 1 px. Superpixel debayer with drizzle is refused. The memory guard adds `Plan::drizzle_bytes`; resume journals the drizzle outputs.
- **Determinism:** bitwise identical for any thread count.
- **Measured:** Rosette 2× (shrink 0.7): 7816×5204, coverage 0.986, FWHM/2 = 3.53 vs 3.81 px for the master, 0.22 s per frame, 5.42 GB peak. Rosette CFA 1× (40 lights): coverage 0.997, FWHM 3.89 vs 3.81. M101 R mono 1×: coverage 1.000, noise 1.45e-4 vs 1.92e-4. Rosette's 120 lights drift about 3.8 px per frame (spread 33 px) rather than being dithered, but cover every sub-pixel phase.

## Local normalisation (LocalNormalization doc eq. 4 + design choices, `src/localnorm.rs`)
The formula is I' = (I − l_t(x,y))/k + l_r(x,y) (doc eq. 4, with the doc's scale factor written as 1/k). l_t and l_r are smooth background models of the target and the reference; k is the target's star flux relative to the reference.

How it works:
- **k:** the median ratio of matched star fluxes (`grade::flux_scale`, the same measurement as transparency). "No scale component" sets k = 1.
- **Background model** (design choice; the doc names parameters but not the estimator):
  1. Median-filter with the hot-pixel radius (doc default 2).
  2. Exclude pixels at or below the low clip and at or above the high clip (doc defaults 0 and 0.85).
  3. Take a first-pass model and the noise σ (1.4826·MAD of the residual).
  4. Exclude pixels more than T_t·σ_t above the target model or T_r·σ_r above the reference model (doc eq. 17–20 thresholds 3.2 and 3). Unlike the doc's one-sided rules, a structure in either frame is excluded from both models, so they come from the same pixels.
  5. Take the median per cell of about `scale` px (the doc's allowed scales are 32–8192, default 1024). Cells with fewer than 16 usable pixels take their neighbours' median.
  6. Interpolate bilinearly between cell centres, extrapolating linearly beyond the outer centres.
- **Batch:** optional. Each aligned light, except the reference, is normalised to the reference instead of being divided by its transparency. If there are too few stars for k, it falls back to the transparency scale and logs that.

**Comparison with PixInsight 1.9.6** (`tests/oracle_localnorm.rs`, ignored by default): a quality comparison, not pixel parity. There are two 512×384 targets with different gradients and transparencies 0.7 and 1.2, at scale 128. The measure is the RMS of 16×16 star-free patch medians minus the reference:

| Target | Before | PixInsight | DarkField |
|---|---|---|---|
| t1 | 0.061 | 0.0032 | 0.0004 |
| t2 | 0.0135 | 0.0010 | 0.0007 |

Star flux ratios after normalisation are within 0.3 % of 1. PixInsight's RelativeScaleFactors (1.427 and 0.833) agree with DarkField's 1/k (1.439 and 0.835). These gradients are smooth and favour a grid model; real data with nebulae has not been compared.

**Not implemented:** .xnml files, the multiscale scale-evaluation method, local scale corrections, global location normalisation, PixInsight's `backgroundSamplingDelta` and `modelScalingFactor`, and the noise-reduction filter.

## Noise reduction (MultiscaleLinearTransform doc + [oracle], `src/denoise.rs`)
The scope is MultiscaleLinearTransform with the **starlet** algorithm, the default linear-interpolation scaling function and the dyadic scale sequence. Experiments are in `research/oracle/denoise.md`; the parity test is `tests/oracle_denoise.rs`.

**Decomposition**
- Starlet / à trous transform (doc §1, §2.1). c₀ = image, c_{j+1} = c_j ⊛ k_j, detail layer w_j = c_j − c_{j+1}, residual = c_n. The layers plus the residual sum exactly to the input. [oracle, ≤ 6e-8]
- k_j is the separable kernel [1/4, 1/2, 1/4] with holes 2^j (scales 1, 2, 4, 8…). Doc §2.2; kernel values from the PJSR `scalingFunctionData` default. [oracle, exact]
- Borders are half-sample symmetric: index −1 reads 0, and w reads w−1. [oracle] The other rules diverge with all four detail layers disabled: whole-sample mirror by 3.4e-3, clamp by 1.2e-2, wrap by 6.9e-2.
- NaN pixels carry no weight in the convolutions (design choice), so no-data never spreads past the kernel footprint. A NaN input pixel stays NaN.

**Reconstruction:** out = [residual if enabled] + Σ over enabled layers of weight(b_j) · w′_j.
- weight(b) = 1 + 10b for b ≥ 0, and 1/(1 − 10b) for b < 0. [oracle, exact for b = −0.05…1 on detail and residual layers] The doc §2.3 only says "multiplicative".
- A disabled layer is dropped (doc §2.2). NR on a disabled layer has no effect. [oracle]

**Noise reduction per layer** (doc §2.4). Repeated `iterations` times:
1. σ = the noise of the current layer coefficients: k-sigma clipping about zero, k = 3, using the sample σ (n − 1). Clipping keeps |w| < 3σ and stops when σ changes by ≤ 1 %, after at most 10 estimates. [oracle] on noise-dominated layers 1–4. On structured layers it differs from PixInsight 1.9.6; see Parity.
2. Soft threshold: w ← w − amount · clamp(w, −Tσ, Tσ), with T = threshold. Coefficients below the threshold are multiplied by (1 − amount); larger ones are shifted toward zero by amount · Tσ. [oracle, exact]
- σ is re-estimated on the already-thresholded layer each iteration. [oracle] The 10-estimate cap matters here: the second estimate does not converge.
- NR runs before the bias weight. [oracle: bias 0.1 + NR equals NR then × 2, to 1.6e-7]
- `scalingFunctionNoiseSigma` has no effect on per-layer NR. [oracle] It is for k-sigma thresholding, which is deferred.
- The threshold is in units of the layer's own k-sigma σ, **not** the MAD units that the MultiscaleMedianTransform doc names for MMT. [oracle]

**Linear mask** (doc §2.5). Computed per channel from the input:
1. A = min(1, amp · (I − min) / (max − min)).
2. Gaussian blur with σ = smoothness, radius ⌈3σ⌉, half-sample symmetric borders; 0 means no blur.
3. lo = median(A) − 1.4826 · MAD(A), with the median taken as the average of the two middle values for even n.
4. M = clamp((A − lo) / (max(A) − lo), 0, 1), with max(A) the maximum of the blurred A, or all ones when lo ≥ max(A). [oracle, P07a: the upper end is the blurred maximum, not 1; this only differs when smoothness > 0 and the blurred mask never reaches 1. Shared with MMT.]
5. Inverted (the default) uses 1 − M.
- [oracle: the `linearMaskPreview` output matches to 1e-6 for amp 1, 2, 4, 8 and 100, and smoothness 0, 1 and 2.5]
- The mask scales only the NR change: out = full + (M − 1) · Σ weight · (w′ − w). Bias and disabled layers are **not** masked. [oracle]

**Range and colour**
- The output is clamped to [0, 1]. The input is not clipped: an in-memory image with values below 0 is processed as-is, then the result is clamped. [oracle]
- PixInsight clips values to [0, 1] when it loads XISF files with `bounds="0:1"`. DarkField's loader does not.
- RGB: every channel is processed independently. PixInsight's default (`toLuminance` and `toChrominance` both true) gives bit-identical results to running each channel as mono. [oracle] The Luminance-only and no-target modes differ and are not implemented.

**Parameter ranges** ([oracle], the values PixInsight 1.9.6's PJSR accepts; `apply` returns Err outside them or for NaN/∞):
- bias −1…15, threshold 0…40 (PixInsight rejects 50), amount 0…1, iterations 1…64
- mask amplification 1…1000, smoothness 0…10 (PixInsight rejects 20)
- 1–16 layers; an empty image is an error

**Beginner preset** (design choice): `Params::preset(s)`, with s from 0 to 1.
- Four layers, with thresholds [3, 2, 1, 0.5] σ, amount s, 1 iteration, no mask. Strength is the share of sub-threshold grain removed. Scaling the thresholds instead removed about 98 % of the grain at s = 0.5 and looked plastic.
- The GUI's "Protect bright areas" linear mask is off by default: at PixInsight's default amplification of 100, a background above about 1 % of full range saturates the mask, and the sky gets no noise reduction at all.
- s = 0 is the identity. s = 0.5 cuts flat-field noise σ by ≥ 30 % and keeps a Gaussian star's peak within 10 % (unit tests).

**Parity with PixInsight 1.9.6** (`oracle_denoise_parity`, 23 cases, 128×96):
- Max |Δ| ≤ 2.3e-6 for decomposition, bias, NR (t = 0.5…3, amount 0.5, 2 iterations, layers 1–4 on pure noise), linear mask, mask + bias + NR, RGB and out-of-range input.
- **Divergence:** σ on structure-rich layers, which contain real signal and not only noise. Single-layer NR at T = 1 on the blob image gives:

  | layer | max pixel difference |
  |---|---|
  | 1 | 1.5e-7 (at T = 2) |
  | 2 | 5.7e-6 |
  | 3 | 6.7e-5 |
  | 4 | 9.9e-4 |

  `preset(0.5)` gives 5.8e-4. On layer 2, PixInsight's σ lies strictly between consecutive estimates of every tried variant (clip centre zero, mean or median; n vs n−1; < vs ≤; tolerance 0.1 %–1 %). No stopping rule reproduces it, so the clipping step itself differs, not the stopping point. The cause was not found within the time-box.

**Deferred** (not implemented):
- MultiscaleMedianTransform and the median-wavelet transform
- (Multiscale)TGVDenoise
- k-sigma noise thresholding (doc §2.6) and the multiresolution support
- deringing (§2.7)
- the large-scale transfer function (§2.8)
- dynamic range extension (§2.9)
- the Luminance / Chrominance target modes (§2.10)
- layer preview (§2.11)
- the "Multiscale linear transform" Gaussian-filter algorithm
- other scaling functions (B3 spline, Gaussian, small-scale)
- the linear scale sequence and `scaleDelta`
- bias on the residual layer: PixInsight supports it, but the frozen API has no field for it
- more than 16 layers

## Median noise reduction (MultiscaleMedianTransform doc + [oracle], `denoise::apply_mmt`)
GUI: Finish → Reduce noise → "Median", one Strength slider (`MmtParams::preset`). P07a; parity test `tests/oracle_mmt.rs` (39 live cases), notes `research/oracle/mmt.md`.
- **Scales:** layer j at 2^j (dyadic), or (j+1)·Δ when `scale_delta` = Δ > 0 [oracle].
- **Smoothing step:** the mean of the medians over the discs x² + y² ≤ s² and x² + y² ≤ s² + s, with half-sample symmetric borders [oracle, exact ≤ 1.3e-7 for s ≤ 4]. PixInsight's larger "multiway" elements differ by about 1e-2 at s ≥ 5, so the same disc pair is a design choice there. Medians for s > 4 use a sliding histogram over 4096 equal-population bins (design choice).
- **Median-wavelet transform** [oracle]: d = c − medstep_s(c). Coefficients with |d| > k·1.4826·MAD(d) stay in the layer; the remainder is smoothed by a separable Gaussian of radius s with weights 0.01^((x/s)²).
- **Noise reduction** [oracle]: a hard threshold. Coefficients with |w| < t·1.4826·MAD(w) are multiplied by (1 − amount) (doc: "MAD units"). This differs from MLT's soft k-sigma threshold.
- **Bias** and the residual weight: 1 + 10b, or 1/(1 − 10b) [oracle].
- **Adaptive LANR** (design choice; PixInsight's rule not recovered, 3–8e-2 off): coefficients above the threshold whose 3×3 median |w| is below adaptive·σ are attenuated like noise.
- **Linear mask:** shared with MLT (see "Noise reduction").
- **Dynamic range extension** [oracle]: lo = min(0, max(min, −low)), hi = max(1, min(max, 1 + high)), out = clamp((v − lo)/(hi − lo)), extremes over all channels. Channels are processed independently [oracle].
- **`preset(s)`** (design choice): thresholds 3/2/1/0.5 on layers 1–4, amount = s. Residual bias and `preset(0.5)` match PixInsight within 2.5e-4 and 2.8e-4.
- **`median_transform`** is also available to the Smart stretch (MAS) contrast recovery.
- Measured: M101 (4627×3511 RGB) 4 median layers 5.0 s, median-wavelet 6.2 s. Rosette `preset(0.5)` on stretched data: background σ −16 %.

## TGV noise reduction (MultiscaleTGVDenoise doc + [oracle] calibration, `src/tgv.rs`)
GUI: Finish → Reduce noise → "TGV": Strength (capped at 0.75, see below) and Colour noise up front; Smoothness, Scales, Amount, deep-sky mode and pit fill under Advanced. P07a; tests `tests/oracle_tgv.rs`, notes `research/oracle/tgv.md`. This is a quality comparison with PixInsight, not bit parity.
- **Model** (doc): second-order total generalized variation in noise units, min α₁‖∇u − w‖₁ + α₀‖ℰw‖₁ + ½Σ wt·(u − f)².
- **Solver** (design choices): Chambolle–Pock, accelerated with γ = the minimum fidelity weight; steps 0.99/‖K‖ with ‖K‖² from 40 power iterations; forward differences with Neumann boundaries; channels coupled inside both norms. Stops when the RMS change per iteration < 2e-5 (checked every 10 iterations), within 0.008σ RMS of the doc's "≈ 1/100 σ".
- **Strength:** α₁ = 0.68·4^(2s − 1). The 0.68 is calibrated to PixInsight's single-scale flat-field reduction [oracle]; the ¼×…4× span is doc. **Smoothness:** α₀/α₁ = 0.5·16^smoothness (doc).
  - At strength 1 ours reduces noise about 3× more than PixInsight (σ ratio 48.8 vs 16.35), so the GUI caps Strength at 0.75 (design choice). Other settings land within −4 % to +15 % of PixInsight's noise reduction.
- **Noise model** (design choices): 16×16 blocks; white variance = (1.4826·MAD of the 4-neighbour Laplacian)²/20; isotonic fit of variance against level; σ = √(median block variance) in deep-sky mode, or the high-pass-energy-weighted median in general mode, floored at the quantisation variance; correlation = √(pixel variance / white variance) over the flattest quarter of blocks, clamped to [1, 4]; fidelity weight = 1/(relative variance at the pixel's level), clamped to [¼, 4].
- **Colour** (design choice): orthonormal opponent space L = (R+G+B)/√3, C1 = (R−G)/√2, C2 = (R+G−2B)/√6. Chroma is scaled by 0.5·64^(1 − 2c) before solving ([oracle]-calibrated: c = 0 leaves colour nearly unsmoothed).
- **Multiscale:** factors 1, 2, 3, 4, 6, 8, 10, 12, a scale used only if the reduced image is at least 96 px (doc). Each coarse pass bins the current solution and solves at 0.5·α ([oracle]-calibrated) in the binned input's noise units; the correction is centred on its local mean over star-free bins (doc), upsampled bilinearly and not applied on the star mask (doc).
- **Deep-sky mode** (doc; thresholds are design choices): dead pixels (below both 3×3 and 11×11 medians by > 5σ in a flat neighbourhood) are replaced by the 11×11 median; pit fill raises a pixel more than 0.3σ below the 10 %-trimmed mean of a ⌈1.5·FWHM⌉ square, fully on sky and by at most 0.5σ on stars. General mode skips dead pixels, pit fill, star exclusion and the support mask.
- **Tiles** (doc): 128×128 with a 16 px margin, raised-cosine blending (design choice), solved in parallel. Seams are 2.9e-2σ against a single solve.
- **Significance support** (off by default, as in PixInsight): threshold 10^(2t)σ, full protection at threshold × 10^(0.301 + 3.398·range) (doc), logarithmic ramp between.
- **Amount** is mixed in the original domain (doc). Not implemented: point sources and the brightness mask.
- Measured: Rosette `result.fit` (3908×2602 RGB), defaults: 22.6 s, background σ −55 %, mottle −13 %, median FWHM unchanged, faintest-200-star peak retention 0.77. M101 (4627×3511 RGB): 31.6 s at 2 scales (budget 25 s), 43.4 s at 8 scales (budget 40 s); parked until SIMD/GPU work.

## MURE noise reduction (MureDenoise doc + Luisier, Vonesch, Blu & Unser 2010, `src/mure.rs`)
P07b. GUI: Finish → Reduce noise → "MURE" (mono linear images): Gain, Read noise, Frames combined, and a "Read from the image header" link (EGAIN / ADC step, NCOMBINE); REGINTRP is read from the image itself. No PixInsight oracle (the tools are dialog scripts with no headless route); known-truth tests stand in.
- **Hypothesis** (doc): y ~ νP(αηx/ν)/(αη) + N(δ, νσ²/η). The image is mapped to counts z = (y − δ)αη/ν with Gaussian variance g² = α²ησ²/ν.
- **Transform:** unnormalised 2-D Haar (s = a+b+c+d, three difference bands) (doc: Luisier et al. §2.2). Coarsest band ≥ 8 px, at most 7 levels, mirror-padded to a multiple of 2^levels (design choice).
- **LET per subband** (doc eq. 9–10): θ = Σaₖθₖ with θ₁ = d, θ₂ = d(1 − exp(−d²/2T²)), T² = 6(|s| + v) (the "+v" is a design choice), θ₃ = d̃ = s₋₁ − s₊₁. Optional classifier (doc eq. 11) w = exp(−p²/(12(|s| + v))), p the 7×7 Gaussian mean of |d̃| without the taps containing the coefficient's own s (design choice; including them biased the risk −65 %).
- **Weights** solve Ma = c (PURE, doc eq. 4/8 for the Poisson part; the Gaussian Stein term is a design choice, Monte Carlo verified). The lowpass is kept.
- **Registration correlation** (doc §1.2, Fig. 1): C(κ) = (1 + (η − 1)S(κ, ι))/η, S the block-sum variance ratio of resampled white noise, level-j coefficients scaled by 1/C(j − 1). S is measured at run time (stratified Monte Carlo for κ ≤ 4, extrapolated beyond; design choice) and matches the doc figure (bilinear 0.440/0.692 vs 0.44/0.70).
- **Cycle spins** average 2-D shifts (0,0), (1,0), (0,1), (1,1), (2,2), … (averaging doc; shifts design choice). Default 8.
- **Flat compensation** (doc): multiply by the σ 16 px smoothed, mean-1 flat, denoise, divide. Method noise = SD(input − output) in DN (doc), logged.
- **Gain units** (design choice): gain in 16-bit DN = EGAIN / ADC step, the step being the largest of 16, 8, 4, 2 that divides every raw DN (a 12-bit camera stores values ×16). On M101 with EGAIN as is, the noise model drifts 10 % with brightness; with EGAIN/16 it tracks within 5 %. Stacked masters carry no EGAIN, so the gain comes from a raw light.
- **Rejected inputs** (doc): mono only, ≥ 256 px, no NaN (crop stacking borders first).
- **GUI guard** (design choice): if the result's pixel noise (neighbour differences) is higher than the input's, the op fails with "needs calibrated data and the camera's real gain and read noise". An uncalibrated M101 R light (bias ≈ 1000 DN still in, read noise 0) came out with background σ 1.9× the input.
- **Detector settings** (`detector_settings`, engine only): central 50 % area, 8×8 local windows; gain from photon transfer, σ = median local SD(D₁ − D₂)/√2 (/0.99472), offset 0 or the dark median; flat and dark medians must agree within 10 % (doc). Synthetic pairs recover gain, σ and offset within 0.2 %.
- **Measured:** synthetic galaxy MSE 25.6 → 1.1 (1 spin), 0.64 (8 spins). M101 R 300 s light: method noise / hypothesis 0.95–0.98 across sky levels, background σ −88 to −90 %, galaxy core −0.5 %, 0.9–3.0 s.

## Line pattern correction (LinearDefectDetection / LinearPatternSubtraction tutorial + design choices, `src/pattern.rs`)
P07b. GUI: Prepare → "Remove line patterns" (Columns / Rows). Detection (`detect`) is engine-only for now.
- **Small-scale image** = input − least-squares plane − starlet residual after `layers − 1` layers (layers 9 leaves 1–128 px) (tutorial; plane and starlet design choices).
- **Line model:** each line's median after rejecting values above that line's median + k·σ (σ = 1.4826·MAD, or from a background area), detrended over ±16 lines. A line is a defect beyond `entire_threshold` × the model's MAD (tutorial; detrend and per-line rejection design choices).
- **Defaults:** layers 9 (tutorial); rejection 3, entire threshold 4.5 (3 gives about 12 false columns on a 4656-px frame), partial 4σ with shift 50 (design choices within the tutorial's ranges).
- **Partial lines** (off by default; tutorial outline, details design choices): star and ring mask, full defects corrected first, vertical median over ±shift/2 every shift/10 rows, residual against nearby columns, binarised, gaps ≤ shift/4 closed, runs > shift/2 kept. Noisy on real data: about 700 segments on the M101 reference at 4σ, 92 % on the galaxy.
- **Subtraction** removes (line median − global median) on every line, or on listed defects over their range. Colour images use the luminance pattern on all channels. Whole-image mode detrends the line medians over ±64 lines (mirrored at the frame edges), so vignetting at the edge is not taken for a pattern (design choice).
- **No data** (design choice): pixels where every channel equals that channel's most common value (≥ 0.5 % of a 1-in-7 sample), kept only where a whole 5×5 neighbourhood is on that value and then grown back 2 px (an opening: a flat stacking border, 0 or a constant left by another stacker's rescale; quantised sky on raw integer frames, where the mode is ~10 % of an M101 light, stays data), are excluded from the plane fit, starlet and medians and left untouched. Lines less than half covered by data are skipped. Found on the Rosette `result.fit` click-through, whose 0.00016 border turned grey and streaked.
- **Defect table** format `Col|Row pos [from to]`, the same as cosmetic correction.
- **Measured:** synthetic column-median RMS 3.71e-3 → 1.48e-4 (0.94× the same-frame noise floor), stars change only by the subtracted pattern; M101 B frames column RMS −14 to −16 %, star flux change ≤ 0.02 %; 0.3 s per 16 MP frame.

## Deconvolution (PixInsight Deconvolution as a black box + Richardson 1972 / Lucy 1974 / Starck–Murtagh, `src/deconv.rs`)
There is no local Deconvolution tool doc. Parameter names and defaults come from `research/oracle/process-parameters.md`, the PSF families from the public PJSR `PSF` object doc, and the numeric rules from black-box runs (`research/oracle/deconv.md`, harness `research/oracle/tools/deconv.py`). The parity test is `tests/oracle_deconv.rs`.

**PSF** (`psf_kernel`)
- PixInsight's parametric PSF is the PSF-doc "variable shape" family: K = exp(−ρ^k / k), with ρ² = (u/σ)² + (v/(aspect·σ))², and k = `psfShape`. k = 2 is the Gaussian. [oracle, ≤ 1.4e-7 for k = 1, 2, 4, 6, σ = 1…4]
- `psfAspectRatio` scales the minor axis. `psfRotationAngle` turns the major axis counter-clockwise with y pointing up; on the stored image that is clockwise. [oracle; the opposite sign diverges by 6e-3] PixInsight accepts angles 0…180 only. [oracle]
- The kernel is truncated to a square of half-width round(σ · r₁), where r₁ is the radius in σ units at which the 1-D profile falls to 1 % of its peak (r₁ = √(2 ln 100) for the Gaussian). The kernel is then normalised to unit sum. [oracle] Half-widths one pixel smaller or larger diverge by 9.5e-4 and 8.6e-5.
- `Psf::Moffat`, (1 + ρ²)^−β with the same 1 % truncation, is a design choice. PixInsight's parametric PSF has no Moffat option.
- Performance (design choice): an axis-aligned Gaussian runs as a separable convolution. Any other PSF runs as a direct 2-D convolution. The kernel is capped at 129 × 129, and a wider PSF returns an error.

**Richardson–Lucy** (`apply`)
- u₀ = f. Each iteration computes u ← u · K ⊛ (f′ / K ⊛ u), with f′ = K ⊛ u + reg(f − K ⊛ u). Without regularization, f′ = f. Exact at 1, 2, 5 and 10 iterations, ≤ 9e-7. [oracle]
- Borders are half-sample symmetric, as in MultiscaleLinearTransform. [oracle] The other rules diverge: whole-sample by 1.3e-2, clamp by 6.9e-3, wrap by 2.3e-2, zero by 8.3e-2.
- The output is clamped to [0, 1] once, at the end. [oracle] Clamping every iteration diverges by 7.9e-3.
- Van Cittert (`algorithm = 1`) is u ← u + (f − K ⊛ u). [oracle, exact] It was used to probe the kernel and the regularization, and is not exposed.
- `rangeLow` has no observed effect. `rangeHigh > 0` linearly rescales the result from [min, max] to [0, 1]. [oracle, 4e-7] Neither is in the API.
- `iterations = 0` is the identity.

**Wavelet regularization** (`Params::regularization`, PixInsight default on) [oracle]
1. Take the RL residual r = f − K ⊛ u and decompose it with the starlet transform. DarkField uses the B3 spline (`scalingFunction` 0, the default) with holes 2^j and half-sample symmetric borders. The linear-interpolation kernel also fits the oracle, but the API does not expose it.
2. σ₁ is the noise of layer 1, from the same k-sigma estimator as noise reduction: 3σ about zero, n − 1, stop at a 1 % change, at most 10 estimates. Layer j uses threshold T_j = t_j · σ₁ · ν_j. ν_j is the white-noise σ of starlet layer j relative to layer 1, computed from the filter bank (Starck & Murtagh): B3 gives 1, 0.2253, 0.0960, 0.0463, 0.0229; linear gives 1, 0.3409, 0.1497, 0.0722, 0.0358. Only ν₁ and ν₂ are [oracle]-verified; layers 3–5 follow the same published rule but diverge (see below).
3. A coefficient with |w| < T is removed except for a fraction (1 − reduction) · |w| / T. In other words, r −= w · (1 − (1 − red) · |w| / T). Coefficients with |w| ≥ T are kept. With reduction = 1 this is a hard threshold.
- Defaults: the first `numberOfWaveletLayers` = 2 rows of `waveletLayers`, which gives [(3, 1), (2, 0.7)].
- PixInsight rejects threshold 0 and reduction 0. DarkField's `apply` returns an error for both, and for more than 5 layers.
- Exact (≤ 4.8e-7) for 1–2 layers at 1 and 2 iterations, 1 layer at 10 iterations, both scaling functions, reduction 0.5–1, and two PSF σ.
- **Divergence (cause not found within the time-box):**
  - 3 layers × 1 iteration: 8.0e-5, in one compact 31-px blob. 5 layers × 1 iteration: 7.5e-5 over 1,367 px. So layers 3 and up differ: either ν₃₊ or the thresholding there.
  - 2 layers × 10 iterations: 4.7e-5 over 20 px, consistent with a few coefficients crossing the threshold. The Rust port and the Python model agree on this.
  - Parity test field: 9.7e-5 at 3 layers × 2 iterations, and 4.1e-4 at 2 layers × 10 iterations.
- `noiseModel = Poisson` changes the result (by 2.2e-2) and is not modelled; DarkField always uses the Gaussian model.

**No-data and borders** (design choice; differs from PixInsight 1.9.6)
- PixInsight does not mask: on a synthetic frame whose first 6 columns are 0, it overshoots by +0.061 on a 0.117 background, 2 px inside the edge. [oracle]
- DarkField masks no-data out of the data term and renormalises both convolutions by K ⊛ mask, which is normalised convolution. No-data pixels keep their input value. No-data is:
  - NaN
  - ≤ 0
  - The Rosette stack's fill is a flat 1.56e-4, not 0.
  - fill: pixels whose whole 5 × 5 neighbourhood equals the most frequent exact value on the image edge (morphological opening). Flatness decides, not frequency, so quantised 16-bit sky is never masked (unit test).
  - the whole mask grown by 2 px, so the start of a stack's partial-coverage ramp is not sharpened into an overshoot
- With no masked pixels, the result equals PixInsight's.

**Deringing** (`Params::deringing`; design choice)
- PixInsight's global deringing changes pixels in both directions and was not reproduced in its one time-boxed round, so it is not implemented.
- DarkField's version runs **once, after the iterations**, on star discs only:
  - Stars are local maxima of K ⊛ f more than 5 σ_n above their annulus. σ_n is the pixel-difference noise of the input.
  - For each star, the floor inside r ≤ hw + 1 is the median of the *input* over the annulus r ∈ [hw + 1, 2·hw], minus (1 − amount)·σ_n. hw is the kernel half-width, round(3.03σ) for a Gaussian, about 1.3 FWHM. Where discs overlap, the lower floor wins.
  - A pixel below the floor is raised to it. Pixels outside the star discs, and no-data pixels, never change, so sky noise is not clipped.
- `amount` only moves the floor between bg − σ_n and bg, so 0.5 and 1 give nearly the same result. The fill level comes from the data, not from the amount.
- **History** (Rosette; per-star profiles of stars ranked 20–200):
  - A floor at the local minimum of raw f let −1.5σ moats through.
  - The local minimum of K ⊛ f − 0.5σ, morphological openings of K ⊛ f, and cell-median backgrounds over star-excluded pixels all sat 1–2σ under the surroundings.
  - Small all-pixel cells over-filled: 8 px gave a +2.5σ halo. Results swung from +2.8σ to −0.8σ between 8 and 16 px cells.
  - Lifting inside the iterations made the moat deeper, because RL lowers the surroundings to compensate.
  - Per-pixel clipping of the whole frame cut sky noise to ×0.5–0.6.
- **Result:** the median dip at r = hw…hw+1 (4–5 px) is about 0σ on both the full image and the GUI crop, against −16.9σ / −3.4σ with deringing off. Half-max FWHM is unchanged and noise stays at ×1.07–1.12. Full table: `realdata_deconv_rosette`.
- **GUI defaults** (design choice, measured on the Rosette crop): "Sharpen stars" runs per channel with 5 iterations and deringing 0.5. At 10 iterations the brightest stars grow a bright second lobe at r = 5–6 px (about +5σ over the input). At 5 iterations that lobe is ≤ 2σ, and core peaks still rise about 1.9× (2.3× at 10). The brightest stars keep a faint light halo, which is a known limit.
- **Limits:**
  - RL's next lobes (a bright ring at r ≈ 6, then a weaker dark one) are left alone.
  - On the synthetic oracle field, the deepest ring pixel lies outside r ≤ hw + 1, so the minimum of out − in stays at −0.120, while PixInsight's `deringingDark` 0.1 reaches −0.041.
  - Tuned on one image (the Rosette).
- The default is off (None), matching PixInsight's `deringing = false`.

**Colour** (`Params::luminance_only`)
- `luminance_only = false`: every channel is deconvolved independently. PixInsight with `toLuminance` and `useLuminance` both false matches per-channel mono runs bit for bit. [oracle]
- `luminance_only = true` (default, design choice): deconvolve the channel-mean luminance Y, then share the change ΔY = Y′ − Y among the channels by the pixel's colour above the sky: c′ = c + ΔY · s_c, with s_c = max(0, c − bg_c + κ) / (Y − bg_Y + κ). Here bg is the channel or luminance median and κ = 3σ_Y (1.4826·MAD).
  - Bright signal gets its own colour, and sky-level pixels (rings, background) get a neutral change. Y moves by exactly ΔY.
  - Scaling whole channels by Y′/Y was rejected: it carried a tinted sky pedestal into star cores (red cores on the Rosette) and its complement into the rings (blue/cyan). A unit test covers tinted sky with white stars. PixInsight's default works in a nonlinear L* space. A gray RGB already differs from the mono run by 0.20. Two rounds of tests (CIE L* from linear, sRGB and γ 2.2 inputs, and power laws) left the best fit 0.027 off, so this mode is not matched.

**PSF estimate** (`estimate_psf`; design choice)
- Stars come from `stack::detect_stars`. A star is used only if it is:
  - brighter than 20σ above its local background
  - peak below 0.95, with no flat top (≤ 3 pixels within 3 % of the peak)
  - isolated, with no other detection within 2 × 3 × the half-max radius
  - away from no-data
- Each star's core, pixels above 10 % of its peak, is fitted with a weighted least-squares elliptical Gaussian (log-quadratic fit, Caruana weights). Leaving out the wings keeps the PSF from reading too wide, and a too-wide PSF is what makes rings.
- The median covariance gives σ (major axis), aspect and angle. Aspect ≥ 0.9 is snapped to a circular Gaussian with the geometric-mean σ.
- At least 5 stars are required. A synthetic field's σ is recovered within 10 % (unit test).

**Real data** (Rosette stack, 3908 × 2602 × 3, estimated PSF and defaults, release build)
- `estimate_psf`: 0.1 s, giving σ 1.36 (FWHM 3.20). The directly measured half-max width is 3.47 over 293 stars, so the estimate is not too wide. `apply`: 1.2–1.4 s, against a budget of 30 s.
- Median FWHM goes from 3.67 to 2.03 px. Background noise rises × 1.15. Eccentricity rises from 0.54 to 0.77 (unexplained; an elliptical PSF gives the same).
- Dark rings around the 20 brightest unsaturated stars reach −51σ at the median and −83σ at the worst. This is plain RL's behaviour, and the synthetic parity case shows identical ring depth (−0.120) to PixInsight with deringing off; PixInsight was not run on this image.
- With `deringing: Some(0.5)` (the GUI default), the median per-star profile shows no moat at r = 4–5 px (dip −0.01σ full, −0.03σ crop) and half-max FWHM is unchanged (2.54 full, 2.16 crop). Second-moment FWHM reads 2.31 against 2.27 with deringing off, because negative rings shrink second moments.
- The fill border stays unchanged. Inside the edge there is no overshoot, but up to −19 % undershoot within 3–11 px in some rows: the input keeps rising for about 8 px past the fill.

**Deferred**
- Van Cittert as a user option
- the motion-blur PSF (`psfMode` 1)
- an external PSF image (`psfMode` 2)
- the DynamicPSF tool
- PixInsight's deringing (global or local support) and its L* luminance mode
- the Poisson noise model
- `rangeHigh` rescaling, the linear-interpolation and small-scale regularization kernels, and `convergence`
- FFT convolution for wide PSFs (`psfFFTSizeLimit`). Cost ceiling today: a non-circular PSF uses direct 2-D convolution at n² taps per pixel, two convolutions per iteration. That is 169 taps at σ 2 elliptical (about 13× the separable path) and about 16k taps at the 129² cap.
- the exact multi-iteration k-sigma σ

## Local contrast and sharpening (`src/contrast.rs`)
Sources: the LocalHistogramEqualization, HDRMultiscaleTransform, UnsharpMask, ColorSaturation, ExponentialTransformation and Convolution tool docs, parameter names and defaults from `research/oracle/process-parameters.md`, and black-box runs of PixInsight 1.9.6 on synthetic inputs (`research/oracle/contrast.md`, harness `research/oracle/tools/contrast.py`, parity test `tests/oracle_contrast.rs`). GUI: Finish step, after "Reduce noise" (cards "Bring out faint structure", "Tame bright cores", "Sharpen"); the hue curve sits in the Colour step's Saturation card; Convolution is "Soften mask" in the Masks card.

**Shared rules**
- RGB images are worked on CIE L* of the working space (sRGB gamma, PixInsight's default primaries, D50) with a\* and b\* kept, as `color.rs` defines it. [oracle] for LHE and USM (Δa\*b\* = 0 on PixInsight's RGB output); design choice for HDRMT ("lightness only", default on) and ExponentialTransformation (PixInsight's RGB mode was not measured).
- Borders are half-sample mirrored. [oracle]
- These are non-linear finishing tools: in the GUI they are disabled until the image is stretched, with the hint "Stretch first: these tools work on the stretched image". Convolution is the exception, because it only edits the mask. (design choice, PRODUCT/RULES UX)

**LocalHistogramEqualization** (`local_hist_eq`; card "Bring out faint structure", primary "Enhance contrast")
- Contrast-limited histogram equalisation per pixel over a disc (or square) window of `radius` px; `amount` blends with the original linearly. (doc; the blend is [oracle] to 3e-8)
- Values are quantised to ⌊x·(B−1)⌋ with B = 2^bits bins. [oracle: within one bin of PixInsight at contrast limit 1, radius 64]
- Clip law (design choice): each window histogram is clipped at slope·N/B counts and the excess is water-filled back, h' = min(h + δ, limit) with Σh' = N; the output is the clipped CDF below the pixel's bin, scaled by B/(B−1). **Not matched to PixInsight:** about 2e-2 off on mono (2.2e-2, 8.7e-3 and 2.5e-2 at limits 1, 2 and 3), and 2.1e-2 / 6.7e-3 on the RGB probes. At radius 16, PixInsight's limit-1 result is up to 6 bins away from identity, for reasons not found after three oracle rounds.
- GUI defaults (design choice): contrast limit 1.7 (the NGC 7023 tutorial; PixInsight's default is 2), radius 64, 8-bit, circular, and **strength 0.15** (ledger ruling; PixInsight's default is 1). Unmasked strength 0.7 raised the sky σ of the stretched M101 combine ×1.46–1.49 (sky 0.12 and 0.25); 0.15 keeps it at ×1.085–1.087, with the galaxy RMS ×1.02–1.04 (`realdata_p04_lhe_default_sky_grain`). The hint says the default is gentle on purpose, and to limit stronger settings to the nebula or galaxy with a range mask and protect stars with an inverted star mask.

**HDRMultiscaleTransform** (`hdrmt`; card "Tame bright cores", primary "Compress highlights")
- Wavelet decomposition: B3-spline starlet, `layers` à trous smoothings (kernel [1,4,6,4,1]/16, holes 2^j). (doc names the transform; kernel design choice)
- Inverted iterations: odd iterations work on 1 − x, so a single iteration is unchanged by `inverted`. [oracle: PixInsight's 1-iteration inverted output is identical]
- Lightness mask: x0 + (x − x0)·x0. [oracle, 3.2e-8] On by default in the GUI (design choice: the doc says it prevents ringing).
- Automatic midtones: an MTF that maps the result's median back to the input median. [oracle, 1.2e-7]
- **Core law: design choice, not PixInsight's.** Only the residual above its 90th percentile t is compressed, R' = t + (R − t)·0.5·(1 − overdrive), and x loses R − R'; every detail layer is kept. The result is rescaled linearly to [0,1] only if it leaves that range. PixInsight's law was not resolved after three oracle rounds: it depends on global image statistics that could not be isolated, compresses flat areas by ×0.1–0.45, and rescales to the image maximum. Our output differs from PixInsight's by 0.3–0.7 on the `core` probe. On real data: Rosette local contrast −3.1 % (an earlier flatten-everything law cut it by 43 %), M101 core 95th percentile 0.975 → 0.731 with the arms unchanged.
- The GUI hint says so: "Gentler than PixInsight's HDRMultiscaleTransform: only the brightest 10 % of the large-scale light is compressed."

**UnsharpMask** (`unsharp_mask`; card "Sharpen")
- out = clamp(x + k·(x − G_σ⊛x)), with gain k = a / (2(1 − a) + 0.004), a Gaussian of half-width round(2.4σ) and unit sum, and mirrored borders. [oracle: ≤ 2.2e-5 against PixInsight 1.9.6, the maximum at a 0.9 where clipping starts; ≤ 1.1e-6 at σ 1, 3 and 5]
- Luminance mode sharpens L\* (a\*b\* kept). [oracle, 5.4e-7] Off = each channel. [oracle, 4e-8]
- PixInsight's `linear` flag had no observable effect on stretched data and is not exposed. [oracle]
- GUI default amount **0.3** (design choice, ledger ruling: PixInsight's 0.8 is harsh on 16 MP data); σ 2 and luminance on, as PixInsight.

**Hue-curve saturation** (`color_saturation_curve`; Colour step → Saturation → Advanced → "By hue")
- Folded into the existing Saturation card (see "Colour saturation"). Six draggable knots at R, Y, G, C, B and M each scale the card's Amount (−1 to +1 of it); the curve wraps from magenta to red and is interpolated linearly.
- Hue axis (design choice): CIE a\*b\* hue mapped piecewise-linearly so the working space's primaries and secondaries sit at 0, 1/6, …, 5/6, as PixInsight's ColorSaturation curve axis shows them. The saturation law is the L\*a\*b\* chroma scale of `color::saturation`, so L\* and the hue angle are kept; the card's "Protect dark sky" (L\* 25 by default) applies too (design choice: without it the click-through on M101 turned the sky magenta and blotchy). **Not matched to PixInsight** (ledger decision: keep L\*a\*b\*, match the curve shape); PixInsight is luminance-preserving but not L\*a\*b\* chroma.
- Presets: "All hues", "Reds and magentas" (replaces the old checkbox while the curve is on) and "Blues". The hue curve is disabled on linear data; the plain card is not.

**ExponentialTransformation** (`exponential_transform`, engine only)
- PIP x' = x^((1 − s)^order); SMI x' = 1 − (1 − s)^(order + 1); s = x, or its Gaussian blur at σ (half-width ⌈3σ⌉); lightness mask x + (x' − x)·(1 − x). [oracle: ≤ 1.2e-7]
- Not in the GUI (YAGNI, P01 §8).

**Convolution** (`convolve`; Masks → Advanced → "Soften mask")
- Parametric PSF from `deconv::psf_kernel` (1 %-of-peak truncation, unit sum), mirrored borders, NaN samples carry no weight. [oracle: ≤ 5.4e-7, including an elliptical σ 3, shape 1.5, aspect 0.5, 30° case]
- The GUI blurs the **mask**, not the image, with a round Gaussian (σ 0.5–20 px, default 2). It is synchronous and has no `Op` (design choice; RECONCILE row 33 exempts tools that don't edit the image).

**Not done:** HDRMT median-wavelet mode and deringing, USM deringing, PixInsight's HDRMT and LHE laws (above), ExponentialTransformation in the GUI.

## Text annotation (`src/text.rs`)
Source: the Annotation process (parameter names from `research/oracle/process-parameters.md`); no oracle run yet.
- `burn(img, text, at, leader, px, rgba, shadow)` draws one text and an optional leader line into the pixels (Finish card "Add text", `Op::Text`). The input is not changed; a mono image becomes RGB only when the colour is not grey.
- Anchor: `at` is the text box's top-left corner (design choice). **U3, whether PixInsight's Annotation position is the top-left or the baseline, is not verified by the oracle.**
- Font: Ubuntu Light as bundled by egui (Ubuntu Font Licence), rasterised with `ab_glyph`, anti-aliased coverage, alpha-blended at the colour's opacity. Control characters are skipped.
- Leader: a 1-px anti-aliased line from the midpoint of the text-box edge nearest the target, to the target.
- Shadow: the same text and leader in black, offset (+1, +1), drawn first.
- GUI: text field, "Leader line" checkbox, primary "Place text" (one click on the preview sets the top-left; with Leader on, a second click sets where the line points; a marker shows the first point). Advanced: size in % of the image height (default 3 %, design choice: a fixed 48 px read tiny on the 3908 px Rosette), colour and opacity, shadow (default on). The op stores `at`/`leader` as fractions of the image and the size in px. Not maskable (a coloured label turns mono RGB; it is placed exactly). Not done: bold (`text::burn` has one weight), AnnotateImage (wave 4).

## FITS keywords
- Non-structural FITS keywords are kept in order on `Image.keywords`. They are read from FITS cards and from XISF `FITSKeyword` elements, and written back to XISF.
- **Not carried:**
  - Structural keywords: SIMPLE, BITPIX, NAXIS*, EXTEND, BZERO, BSCALE.
  - Keywords DarkField represents itself: BAYERPAT, ROWORDER, X/YBAYROFF, PEDESTAL.
  - COMMENT and HISTORY.
- **Card values** follow the FITS standard. A quoted string may contain `/`, and `''` stands for a literal `'`. Without quotes, the value ends at the comment slash.
- **XISF output:** text values are written quoted, and all values are XML-escaped.
- **Header-only reads** (`io::load_header`) read just the FITS header blocks or the XISF XML header, never the pixels.

## Frame grading
DarkField's own design; the weighting rationale is from the official ImageWeighting doc.

**Per-frame measurements:**
- **Star count:** all detections above median + 5σ. Counted before any truncation.
- **Star shape:** for each of the brightest 200 unsaturated stars (peak < 0.98 of full scale):
  - Background is the median of a local annulus, subtracted without clipping. Clipping noise at zero gives it a positive mean that inflates FWHM.
  - Window radius is 3× the measured half-max radius, so large stars aren't truncated.
  - The second-moment covariance gives the eigenvalues λ₁ ≥ λ₂.
  - FWHM = 2.3548·(λ₁λ₂)^¼.
  - Eccentricity = √(1 − λ₂/λ₁).
  - The frame values are the medians over stars.
- **Noise:** σ = 1.4826 × MAD(Δ)/√2, where Δ is the difference between horizontally adjacent same-colour pixels (stride 2 on a mosaic). Smooth gradients and nebulosity cancel in Δ.
  - A whole-image MAD was tried first. With a gradient present it measured the gradient, not the noise: a test with doubled noise gave a ratio of 1.00 instead of 2.

**Tests:**
- FWHM is within 3 % on isolated stars up to σ = 6.
- On a star field, FWHM is within 8 % at σ = 1.5, 2.5 and 4.
- **Ceiling:** in crowded fields, where neighbours fall inside the 3×-half-max window, FWHM reads high (about 18 % at σ = 4 with 40 random stars in 256²). Ranking frames still works because the bias is similar across frames, but absolute FWHM values in crowded fields are not reliable. The fix is PSF fitting with neighbour masking.
- A 45°-rotated elliptical PSF gives the expected eccentricity.

**Transparency:** the median ratio of matched-star fluxes (frame against reference, at least 5 matches).

**Weight:** s²/σ². After a frame is rescaled by 1/s to the reference's transparency, its noise is σ/s, so this is the inverse-variance weight, which the ImageWeighting doc gives as optimal for a weighted mean.

**Rejection** (optional, k = 3 robust σ by default; never rejects every frame):
- Statistical rejection needs at least 8 frames, because a robust spread from fewer is unstable. Below that, only frames with no measurable stars are dropped.
- FWHM above median + kσ
- eccentricity above median + kσ (and above 0.5)
- star count below median − kσ
- no measurable stars

Each rejection is logged with its reason. Not implemented: PSF fitting and PSF Signal Weight, and approval expressions.

## Weighted integration
1. Each frame is scaled by 1/s.
2. An additive median offset matches it to the reference.
3. Each pixel is clipped iteratively at 3σ around the median, with **equal weights**.
4. The surviving values are combined as a weighted mean, renormalised per pixel over the survivors.

`integrate` now calls `integrate_weighted` with equal weights. The evidence that behaviour is unchanged is that the earlier stacking tests still pass.

## Batch wizard
DarkField's own design.

**Source for the grouping defaults:** a community video, The Space Koala's "All About Pixinsight WBPP Grouping Keywords" (not official), shows WBPP grouping by:
- sensor size, filter and exposure by default
- gain or temperature on request
- object, to split light stacks

**Frame type:** set by which list the file was added to. File headers are not trusted for this.

**Keywords read:**
- EXPTIME or EXPOSURE
- FILTER
- OBJECT
- GAIN or ISOSPEED
- SET-TEMP or CCD-TEMP, preferring the set-point because the measured value jitters

Which of these the FITS standard reserves was **not verified** this session. Treat them as common capture-software conventions.

**Grouping:**

| Type | Grouped by |
|---|---|
| Bias | size, gain |
| Dark | size, exposure, gain, temperature (5 °C buckets) |
| Flat | size, filter, gain |
| Light (calibration group) | size, object, filter, exposure, gain |
| Light (integration set) | size, object, filter, gain: exposures merged (doc, WBPPLogAnalysis: separate calibration and post-calibration groups) |

- Exposures match within 1 %. Temperatures match within ±2 °C (design choice). Filters and objects ignore case and whitespace for matching; output names and keywords keep the header's spelling.
- A missing optional keyword imposes no constraint.

**Matching:**
- A light group takes the bias with matching size and gain, and the flat with matching filter. A flat with the same gain is preferred. Otherwise a flat of the same filter at another gain is used and noted in the plan (design choice; DSLR flats are usually shot at low ISO). The flat master takes the bias that matches *the flat's* gain, or none, with a log line.
- **Two phases:** every calibration group is calibrated with its own dark, flat and bias, and parked on disk. Each integration set is then graded, registered to one reference and integrated into one master; the transparency scale normalises each frame's flux to the reference, which also covers mixed exposures. Masters record TOTALEXP, the sum of the exposures actually combined (design choice), alongside EXPTIME of the first frame. Temporary disk use is the whole session's calibrated lights.
- Its dark must match exposure exactly. Otherwise the nearest exposure is used, **only when a bias exists**, scaled with dark optimisation, and flagged in the plan.
- A missing match is a warning in the plan. A frame is **never borrowed** from another group.

**Run:**
1. Masters are built one calibration group at a time.
2. For each light, one at a time: calibrate, apply the auto pedestal, debayer, grade, and write a temporary XISF.
3. Grade-based rejection runs.
4. The reference is the remaining frame with the lowest FWHM × noise.
5. Each frame is registered and warped, then its transparency and weight are measured.
6. Weighted integration produces the master.

**Outputs:**
- `MasterLight_<object>_<filter>_<exp>s[_g<gain>].xisf`, carrying IMAGETYP, FILTER, EXPTIME, NCOMBINE and OBJECT.
- The user picks the output folder. Files are never overwritten: `_1`, `_2`, … is appended.
- Temporary files are removed even on error or cancel.

**Safety:**
- Peak memory is estimated from the headers before starting, and the run is refused above the user's limit. The estimate allows for debayered RGB (including a manual Bayer override), the second copy master_flat keeps of each flat, and the masters themselves.
- The plan also shows how much temporary disk the output folder needs: one group's calibrated lights, stored as float.
- When a batch finishes, the master is opened only if no image is already open, so a long batch never replaces an image being edited.
- The ceiling: integration holds one group's aligned frames in RAM. Streaming row strips from disk would lift it (marked `ponytail:`).
- Cancel is polled between frames.
- If the worker thread dies, the GUI reports it instead of hanging.

**Bias handling:**
- When a bias exists for a dark's lights, the master dark is bias-subtracted and lights subtract bias + k·dark.
- Otherwise the master dark keeps its bias, and lights subtract it alone, with no separate bias, so bias is never removed twice.

**Tests:**
- Plan: grouping tolerance, no borrowing, scaled darks only with bias, temperature jitter, and a 10° mismatch rejected.
- Two filters end to end: named masters with keywords, no overwrite, cancel, temporary files cleaned up, memory guard.
- A hard session (colour-camera mosaic, 600 s darks for 300 s lights, one blurred and one cloudy frame) checks:
  - the dark factor is about 0.5
  - the blurred frame is rejected for FWHM
  - the cloudy frame's transparency is about 0.5
  - 8 frames are combined
  - the background shows no double bias subtraction

Optional cosmetic correction runs on each calibrated light before debayer, with auto-detect and a defect list. The CFA stride follows the frame's own CFA.

**Crash resume** (WBPP 3.1 crash recovery, P09; always on from the GUI): a journal `darkfield_run.json` in the output folder records the run hash, each light group's calibrated temp files with their grades, the common reference frame and each finished master.
- The hash is FNV-1a 64 over every input's (path, size, mtime) and the options minus the output folder (design choice). The journal is rewritten atomically (`.tmp` then rename) after each step.
- A re-run with the same hash skips finished calibrations and finished masters; the result is byte-identical to an uninterrupted run (unit test). A changed input or option, or an unreadable journal, starts over and removes the stale temp files.
- Temp files are kept until the run ends, then deleted along with the journal. Aligned frames from an interrupted set are not journaled: that set is registered again.
- GUI: when a journal exists in the output folder, the primary button reads "Resume stacking", with a "Start over" link that ignores it once.
- Measured on 120 Rosette lights: interrupted after calibration, the resumed run took 189.5 s against 334 s uninterrupted.

**Mixed sizes** (`mixed_sizes`; GUI Output tab "allow frames of different sizes"; WBPP 3.1): lights that differ only in size form one integration set. Calibration groups and masters stay matched per size. The reference is the best-graded frame of the largest area and every frame is warped onto its canvas (design choice: WBPP names the behaviour, not the canvas rule). The memory estimate uses each set's first frame size, so it is slightly low when a larger canvas appears later.

**Run log** (`src/runlog.rs`): every batch run writes `<out>/logs/<UTC yyyymmddHHMMSS>.jsonl`, named by UTC time as WBPP does (doc). Each line is a flat JSON object with `t` (seconds since the run started) and `ev`:
- `run_start` (version, options_hash); `run_end` (secs), absent when the run was interrupted.
- `group` (group, kind, frames); `op` (group, name, status ok/failed/skipped/resumed, secs, detail).
- `frame` (group, path, step calibrate/grade/register, status ok/failed/rejected/excluded, reason, values). Calibrate values: dark_k, pedestal_dn, cosmetic_px, stars, fwhm, eccentricity, noise, background, cal_min, cal_max. Register values: matches, rms, dx, dy, rotation, scale, transparency, weight, ln_scale.
- `warn` and `error` (group or null, msg). Lines are flushed as written.

Masters carry `REGINTRP`, the registration interpolation's name in upper case (≤ 8 characters), for noise tools that model interpolation-correlated noise.

**Not implemented:** dark-flats, per-night flats, a run-report panel in the GUI (the JSONL log is written), the weights optimiser GUI. Quick stack (the second button) is unchanged: no grading, and lights[0] is its reference.

## Workspace: background jobs and the operation registry (`src/progress.rs`, `src/ops.rs`, `src/main.rs`)
**Background edits (design choice, P25a).**
- Every image edit in the step panels is an `ops::Op` run by `App::apply_async` on a worker thread. The UI, canvas and rail stay live.
- One edit job at a time, separate from the stack and batch worker. While it runs, tool buttons, Undo, Redo and Open are disabled, with the hover text "Busy: <label>. Cancel it in the status bar." Save still works and writes the image as it was before the job.
- The job snapshots the image, the active mask and the invert flag at the click. The result is blended through that mask on the worker (when `op.maskable()` and the shape is kept), then committed on the UI thread: a History push, the display-stretch flag (`op.stretches()`) and the log line. A crop or other size change clears the selections and the mask, as before.
- A result whose source image was replaced while it ran (open, stack done, undo through the synchronous "view background model") is discarded with a log line.
- Status bar: after **0.5 s** (doc: PixInsight shows progress after half a second, FileExplorer §8.4), it shows a spinner, the label, elapsed seconds, a 120 px bar when the engine reports a fraction, the engine's text, and **Cancel**. Faster jobs show nothing.
- Cancel drops the job at once and logs "<label> cancelled". History and the image are unchanged. Engines that poll `Progress` stop their worker soon after:
  - deconvolution checks three times per RL iteration; measured 45–70 ms on the 16 MP M101 combine;
  - noise reduction checks per layer and per NR iteration; up to about 150 ms with the linear mask, whose full-plane medians run between checks.

  Engines that don't poll finish in the background, and their result is dropped.
- Loads also run on the worker: channel combination, and Open for files over 20 MB. They replace the image without History, as before.
- The display texture and the histogram are built in parallel (rayon) on the UI thread. Measurements on the M101 combine (4627×3479×3, release):
  - image clone plus commit: 16–31 ms;
  - texture refresh: 160 ms, of which 143 ms is the display auto-stretch statistics (`process::auto_stretch`, unchanged);
  - `poll` during a job, on the Rosette: under 1 µs.

  The deconvolution PSF estimate (`estimate_psf`, about 95 ms on the Rosette) still runs at the click.

**Engine convention (design choice).** An engine function that can exceed 0.5 s takes `progress: &progress::Progress` last, calls `progress.check()?` at least every 100 ms, and reports `progress.set(frac, text)`. Retrofitted engines keep their old signature (`deconv::apply`, `denoise::apply`), which delegates to `apply_with(…, Progress::none())`. Results are bit-identical.

**Operation registry (design choice, P22-A0).** `ops::Op` has one variant per edit the GUI makes (38: the 19 of P22-A0, plus
FastRotate, Rotate, Resample, IntegerResample and AutoCrop from P02, LocalContrast, Hdrmt, UnsharpMask and HueSaturation from P01,
LinearFit, NbBalance, MagentaStars and Lrgb from P03, Mas, MaskedStretch, AdaptiveStretch, Lfhh and GhsLuminance from P04, and Text from P13;
`Lrgb` is `stretches` and `geometric`, because it crops to the area L and RGB share; LinearFit, Mas, MaskedStretch and AdaptiveStretch are
`linear_only`; Text is not `maskable`). `OpOutput.curve` carries AdaptiveStretch's curve to its card. Soften mask (Convolution) and Extract channels don't edit the image and have none. Save as, Export and SER extraction write files and are not edits,
so they have none (RECONCILE row 33). Each has:
- `run(&Image, &Progress)`, the exact engine call the card made;
- `label`, the History label;
- `stretches`, `maskable`, `linear_only` and `geometric` (moves pixels: never masked, clears selections);
- a one-line text form (`to_text` / `parse`) for presets and workflows.

Areas are stored as fractions of the image (`FRect`), so they replay on other sizes. PixelMath operands are stored by path and re-read at run time. "View background model" is not an `Op`. It stays a synchronous, undoable view swap.
