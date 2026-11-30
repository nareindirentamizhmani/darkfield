# User decisions (binding on every package)

## D-2026-11-29-1: DarkField is free and open source
- The core code is open source and free. Non-commercial (NC) data and models are allowed **for use**, but they are **not bundled** into the source repository or the app binary. Each is a separate, optional download that keeps its own licence and attribution:
  - Gaia DR3 (CC BY-NC 3.0 IGO)
  - camspec filter curves (CC BY-NC-SA)
  - GraXpert models (CC BY-NC-SA 4.0)
  
  This keeps the code licence clean (NC and share-alike terms don't attach to the code) and lets downstream packagers decide for themselves.
- The download UI shows each dataset's licence and attribution before fetching, and the About box lists everything installed.
- The open-source licence for the code itself is still to be chosen (MIT/Apache-2.0 dual is the Rust default; GPL-3.0 if the user wants copyleft). Not blocking: no package depends on it.
- Affects:
  - **P11:** Gaia tiles become an optional download.
  - **P12:** Gaia and camspec are optional downloads; ZWO curves are user-imported or approximate.
  - **P16:**
    - D2 is "free/OSS", so GraXpert's NC-SA models may be offered as an optional download with their licence.
    - StarNet2 stays external: it's closed.
    - P16T (own models) is still preferred for a bundled default, since own weights can carry the code licence.
  - **P13:** OpenNGC is CC BY-SA 4.0, so it is an optional download, or bundled only as a separate data file with attribution.

## D-2026-11-29-2: MGC wide-field reference from public sources
- MARS is proprietary, so it is not used.
- The reference image comes from **public astronomical surveys and institutions**, fetched for the image's solved field.
  - First choice: **CDS hips2fits** cutouts of DSS2 colour (or another HiPS survey such as Mellinger or SDSS where licences allow), sampled at the reference resolution P15 needs.
  - The user may also load any wide-field image they have permission to use (forum images only with the author's permission).
- Licence and attribution of each survey are recorded with the cutout.
- Affects P15 (reference source), P11 (data manager: HiPS/hips2fits client, cache, licence metadata), and P10 (needs a solved WCS first).

## D-2026-11-29-3: Gaia DR3/SP (PixInsight XPSD) download approved for oracle use
- **Purpose:** black-box SPCC parity. Installed into PixInsight only, and used through the Gaia process by PixInsight as the oracle.
- **DarkField never reads XPSD files.** The format's only implementation is in PCL source, which is forbidden; DarkField uses ESA Gaia data from P11.
- **Download:** licensed-user area at https://pixinsight.com/dist/ (needs the user's PixInsight login; the user does this step).
  - The **small set**: 4 files, 11.1 GiB, 34.5 M stars (doc/docs/SPCC §3.1.1). Enough for moderate fields like M101 and Rosette.
  - Complete set: 63.2 GiB, only if narrow-field parity fails.
- **Storage:** outside both data folders and outside the repo, e.g. `~/Astro/Gaia-DR3-SP/`. Configure it in PixInsight Gaia process → Preferences.
