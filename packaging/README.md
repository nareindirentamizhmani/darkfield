# DarkField beta packaging

> **BETA NOTICE**: builds made here are pre-release (`0.2.0-beta.1`, from `Cargo.toml`). They are unsigned (Windows),
> ad-hoc signed and not notarised (macOS). Testers should work on copies of their data. The tester-facing notice
> and install steps are in `README-BETA.txt`, which ships inside every DMG and zip.

All packaging uses the `dist` cargo profile (`[profile.dist]` in `Cargo.toml`: release + thin LTO, 1 codegen unit,
stripped). `panic` stays `unwind` on purpose because worker threads rely on unwinding.

| profile (M-series, clean build) | build time | binary (arm64) |
|---|---|---|
| `release` | 43 s | 17.2 MB |
| `dist` (thin LTO, cu=1, strip) | 66 s | 11.9 MB |
| fat LTO (rejected) | 117 s | 10.3 MB |

## Building

### macOS (DMG + zip)

```sh
packaging/macos/build.sh                          # outputs to ./dist
DIST=/some/dir BUNDLE_ID=org.you.darkfield packaging/macos/build.sh
```

- Builds `aarch64-apple-darwin` and `x86_64-apple-darwin` and merges them with `lipo` (universal). If either target is
  missing, or `UNIVERSAL=0` is set, it builds the host arch only.
- Builds `DarkField.app` with an Info.plist (version from Cargo.toml, `NSHighResolutionCapable`, document types for
  xisf/fits/fit/fts/cr2/tif/png/jpg, and `assets/brand/icon.icns` if that file exists), then ad-hoc signs it.
- Produces `DarkField-<ver>-macos.dmg` (app + `/Applications` link + README-BETA.txt) and `DarkField-<ver>-macos.zip`.
- Universal build: about 1 min 50 s clean.

**Notarisation (TODO: needs an Apple Developer ID, which is a paid Apple Developer Program membership).** Once you have it:
1. Set `BUNDLE_ID` to a real reverse-DNS id. It is currently `app.darkfield.DarkField`, a generic id; use your own domain if you have one.
2. In `build.sh`, replace `codesign --force -s -` with
   `codesign --force --options runtime --timestamp -s "Developer ID Application: NAME (TEAMID)" "$APP"`.
3. After the DMG is built, run `xcrun notarytool submit <dmg> --apple-id … --team-id … --password <app-specific> --wait`
   and then `xcrun stapler staple <dmg>`.
4. Import the certificate into your login keychain before running the script.

### Windows (portable zip)

On Windows (only if you want the exe icon):
```powershell
pwsh packaging/windows/build.ps1 -Dist dist      # -> dist/DarkField-<ver>-windows-x64.zip
```
- Uses a static CRT (`+crt-static`), so testers don't need the VC++ redistributable.
- Embeds `assets/brand/icon.ico` as the exe icon by compiling `packaging/windows/darkfield.rc` with the Windows SDK's
  `rc.exe` and passing the `.res` to the linker (`cargo rustc -- -C link-arg=…`). This needs no `build.rs` and no
  `winres`/`embed-resource` crate. If `rc.exe` or the icon is missing, it warns and builds without an icon.
- The exe is a GUI-subsystem exe (`windows_subsystem = "windows"` in release builds), so no console window appears.

Cross-compiling from macOS (verified working, ~1 min):
```sh
cargo install cargo-xwin
RUSTFLAGS="-C target-feature=+crt-static" XWIN_ACCEPT_LICENSE=1 \
  cargo xwin build --profile dist --target x86_64-pc-windows-msvc
# -> target/x86_64-pc-windows-msvc/dist/darkfield.exe  (PE32+ x86-64 GUI)
```
`cargo-xwin` downloads Microsoft's MSVC CRT and Windows SDK libraries/headers (cached under
`~/Library/Caches/cargo-xwin`), and Microsoft's license terms apply to those files. `XWIN_ACCEPT_LICENSE=1` records that
acceptance. Linking uses `rust-lld`, so Homebrew LLVM isn't required. The local cross build has **no exe icon**,
because there's no `rc` compiler on macOS. Use `build.ps1` on Windows if the icon matters. Do not use `cargo-zigbuild` or the
`-gnu` target: it has a different ABI from the MSVC target that this build targets.

### Both at once (this is the supported path)

This is a private project: nothing is hosted on GitHub and there is no CI. One command on this Mac builds everything:

```sh
packaging/build-all.sh        # -> dist/DarkField-<ver>-macos.dmg, -macos.zip, -windows-x64.zip
```

Hand the files to testers directly. The Windows exe from this path has no embedded icon; for an icon, run
`packaging/windows/build.ps1` on a Windows machine. Run `cargo test --release` yourself before building.

## Installing (testers)

**macOS 11+ (Apple Silicon or Intel):** open the DMG and drag DarkField to Applications. The first launch is blocked
by Gatekeeper ("cannot be opened because Apple cannot check it for malicious software"). Use one of these workarounds:
- Right-click (Control-click) the app, choose **Open**, then **Open** again. You only need to do this once.
- Or run `xattr -dr com.apple.quarantine /Applications/DarkField.app` in Terminal.
- On macOS 15+ the right-click route may only offer "Done". In that case, try to open the app once, then go to
  **System Settings, Privacy & Security, Open Anyway**.

**Windows 10/11 x64:** unzip the folder and run `DarkField.exe`. SmartScreen shows "Windows protected your PC". Click
**More info**, then **Run anyway**. To uninstall, delete the folder; there is no installer.

## Reporting bugs (template)

```
DarkField version:   (file name of the download, e.g. 0.2.0-beta.1)
OS + version:         (e.g. macOS 14.5 on M2 / Windows 11 23H2, GPU)
What I did:           (step by step)
What I expected:
What happened:        (log panel text, screenshot)
Input file:           (CR2/FITS/XISF/TIFF, camera, dimensions; attach or link if possible)
Reproducible?         (always / sometimes / once)
```

## Known limitations of the beta builds

- macOS: the build is not notarised, so Gatekeeper prompts on first launch. The bundle id is a placeholder.
  `LSMinimumSystemVersion` is 11.0, which hasn't been tested on 11 or 12.
- Windows: the exe is unsigned, so SmartScreen warns. There's no installer, Start-menu shortcut, or file associations;
  it's a portable zip only. The Windows build has never been run by the maintainer (it is cross-built). It
  needs a GPU/driver with DirectX 12 or Vulkan (wgpu) or OpenGL; very old or VM GPUs may fail to open a window.
- Double-clicking an associated file on macOS doesn't open it yet: the app only reads a path from the command line,
  not Apple Events. Document types are declared, so "Open With" lists DarkField, but the file isn't loaded.
- No auto-update. Testers download each new beta manually.
