DarkField - BETA BUILD
=======================

BETA NOTICE: this is pre-release software for testing. It may crash, produce
wrong results, or change file formats between builds. Always work on COPIES of
your data. Output from beta builds is not guaranteed to be reproducible later.

Install
-------
macOS (11 Big Sur or later, Apple Silicon and Intel):
  1. Open the .dmg and drag DarkField into Applications.
  2. The build is not notarised by Apple, so the first launch is blocked.
     Either right-click (Control-click) DarkField in Applications -> Open -> Open,
     or, in Terminal:   xattr -dr com.apple.quarantine /Applications/DarkField.app
     On macOS 15+, if there is no "Open" button: try to open it once, then go to
     System Settings -> Privacy & Security -> "Open Anyway".

Windows (10/11, 64-bit):
  1. Unzip the whole folder somewhere you can write (e.g. Documents\DarkField).
  2. Run DarkField.exe. SmartScreen will say "Windows protected your PC" because
     the build is unsigned: click "More info" -> "Run anyway".
  No installer: to uninstall, delete the folder.

Reporting bugs
--------------
Send the following (copy this template):

  DarkField version:   (from the download file name, e.g. 0.2.0-beta.1)
  OS + version:         (e.g. macOS 14.5 on M2 / Windows 11 23H2)
  What I did:           (step by step)
  What I expected:
  What happened:        (error text from the log panel, screenshot)
  Input file:           (type: CR2/FITS/XISF/TIFF, camera, size; share it if you can)
  Reproducible?         (always / sometimes / once)
