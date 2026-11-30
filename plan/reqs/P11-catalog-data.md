# P11 — Catalogue data manager (Gaia DR3 cone search, cache, bright-sky layer, name resolver)

> ROADMAP items: #21 (with P10), data for #22–#24, #31, #46 · Wave: 3 · Effort: M · Depends on: none · Parallel-safe with: P10 (new files only); feeds P10, P12, P13, P17, P18, P21c/d

## 1. Goal and user value
Every astrometry consumer needs star data:
- **P10** needs catalogue positions to solve.
- **P12** needs photometry and spectra to calibrate colour.
- **P13** needs stars and names to annotate.
- **P14** needs coordinates to build mosaics.

PixInsight ships this data as tens of GB of XPSD databases, downloaded by hand. DarkField instead fetches only what the open image needs, the first time it needs it, and asks before doing so. After that it works offline. A user who never solves an image never downloads anything.

- **Where it sits:** an engine module with no card of its own. The GUI is a consent dialog with a progress bar, plus a "Star catalogue" panel under Settings showing the cache size and offering the download, clear and offline-bundle options.
- **How often it appears:** in every tutorial that solves, colour-calibrates with SPCC or annotates (research/videos.md; ROADMAP Findings #21/#22).

## 2. PixInsight reference (clean-room sources only)

**Gaia process.** There is no local tool doc, but the process is referenced by the ImageSolver, BlindSolver and AstrometricSolutionVerifier docs. Parameters, verbatim from `research/oracle/process-parameters.md`:
```
## Gaia
command = "search"
centerRA = 0
centerDec = 0
radius = 1
magnitudeLow = -1.5
magnitudeHigh = 26
sourceLimit = 4294967295
excessLimit = 4294967295
requiredFlags = 0
inclusionFlags = 0
exclusionFlags = 0
normalizeSpectrum = false
photonFluxUnits = false
verbosity = 2
dataRelease = 3
sortBy = 3
generateTextOutput = true
generateBinaryOutput = false
textFormat = 2
textHeaders = 3
outputFilePath = ""
databaseFilePaths = []
astrometricIndexFilePath = ""
DataRelease_BestAvailable = 0  DataRelease_2 = 1  DataRelease_E3 = 2  DataRelease_3 = 3  DataRelease_3_SP = 4  DataRelease_3_BVR = 5
SortBy_DontSort = 0  SortBy_RA = 1  SortBy_Dec = 2  SortBy_G = 3  SortBy_G_BP = 4  SortBy_G_RP = 5  SortBy_Parallax = 6
```
- **Read-only outputs**, which mirror what a search reports: `sources`, `excessCount`, `rejectCount`, `timeTotal`, `timeIO`, `countIO`, `timeUncompress`, `timeDecode`, `isValid`, `outputDataRelease`, `databaseMagnitudeLow/High`, `databaseHasMeanSpectrumData`, `databaseSpectrum{Start,Step,Count,Bits}`.
- **DarkField equivalents:**
  - cone (centre, radius)
  - magnitude window
  - source limit + excess count, i.e. the truncation flag
  - sort by G
  - data release
  - timing fields in the report

**Documented PixInsight behaviour** (`/Applications/PixInsight/doc/scripts/ImageSolver/ImageSolver.html` §1.2.2, §2.3; `.../AstrometricSolutionVerifier/AstrometricSolutionVerifier.html` §1.1.2; `research/official-docs.md` SPCC entry):
- **Local XPSD is the norm.** It is "quadtree/XML container" style (`research/official-docs.md` XESD note), and has no public format spec, so it is not interoperable.
- **Online fallback.**
  - VizieR returns "at most 200,000 records".
  - Auto-catalogue rule: Bright Stars for limit magnitude ≤ 7, TYCHO-2 for fields > 3°, Gaia DR3 otherwise.
  - A "best mirror for your location" button exists.
- **Counting before fetching.** The adaptive limit magnitude counts sources and refines by bisection to 1.25× (ImageSolver) or 1.5× (Verifier) the number of detected stars.
- **Proper-motion propagation** from J2016.0 (DR3 and EDR3) or J2015.5 (DR2) to the observation time. Sources without a 5-parameter solution are excluded in the verifier, and a "high-quality stars" flag filter exists.
- **SPCC data volume.** It uses Gaia DR3/SP XPSD, about 11.1 GiB (small) or 63.2 GiB (full).
- **Astrometric index files** (`gdr3-idx-1.0.0-g17.xpsd`, `-g19.xpsd`) for blind solving, complete to G 17 and G 19.

**Catalogues: which one serves which job** (all ESA/CDS docs):

| Job | Catalogue | Why | Access |
|---|---|---|---|
| Solving positions (P10), verification, annotation stars (P13), mosaics (P14), synthetic fields (P21c) | **Gaia DR3 `gaia_source`** (1,811,709,771 sources; positions + PM + parallax at J2016.0; G, BP, RP) | complete from G ≈ 3 to 21; sub-mas positions; PM for epoch propagation | VizieR `I/355/gaiadr3` (ASU or TAP); ESA archive TAP `gaiadr3.gaia_source` |
| SPCC spectra (P12) | Gaia DR3 XP sampled mean spectra (343 samples, 336–1020 nm, 2 nm) | the doc'd SPCC input | VizieR `I/355/xpsample` (11,822,651,939 rows = 34.5 M sources × 343 samples); ESA `gaiadr3.xp_sampled_mean_spectrum` |
| PCC / quick photometry (P12, P18) | Gaia DR3 GSPC synthetic photometry (Johnson-Kron-Cousins UBVRI, SDSS ugriz; 218,936,915 sources) | standard broadband magnitudes from XP | VizieR `I/360/syntphot` |
| Very bright stars (G < 3, saturated in Gaia) | Yale Bright Star Catalogue 5th ed. (9,110 stars) | Gaia is incomplete for the brightest stars (Projections doc uses BSC for "the naked eye sky, which Gaia does not cover") | VizieR `V/50`, small (≈ 1 MB) |
| Alternatives considered | Tycho-2 (2.5 M, V ≲ 11.5, VizieR `I/259`); UCAC4 (113 M, R ≈ 16, `I/322A`); APASS DR9 (62 M, B V g r i, `II/336`) | Tycho-2 is shallower and less precise than Gaia DR3 at G < 11. UCAC4 is superseded. APASS has real B and V, but bright-saturated and sparse in places. **Not used in v1.** APASS is a documented PCC fallback if GSPC proves insufficient. | — |
| Object names (P10 hints, P13 labels) | CDS **Sesame** name resolver | turns "M 101" or "NGC 2244" into coordinates | `https://cds.unistra.fr/cgi-bin/nph-sesame/-oI/SNV?<name>` (+ mirror `vizier.cfa.harvard.edu/viz-bin/nph-sesame`) |
| DSO outlines and labels (P13) | out of scope here; P13/#46 chooses (OpenNGC is CC BY-SA 4.0) | — | — |

**Licences** (verified 2026-11-29 by fetching the raw HTML of the ESA page):
- **Gaia data: CC BY-NC 3.0 IGO.** https://www.cosmos.esa.int/web/gaia-users/license states verbatim: "Gaia data are distributed under the CC BY-NC 3.0 IGO license. For details and guidelines concerning commercial use of the Gaia data, please see the Terms and Conditions for the use of data in the ESA space science archives."
  - This is **not** CC BY-SA as assumed in the brief. CC BY-SA 3.0 IGO applies to ESA *images and press material*, not catalogue data. See the discussion at https://github.com/tomlawesome/orbit-site/issues/1 and the Zenodo repackaged DR3 subset https://zenodo.org/records/15396676, which carries the NC terms.
  - **Consequences:**
    - (a) Attribution is required.
    - (b) Non-commercial use only, unless ESA's terms are met.
    - (c) Redistributing a repackaged cut (an offline bundle, or a CI fixture in a public repo) is a derived product under the same NC terms.
- **Attribution.**
  - The Gaia "credits" page (https://www.cosmos.esa.int/web/gaia-users/credits) asks users to acknowledge per release, and points to the DR3 page https://gea.esac.esa.int/archive/documentation/GDR3/Miscellaneous/sec_acknowl/. That page did not render through our fetcher, so the **exact DR3 acknowledgement sentence is an open item** (§10).
  - VizieR's own response header gives `citation=doi:10.26093/cds/vizier.1355` and `cites=bibcode:2022yCat.1355....0G`, with rights at https://cds.unistra.fr/vizier-org/licences_vizier.html.
  - Minimum attribution DarkField shows: "Gaia DR3: Gaia Collaboration, Vallenari et al. 2023, A&A 674, A1 (ESA mission Gaia, https://www.cosmos.esa.int/gaia, processed by DPAC). Data via CDS VizieR, doi:10.26093/cds/vizier.1355. Licence CC BY-NC 3.0 IGO."
- **Yale BSC (V/50):** licence unverified. Check when P13 adds it.
- **Tycho-2 (I/259):** licence unverified (CDS terms at https://cds.unistra.fr/vizier-org/licences_vizier.html). Verify before the first download and record in `LICENSE-TYCHO2.txt`.
- **Sesame:** a free service; respect the CDS usage policy (no bulk scraping).

**Measured network behaviour** (this session, 2026-11-29; it shapes the network policy):

| Endpoint | Result |
|---|---|
| `https://gea.esac.esa.int/tap-server/tap/sync` (ESA TAP, ADQL) | **HTTP 200 with an HTML landing page** instead of CSV, twice |
| `https://vizier.cds.unistra.fr/viz-bin/asu-tsv` | **404 HTML page** ("This page is currently unavailable") |
| `https://tapvizier.cds.unistra.fr/TAPVizieR/tap/sync` | timed out (> 60 s per query) |
| `https://vizier.cfa.harvard.edu/viz-bin/asu-tsv` (CfA mirror) | worked. Sparse field (M101) 1° cone ≈ 1 s. **Rich field (Rosette, r = 1.2°) 49–61 s per query**: G < 14 gave 2,967 rows / 335 KB (113 B/row); G 14–16 gave 7,706 rows / 865 KB |
| CfA, M101 2°×2° box (`-c.bd=2`, on-sky width; RA span 3.49° at δ 54°), G 12–14, 9 columns | 330 rows, 39.8 KB (**121 B/row incl. header**), 9.6 s |
| CfA, Gaia boxes ≥ 4° at G < 12 (Rosette/galactic anticentre) | **header only, no `#Column` lines, no error, after ≈ 60 s**: a server-side time limit. Silent empty result. |
| CfA, `-c=100+0` (unsigned Dec) | **header only**: the target was mis-parsed. `-c=100.0%2B0.0` worked. Always send `%.6f` RA and an explicitly signed, URL-encoded Dec. |
| CfA, **Tycho-2** (`I/259/tyc2`), 30°×30° box, all stars | 98,686 rows, 3.3 MB, **9.8 s**. The small catalogue is fast where Gaia is not. |
| ASU constraint `Source=lo..hi` | header only; cause not diagnosed. Don't rely on it. |
| CDS HiPS catalogue service (`alasky…/HiPSCatService/I/355/gaiadr3`) | 404 / unreachable on 2026-11-29 |

**Measured densities.** Gaia DR3 on the CfA mirror, 2026-11-29: 40 uniform-random cones of radius 1° (area π deg² each; normalised per deg²), Gmag-only output. All 40 responses were validated as non-empty (minimum G < 16 count 826). Reproduce or extend with the `density_probe` ignored test (§6).

| G limit | mean /deg² | median | min | max | all-sky (mean × 41,253 deg²) |
|---|---|---|---|---|---|
| < 10 | 9.9 | 8.3 | 3.5 | 19 | **0.41 M** |
| < 11 | 25 | 20 | 9.5 | 65 | **1.04 M** |
| < 12 | 62 | 45 | 25 | 204 | **2.54 M** |
| < 13 | 146 | 98 | 46 | 656 | **6.0 M** |
| < 14 | 342 | 206 | 91 | 1,893 | **14.1 M** |
| < 15 | 793 | 402 | 160 | 5,847 | **32.7 M** |
| < 16 | 1,731 | 773 | 263 | 16,067 | **71.4 M** |

- **Cross-checks:**
  - The two target cones (r = 1°) at G < 12/14/16/18 gave:
    - M101: **83 / 339 / 1,044 / 2,596**, i.e. 26 / 108 / 332 / 826 per deg², near the sky median.
    - Rosette (galactic plane): **470 / 2,104 / 7,362 / 22,094**, i.e. 150 / 670 / 2,343 / 7,033 per deg².
  - Tycho-2 (2.5 M stars at V ≲ 11.5) sits between our G < 11 and G < 12 totals, which is consistent.
- 40 cones is noisy: the galactic-plane spread is ×20. The implementer re-runs `density_probe` with 200 cones before SPEC quotes numbers.

**Unknowns (all answered by measurement, not by PixInsight; no PixInsight oracle applies):**
- Q1. The reliable VizieR row cap per ASU request on the CfA mirror (doc: 200,000 for PixInsight's query) and the truncation signal (`#INFO …` "truncated" line or row count == `-out.max`).
- Q2. Throughput of the whole-sky bright layer download (§4.4) per mirror.
- Q3. Exact DR3 acknowledgement wording (§10).

## 3. Scope

**In:**
1. **`Store`**: a cache rooted at the platform data dir.
   - macOS `~/Library/Application Support/DarkField/catalog`, Windows `%APPDATA%\DarkField\catalog`, Linux `$XDG_DATA_HOME/darkfield/catalog`. Overridable in Settings.
   - Contents: a manifest, a licence/attribution file, tiles and layers.
2. **Cone search** of Gaia DR3 with a magnitude limit.
   - Served from tiles already in the cache; missing tiles are fetched on demand **only with consent**.
   - Returns propagated-ready records.
3. **Tiling:**
   - HEALPix (nested) **order 5** tiles (12,288 tiles, 3.36 deg² each, 1.83° typical size), each stored per **magnitude shell**.
   - Shells: G < 12, 12–14, 14–16, 16–18, 18–20, 20–21 (design). A request for G < 15 reads shells up to 14–16 and filters.
   - Pure-Rust HEALPix nested `ang2pix`/neighbours (Górski et al. 2005, ApJ 622, 759 — the paper's formulas, ~150 lines). No crate.
4. **Bright-sky layer.** A whole-sky bright layer, the source for P10's blind index and wide-field annotation. One-time, resumable, opt-in.
   - **Tier 1, default:** **Tycho-2** (`I/259/tyc2`, 2.54 M stars, V_T ≲ 11.5).
     - Measured: a 30° box returns in ~10 s, so the whole sky is ≈ 46 boxes ≈ 8 min and ≈ 86 MB of transfer (34 B/row with 3 columns); 30 MB stored.
     - Positions at epoch J2000 with PM; ~60 mas precision, ample for a blind hypothesis that the Gaia refinement then replaces.
     - Licence: CDS standard terms (verify at fetch time; record in `LICENSE-TYCHO2.txt`).
   - **Tier 2, optional:** **Gaia G < 12** (2.54 M stars).
     - Measured: Gaia cones of the CfA mirror hit a ~60 s server limit in rich fields, so it must be fetched in ≈ 1–2° cells, ~12,000 requests at 1–60 s each.
     - That is hours, so it is not the default. It is only worth it when a working bulk endpoint (ESA TAP async, CDS HiPS) is available; re-test at implementation time.
   - Why ≥ G 12 / V 11.5 depth: the sparsest sky has 9.5 stars/deg² at G < 11 (~21 in a 1.5° field) and 25/deg² at G < 12 (≥ 56).
5. **Spectra and synthetic photometry** by `source_id`, in batches:
   - XP sampled spectra (`I/355/xpsample`): 343 floats per source.
   - GSPC (`I/360/syntphot`: U, B, V, R, I and g, r, i) for P12, cached by source_id.
6. **Proper-motion propagation** to an epoch: a linear space-motion model on the sphere (design). Radial velocity and parallax are ignored for positions (< 1 mas at these baselines, ≤ 10 yr).
7. **Name resolver** (Sesame), cached.
8. **Network policy:**
   - Opt-in consent, remembered per scope (tiles / bright layer / spectra) and revocable.
   - A `&Progress` with bytes and rows in the text, cancellable.
   - Mirror list with failover; validate the payload, not the HTTP status.
   - Atomic cache writes; truncation detection.
   - Never silent, never at startup.
9. **Offline:**
   - `Store::export_bundle(region | all-cached, path)` and `import_bundle(path)`: one `.astrocat` file, a zip-free concatenation of tiles + manifest + licence.
   - "Offline mode" switch: a missing tile is an `Err`, never a fetch.
10. **CI fixture strategy:** a deterministic synthetic catalogue generator and `ConeFn` adapters.

**Out / deferred:**
- Reading PixInsight XPSD files: no public spec.
- Local whole-catalogue Gaia installs (hundreds of GB).
- Gaia DR4 (release date unverified; planned after DR3): the cache directory is versioned so it can slot in.
- Yale Bright Star Catalogue (G < 3 stars Gaia misses): needed by P13 labels and P21 charts, not by solving. P13 bundles named bright stars in `skydata` (RECONCILE §7; ledger reversed). Not in P11.
- XP continuous coefficients and sampling (P12's deeper-spectra item): a P12 follow-up that can use the same `Store` batch fetch.
- Tycho-2, UCAC4 and APASS adapters: v1 uses Gaia only. Add a `Source` variant if PCC needs APASS.
- Asteroids and ephemerides (P17: JPL Horizons), DSO outlines (P13/#46).
- The ESA archive TAP as a primary endpoint: it misbehaved (§2). It stays a configured but disabled mirror, used only if a user enables it.

## 4. Design

### 4.1 Frozen public API (`src/catalog/`, delivered stub-first: types + signatures, bodies `Err("not yet")`)
```rust
// src/catalog/mod.rs — mod healpix; mod tile; mod net; mod viz; mod sesame;
/// One Gaia DR3 source. Positions ICRS at `epoch` (2016.0 for DR3). NaN = not available.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Star {
    pub source_id: u64,
    pub ra: f64, pub dec: f64,          // deg
    pub pm_ra: f32, pub pm_dec: f32,    // mas/yr, pm_ra includes cos δ (Gaia convention)
    pub parallax: f32,                  // mas
    pub g: f32, pub bp: f32, pub rp: f32,
    pub five_param: bool,               // has a 5/6-parameter astrometric solution (pm present)
}
pub const GAIA_DR3_EPOCH: f64 = 2016.0;
/// Position at `epoch` (Julian year): linear space motion on the sphere; returns s unchanged if pm is NaN.
pub fn propagate(s: &Star, epoch: f64) -> (f64, f64);

/// Compact bright-sky record for blind-index building (G < 12 layer).
#[derive(Clone, Copy, Debug)] pub struct BrightStar { pub ra: f64, pub dec: f64, pub g: f32 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Scope { Tiles, BrightSky, Spectra, Names, Surveys }
// `catalog::Progress` deleted (RECONCILE row 32): every long call takes `progress: &crate::progress::Progress` last; bytes and rows go in the text, e.g. progress.set(frac, "Downloading stars: 12 400 / ~19 000 (3.1 MB)").
pub trait Consent { fn allow(&mut self, scope: Scope, what: &str, est_bytes: u64) -> bool; }   // GUI shows the dialog; tests pass a closure-backed impl

#[derive(Clone, Debug)]
pub struct Config {
    pub root: std::path::PathBuf,            // default: platform data dir (see §3)
    pub mirrors: Vec<String>,                // default [CfA, Strasbourg] (§4.4 rule 4)
    pub offline: bool,                       // false
    pub timeout_s: u64,                      // 60
}
pub struct Store { /* config, manifest, consent memory */ }
impl Store {
    pub fn open(cfg: Config) -> Result<Store, String>;
    pub fn root(&self) -> &std::path::Path;
    pub fn cache_bytes(&self) -> u64;
    pub fn clear(&mut self, scope: Option<Scope>) -> Result<(), String>;
    /// All Gaia DR3 stars with g < g_max within radius_deg of (ra, dec), sorted by G. Fetches missing tiles
    /// (asks `consent` once per call with the byte estimate). Err in offline mode if any tile is missing.
    pub fn cone(&mut self, ra: f64, dec: f64, radius_deg: f64, g_max: f32,
                consent: &mut dyn Consent, progress: &crate::progress::Progress) -> Result<Vec<Star>, String>;
    /// Count only (from tile headers when cached; P10's adaptive limit uses cone() + truncate instead).
    pub fn count(&self, ra: f64, dec: f64, radius_deg: f64, g_max: f32) -> Option<usize>;
    pub fn bright_sky(&mut self, g_max: f32 /* ≤ 12 */, consent: &mut dyn Consent,
                      progress: &crate::progress::Progress) -> Result<Vec<BrightStar>, String>;
    pub fn has_bright_sky(&self) -> bool;   // bright_sky() returns Tycho-2 (tier 1) or Gaia G<12 (tier 2) as BrightStar, propagated to J2016.0
    /// XP sampled spectra, 343 values 336..=1020 nm step 2 (W m⁻² nm⁻¹); None = no XP spectrum for that source.
    pub fn xp_spectra(&mut self, ids: &[u64], consent: &mut dyn Consent,
                      progress: &crate::progress::Progress) -> Result<Vec<Option<Vec<f32>>>, String>;
    /// GSPC synthetic photometry [U,B,V,R,I, g,r,i] (mag; NaN = missing). None = source not in GSPC.
    pub fn synth_phot(&mut self, ids: &[u64], consent: &mut dyn Consent,
                      progress: &crate::progress::Progress) -> Result<Vec<Option<[f32; 8]>>, String>;
    /// HiPS / hips2fits cutout (DECISIONS D-2, RECONCILE row 14). The cutout's WCS is written into `Image.keywords` (read by `astrometry::wcs_of`); the String is licence + attribution.
    pub fn hips_cutout(&mut self, survey: &str /* e.g. "CDS/P/DSS2/color" */, ra: f64, dec: f64, fov_deg: f64, w: usize, h: usize,
                       rotation_deg: f64, consent: &mut dyn Consent, progress: &crate::progress::Progress) -> Result<(Image, String), String>;
    pub fn resolve_name(&mut self, name: &str, consent: &mut dyn Consent) -> Result<Option<(f64, f64)>, String>;
    pub fn export_bundle(&self, path: &std::path::Path, region: Option<(f64, f64, f64)>) -> Result<u64, String>;
    pub fn import_bundle(&mut self, path: &std::path::Path) -> Result<u64, String>;
    pub fn attribution() -> &'static str;   // §2 text; shown in GUI About and solve/SPCC reports
}
/// Deterministic synthetic sky for tests/CI: uniform on the sphere, density per deg² at G<16, G law from §2 table.
pub fn synthetic_sky(seed: u64, center: (f64, f64), radius_deg: f64, density_g16: f64) -> Vec<Star>;
/// Adapter: a Vec<Star> (fixture/synthetic) as a cone function for astrometry::solve.
pub fn cone_from(stars: &[Star]) -> impl FnMut(f64, f64, f64, f32) -> Result<Vec<Star>, String> + '_;
```
- **P12 reconciliation.** P12 assumed free functions `cone`, `xp_spectrum(id)` and `synth_phot(id) -> [f32;3]`. The mapping:
  - Methods on `Store`, batched (P12's question (c) asked for batching).
  - GSPC returns 8 bands; P12 picks B, V and r.
  - Consent is threaded through.
  - P12's question (a), "P11 owns fetching and caching; P12 never does network I/O", is answered: yes.

### 4.2 Tile and file format (design choice; documented in SPEC)
- **Layout:**
  - `root/manifest.txt`: key=value lines (version, mirrors used, consent flags, per-tile entries `t5/<pix>/<shell> rows bytes fetched_utc`).
  - `root/LICENSE-GAIA.txt`: the §2 attribution and licence.
  - `root/t5/<pix/100>/<pix>_<shell>.bin`: tiles.
  - `root/bright/g12.bin`: the bright layer.
  - `root/spec/<id>.bin` or batched `spec/<hash>.bin`, `root/phot/…`, `root/names.txt`.
  - `root/index/wide-v1.bin` is written by P10.
- **Tile `.bin`:**
  - Header: magic `ASCT`, u16 version = 1, u8 order = 5, u32 pixel, f32 g_lo, f32 g_hi, u32 rows, u8 flags (bit0 = complete, i.e. not truncated).
  - Rows sorted by G. Each row is **36 bytes**: u64 source_id, f64 ra, f64 dec, f32 pm_ra, f32 pm_dec, f16 parallax, f16 g, f16 bp, f16 rp.
    - f16 is IEEE half, hand-coded; magnitudes to 0.01 mag at 16, parallax to 0.1 %.
    - `ponytail`: f16 parallax is coarse but parallax is unused for positions.
  - Little-endian. No compression in v1 (`ponytail: add DEFLATE via an approved crate when the cache exceeds ~1 GB in practice`).
- **Cone query:**
  - HEALPix query-disc: order-5 pixels whose centre lies within radius + 1.2° (the order-5 max pixel radius ≈ 1.17°, Górski 2005 / CDS HEALPix docs), then exact-filter the rows by angular distance.
  - Read only the shells needed. Sort by G across tiles with a k-way merge.
- **Bright layer `g12.bin`:** a header, then rows of 12 bytes: u32 ra·(2³²/360), i32 dec·(2³¹/90), f32 g. That gives 0.3 mas resolution, ample for a blind index. Expected 2.54 M × 12 B ≈ **30 MB**. Sorted by HEALPix order-5 pixel for locality.

### 4.3 Sizes (computed from the §2 measured densities; to be replaced by `density_probe` numbers)
- **Per order-5 tile:** 3.36 deg², stored at 36 B/row. Rows per tile = density × 3.36.

  | Shell | Mean rows/tile | Mean stored | Galactic-plane (max density) stored |
  |---|---|---|---|
  | G < 12 | 207 | 7.5 KB | 25 KB |
  | 12–14 | 941 | 34 KB | 205 KB |
  | 14–16 | 4,665 | 168 KB | 1.7 MB |
  | 16–18 (est. ×2.5/mag from the target cones) | ~16,000 | ~0.6 MB | ~6 MB |
  | 18–20 (est.) | ~60,000 | ~2 MB | ~20 MB |

- **A typical solve** (cone radius = half-diagonal × 1.1, plus the 1.2° pixel margin):
  - **M101** (0.77° × 0.58°; doc eq. 4 m₀ = 15.2, fetched to 17.2): ≤ 4 tiles × shells to 16–18, at about median density ≈ 4 × (5 + 22 + 110 + 400) KB ≈ **2 MB stored**.
  - **Rosette** (2.96° × 1.97°; m₀ = 11.9, fetched to 13.9; galactic plane): ≤ 9 tiles × (17 + 140) KB ≈ **1.5 MB stored**.
- **Transfer:**
  - VizieR ASU TSV with the 9 columns measures **113–121 B/row** (incl. ≈ 2.5 KB of header per request), so the transfer is ≈ 3.3× the stored size: **≈ 5–7 MB per new field**.
  - **Latency** is dominated by the server, not by bytes:
    - Sparse fields (M101): ~1–10 s per request.
    - Rich fields (Rosette): **~50–60 s per request**, close to the observed server limit.
  - So: one request per tile shell, ≤ 2 in parallel, fetched **brightest shell first**, and stop as soon as the cumulative count reaches P10's target (1.25 × the detected stars; doc rule). In the galactic plane this usually means the G < 12 and 12–14 shells only.
  - **Rosette first solve: ≈ 9 tiles × 2 shells ≈ 18 requests ≈ 5–9 min on the CfA mirror today.** Cached afterwards. This is the main UX risk (§10).
- **Bright layer** (the blind-index source): Tycho-2, 2.54 M rows, ≈ **86 MB transfer once (~8 min)**, **30 MB stored**. Fetched as ≈ 46 boxes of 30° (≤ 100 k rows each, below the 150 k cap), resumable per box. The Gaia G < 12 alternative has the same stored size and is hours to fetch today (above).
- **Larger options for later** (P10 §10): whole-sky G < 13 = 6.0 M rows (≈ 240 MB transfer, 72 MB stored); G < 14 = 14.1 M (≈ 560 MB, 170 MB).
- **Spectra:**
  - Stored: 343 × f32 = 1.4 KB per source.
  - Transfer: VizieR `I/355/xpsample` serves one row per sample (≈ 30 B/row), so ≈ 10 KB per source.
  - A 300–2,000-star SPCC field is **3–20 MB transfer, 0.4–2.8 MB stored**.
  - `ponytail`: per-sample rows are bulky. ESA DataLink bulk is the upgrade if that endpoint works.
- **PixInsight equivalent, for comparison:** Gaia DR3/SP XPSD at 11.1–63.2 GiB, installed up front (`research/official-docs.md`).

### 4.4 Network policy (design choice; every rule testable)
1. **No network access without a prior `Consent::allow` for that scope.** Consent is remembered in the manifest per scope and revoked by **Clear** or the Settings toggle. There is no access at startup, and none from tests unless `DARKFIELD_NET_TESTS=1`.
2. **The consent dialog** (GUI, Part B) states what (e.g. "Gaia DR3 stars around M 101, about 8 MB"), from where (mirror host), the licence ("CC BY-NC 3.0 IGO, non-commercial"), and offers **Download / Always allow for this kind / Cancel**.
3. **Progress.** `progress.set(frac, text)` carries rows and bytes; `progress.check()?` cancels within 1 s, leaves no partial tile and returns `Err("cancelled")`.
4. **Mirrors**, tried in order:
   1. `https://vizier.cfa.harvard.edu/viz-bin/asu-tsv` (worked 2026-11-29).
   2. `https://vizier.cds.unistra.fr/viz-bin/asu-tsv` (404 on 2026-11-29).
   3. User-added mirrors. The ESA TAP is disabled by default.
   - Failover on transport error, timeout (60 s), a non-TSV payload or a 4xx/5xx.
5. **Validate the payload, not the HTTP status.**
   - The body must start with `#` VizieR header lines.
   - It must contain `#Table` and the expected `#Column` names in order. **A header with no `#Column` lines is a failed query (the server time limit), not an empty result:** retry it split into 4 sub-boxes. An empty result is only accepted when the `#Column` lines are present.
   - Every data row must parse to the column count.
   - Otherwise the mirror failed: ESA returned HTTP 200 with HTML.
6. **Truncation.** Request `-out.max = 150000` (below the 200 k cap cited in the ImageSolver doc). If rows == max, or a `#INFO` line mentions truncation, **split the request**: 4 sub-boxes, or the shell split in G halves. Never store a truncated tile as complete (flag bit0).
7. **Request shape** (ASU, no TAP dependency):
   - `-source=I/355/gaiadr3`
   - `-out=Source,RA_ICRS,DE_ICRS,pmRA,pmDE,Plx,Gmag,BPmag,RPmag`
   - `-c=<ra>+<dec>&-c.bd=<box>`: the bounding RA/Dec box of the HEALPix pixel. Keep only the rows whose `ang2pix` equals the pixel; neighbours are discarded, not cached.
   - `&Gmag=<lo>..<hi>&-sort=Gmag&-out.max=150000`
   - The target is always `-c=%.6f%2B%.6f` or `%2D` (explicit sign). An unsigned `-c=100+0` silently returns nothing (measured).
   - `-c.bd` is an on-sky width (measured), so the RA extent widens with 1/cos δ automatically. Near the poles (|δ| > 80°) use `-c.rd` cones instead.
8. **Atomic writes:** write `*.part`, fsync, rename, then update the manifest (write a temp file and rename). A crash never leaves a tile that reads as complete.
9. **Politeness:** at most 2 concurrent requests per host, and exponential back-off on 429/503 (1, 2, 4, 8 s, max 4 retries).
10. **HTTP client.** **Shell out to the system `curl`** (present on macOS, and on Windows 10 1803+ as `curl.exe`), with `--fail-with-body`, `--max-time` and `--proto =https`, reading stdout.
    - Arguments are passed as an argv vector, never through a shell. Values are validated and URL-encoded by us.
    - Why: a Rust HTTPS crate needs a TLS backend (rustls → ring, which compiles C/asm in a build script and risks the Windows cross-check rule; native-tls → OpenSSL on Linux).
    - `ponytail`: depends on a system curl. Upgrade to `ureq` 3.x (MIT/Apache-2.0; checked on crates.io 2026-11-29) behind a feature if a platform lacks curl. **Unverified:** whether ureq's default rustls/ring backend breaks the Windows cross-check. Verify before adopting.
    - Error if `curl` is missing: "DarkField needs the curl program to download star data. Install it, or import an offline bundle."

### 4.5 Name resolution (Sesame)
- Request (URL pattern from memory; verify against the Sesame docs at implementation): `GET https://cds.unistra.fr/cgi-bin/nph-sesame/-oI/SNV?<urlencoded name>`, with the CfA mirror `https://vizier.cfa.harvard.edu/viz-bin/nph-sesame/-oI/SNV?…`.
- Parse the `%J <ra> <dec>` line.
- Cache in `names.txt` as lowercase name → (ra, dec, resolver).
- `None` when not found. Consent scope is `Names`.

### 4.6 Proper-motion propagation (design choice; standard)
- **Method:** the rigorous unit-vector form, e.g. ESA 1997 *The Hipparcos and Tycho Catalogues* Vol. 1 §1.5 (section number unverified), simplified to zero radial velocity and parallax. Tycho-2 rows (epoch J2000, pmRA*/pmDE in mas/yr) use the same function with t0 = 2000.0.
  - Inputs: p₀ = (cos δ cos α, cos δ sin α, sin δ), μ = μ_α* · p̂ + μ_δ · q̂ (mas/yr → rad/yr), t = epoch − 2016.0.
  - Output: p = normalise(p₀ + μ t).
- **Accuracy:** error vs. the full model < 0.1 mas over 10 yr for |μ| < 10″/yr.
- **Missing PM:** returns the 2016.0 position (two-parameter sources); `five_param = false`.

### 4.7 CI and offline fixture strategy
- **Default CI (no network, no Gaia data):**
  - `synthetic_sky(seed, …)` produces a deterministic Gaia-like catalogue. P10's unit tests render images from it.
  - Tile and format tests run against a temp `Store` filled by `Store::insert_tile_for_tests` (a `#[cfg(test)]`-only API).
- **No real cut fixtures** (RECONCILE [R-e]): CI uses `synthetic_sky` and a byte-faithful synthetic TSV with the same header shape (parsed by the same `viz::parse_tsv` the network path uses). No Gaia data is committed.
- **Offline bundle:** `export_bundle(path, Some((ra, dec, r)))` writes the cached tiles for a region plus `LICENSE-GAIA.txt`. `import_bundle` verifies magic, version and per-tile row counts. Use: a machine without internet, or sharing a field with a club, under the NC terms.

### 4.8 Dependencies
None new. HEALPix, f16 and the TSV parser are hand-written. HTTPS uses the system `curl` via `std::process::Command`, with `ureq` noted as the upgrade. `cdshealpix` (Apache-2.0/MIT, 2026-11-17) was considered and rejected: only `ang2pix`, `query_disc` and the neighbour lookup are needed, about 150 lines from Górski 2005.

### 4.9 Performance budget (release, M5 Pro)
| Operation | Budget |
|---|---|
| Cached cone, M101 (4 tiles, ~20 k rows read, ~3 k returned) | ≤ 30 ms |
| Cached cone, Rosette (9 tiles to G 14) | ≤ 30 ms |
| `propagate` | ≥ 20 M/s per core |
| Tile parse | ≥ 200 MB/s |
| Bright layer load (30 MB) | ≤ 250 ms |
| Network | not budgeted (logged). Measured on the CfA mirror: 1–10 s per sparse-field request, 50–60 s per rich-field request, ≈ 8 min for the Tycho-2 bright layer |
| Bundle export/import | ≥ 100 MB/s |

## 5. Oracle plan
**No PixInsight oracle possible.** The Gaia process reads XPSD databases, which are not installed (`mdfind -name .xpsd` is empty) and have no public format. The substitutes are external truth and invariants:
- **S1 (count truth):** for 10 fixed cones, `Store::cone(..).len()` equals a direct VizieR count over the same cone and G limit. Exact for fully covered tiles; it asserts that tile assembly loses or duplicates nothing.
- **S2 (position truth):** `propagate` vs. the Gaia archive's own `EPOCH_PROP_POS` ADQL function for 20 stars with large PM (e.g. Barnard's Star; look up its source_id at implementation time) at 2023.46. Tolerance ≤ 0.5 mas. If ESA TAP stays broken, use published J2000 positions (SIMBAD) and assert ≤ 5 mas.
- **S3 (HEALPix truth):** `ang2pix` for 1,000 random points vs. published test vectors from the HEALPix papers/docs, or vs. VizieR's own computed HEALPix column (`-out=HPX5` style computed column, if available on the mirror). Exact equality.
- **S4 (Sesame):** "M 101" resolves within 10″ of (210.8023, 54.3489); "NGC 2244" within 1′ of (97.98, 4.94).
- The results go to `research/oracle/catalog.md`.

## 6. Tests
**Unit** (`src/catalog/*`, offline):
- `healpix_roundtrip_and_neighbours`: `ang2pix` ∘ `pix2ang` stays inside the pixel. The 8 neighbours are mutually adjacent. Area = 4π/12288. The poles and RA 0/360 seam are covered.
- `query_disc_covers_cone`: 10,000 random points within r of the centre all lie in the returned pixel set (r = 0.1°, 1°, 5°, 30°).
- `tile_roundtrip_f16`: write/read rows equal within f16 precision. Magnitudes within 0.01 at G = 16. The bit0 flag survives.
- `atomic_write_never_partial`: simulate an error mid-write. No `.bin` exists, the manifest is unchanged, and the `.part` is cleaned on the next open.
- `parse_tsv_vizier_header`: a real-shaped header (`#Table`, `#Column` names as listed in §2) parses; an HTML body → `Err("mirror returned a web page")`. Row count mismatch → `Err`.
- `truncation_splits_request`: a mock transport returns exactly max rows → the store issues 4 sub-requests and the merged rows have no duplicates.
- `mirror_failover`: transport 1 returns HTML 200, transport 2 a valid TSV → success; the manifest records mirror 2.
- `consent_denied_no_io`: the `Consent` returns false → `Err("download declined")` and the mock transport was never called. Offline mode → `Err` naming the missing tiles.
- `cancel_within_progress`: `progress.cancel()` after the first chunk → `Err("cancelled")` and no tile is written.
- `propagate_barnard`: a hard-coded DR3 row of Barnard's Star propagated to 2023.46 gives the expected offset (μ ≈ 10.4″/yr) within 1 mas of the analytic linear value. NaN PM → unchanged.
- `cone_sorted_and_filtered`: the result is sorted by G, all within radius and below g_max, with no duplicate source_id across tiles.
- `bundle_roundtrip`: export a region, import into an empty store, then a cone gives the identical result.
- `synthetic_sky_deterministic`: same seed → same stars; density within 5 % of requested.
- `curl_args_no_shell`: the constructed argv contains no unescaped user text; names with `;`, `&` and spaces are URL-encoded.

**Network** (`#[ignore]`, `DARKFIELD_NET_TESTS=1`): S1–S4, plus `density_probe`, which regenerates the §2 table (200 cones) and prints it for the research note.

**Real data** (`#[ignore]`):
- `realdata_p11_m101_cone`: a cone at the M101 header pointing, r = 0.5°, G < 17.2. Pass if ≥ 350 stars (our cones give ≈ 450 at G < 17.2 within 0.5°), the first fetch is ≤ 15 MB transferred and ≤ 30 s, and the cached repeat is ≤ 30 ms.
- `realdata_p11_rosette_cone`: (97.99, 4.83), r = 1.8°, G < 14. Pass if ≥ 5,000 stars and the cached repeat is ≤ 30 ms.
- `realdata_p11_bright_sky`: Tycho-2 whole sky. Pass if 2.4–2.6 M rows, ≤ 35 MB stored, ≤ 15 min, and an interrupted download resumes without re-fetching complete boxes.
- `realdata_p11_rosette_first_fetch`: cold cache, Rosette solve cone. Log the request count, the bytes and the wall time. Pass if it completes (no time assertion; the number goes to the research note).
- `realdata_p11_m101_spectra`: XP for the 50 brightest stars of the M101 cone; ≥ 30 have spectra of length 343.

## 7. Part A: engine deliverables
- **New files:**
  - `src/catalog/mod.rs`: Star, Store, Config, Consent, propagate, synthetic_sky, cone_from, attribution.
  - `src/catalog/healpix.rs`.
  - `src/catalog/tile.rs`: format, f16.
  - `src/catalog/net.rs`: curl transport trait + mock, mirrors, back-off. `net::get` is `pub(crate)` so P17 can fetch Horizons through it (RECONCILE §5).
  - `src/catalog/viz.rs`: ASU URL builder + TSV parser + truncation split.
  - `src/catalog/sesame.rs`.
- **Controller merges:** `pub mod catalog;` in `src/lib.rs`.
- **Order:** stub API first (shared with P10's kickoff), then healpix → tile → viz → net → Store → spectra/phot → bundle.
- **Tests:** §6. Network and real-data tests are `#[ignore]`.
- **Research note:** `research/oracle/catalog.md`. It holds the re-measured density table, the mirror behaviour log, the S1–S4 results and the measured transfer sizes for M101/Rosette, replacing the estimates in §4.3.
- **Attribution file:** `assets/LICENSE-GAIA.txt`, copied into the store root on first write.

## 8. Part B: GUI, SPEC, ROADMAP
- **No workflow card.**
  - **Settings › Star catalogue panel:**
    - Cache location (path + Change…) and size ("38 MB in 41 sky tiles").
    - Toggles: **Offline mode** and **Ask before downloading** (always on; "Always allow" per kind can be revoked here).
    - Buttons: **Download blind-solve stars (Tycho-2, ≈ 86 MB once, about 8 min, 30 MB on disk)**, **Export offline bundle…**, **Import bundle…**, **Clear**.
    - The attribution and licence text, with a link.
  - **Consent dialog** (modal, shown from any card that needs data): title "Download star data?". Body: "DarkField needs Gaia DR3 stars around *M 101* (about 8 MB) from vizier.cfa.harvard.edu. Gaia data: ESA/Gaia/DPAC, licence CC BY-NC 3.0 IGO (non-commercial)." Buttons **Download**, **Always allow star downloads**, **Cancel**.
  - **Progress:** the log line plus a progress bar in the card that asked, e.g. "Downloading stars: 12 400 / ~19 000 (3.1 MB)", with a **Cancel** button.
  - **About box:** the Gaia attribution (§2).
- **SPEC.md:** a new section **"## Star catalogue data"** right before "## Astrometry". It covers sources and licence, tiles and file formats, the network policy (numbered rules from §4.4), propagation and the offline bundle. Constants are labelled design choice, with the measured densities cited.
- **ROADMAP:** in the #21 row, add "catalogue manager done (Gaia DR3 on demand, offline bundle)". Under #22, add "spectra fetch available (P11)".

## 9. Acceptance
- [ ] The §4.1 API exists (stub-first, then implemented). P10 compiles against it.
- [ ] All §6 unit tests pass offline. `cargo test --release` makes no network calls (verified with a transport that panics when called outside the network tests).
- [ ] The Windows `cargo check` is warning-free. No new crates.
- [ ] S1 exact on 10 cones; S2 ≤ 0.5 mas (or ≤ 5 mas via the fallback); S3 exact; S4 within tolerance. All recorded in `research/oracle/catalog.md`.
- [ ] `realdata_p11_*` pass with the stated numbers. Measured transfer sizes and timings are logged.
- [ ] The density table is re-measured with 200 cones and SPEC cites it.
- [ ] Consent: the reviewer clicks through the dialog on M101 (accept) and Rosette (cancel, then retry), and confirms that no file appears in the cache after the cancel.
- [ ] Offline mode: unplug the network (or set offline), solve M101 again from the cache → success. Clear the cache → an `Err` with a clear hint.
- [ ] The attribution is visible in About, in the Settings panel and in the solve report.

## 10. Risks and open questions
0. **Rich-field fetch latency (measured).** CfA VizieR takes 50–60 s per Gaia request in the galactic plane and returns a silent header-only result beyond ≈ 60 s. A cold-cache Rosette solve is ≈ 5–9 min of downloads. Mitigations:
   - Brightest shell first, with an early stop at the target count.
   - Tycho-2 seeds the very bright end.
   - Requests ≤ 2 in parallel.
   - Re-test ESA TAP async and CDS HiPS at implementation time; either would make this seconds.
   - **User decision:** accept minutes-long first solves in rich fields, or pre-download a region bundle.
1. **User decision: licence.** Gaia DR3 is **CC BY-NC 3.0 IGO** (verified), not BY-SA.
   - Fetching on demand for a user's own non-commercial processing is fine with attribution.
   - **Decide:**
     - (a) Is DarkField ever distributed commercially? If yes, ESA's terms apply to any bundled or derived Gaia data, so ship no Gaia data, only on-demand fetch.
     - (b) (Settled by RECONCILE [R-e]: no real fixture cuts; synthetic catalogue only.)
     - (c) May offline bundles be shared? Default: allowed, with the licence file embedded.
2. **Mirror fragility.** On 2026-11-29 only the CfA VizieR mirror worked: ESA TAP returned HTML, Strasbourg returned 404 and TAPVizieR timed out. A single working mirror is a single point of failure. Mitigations: mirror list, payload validation, offline bundle. Re-check Strasbourg at implementation time.
3. **Exact DR3 acknowledgement text** could not be fetched (the DR3 page did not render). The implementer fetches https://gea.esac.esa.int/archive/documentation/GDR3/Miscellaneous/sec_acknowl/ in a browser and pastes it into `assets/LICENSE-GAIA.txt`.
4. **System curl dependency.** It is fine on macOS and Windows 10+, but locked-down machines may block it. The upgrade path is `ureq` behind a feature (needs a TLS-backend decision and a Windows build check).
5. **Spectra volume.** VizieR serves XP as one row per sample, which makes transfers about 7× larger than the payload. A rich SPCC field may need 20+ MB and minutes. If too slow, P12 limits itself to the 300 brightest matched stars (P12 already plans a star cap).
6. **Density estimates.** §4.3 sizes for G > 16 are extrapolated from two target cones, and 40 random cones under-sample the galactic plane. `density_probe` must replace them before SPEC freezes the numbers.
7. **Gaia DR4** (date unverified) brings new epoch and positions. `Star` has no data-release field beyond the epoch constant: add `Store::release` when DR4 appears on VizieR. The cache directory is versioned (`t5` → `dr3/t5`) so that releases never mix.
