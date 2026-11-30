# Build the Windows portable beta zip: DarkField-<ver>-windows-x64.zip (DarkField.exe + README-BETA.txt).
# Run on Windows with the MSVC toolchain (CI: windows-latest).  Usage: pwsh packaging/windows/build.ps1 [-Dist dist]
# The exe icon is embedded with the Windows SDK's rc.exe + a linker arg, so no build.rs or extra crate is needed.
param([string]$Dist = "dist")
$ErrorActionPreference = "Stop"
$Root = Resolve-Path "$PSScriptRoot/../.."
$Version = (Select-String -Path "$Root/Cargo.toml" -Pattern '^version\s*=\s*"(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$Root/target" }
New-Item -ItemType Directory -Force $Dist | Out-Null
$Dist = Resolve-Path $Dist

# Static CRT: no VCRUNTIME140.dll needed on testers' machines.
$env:RUSTFLAGS = "-C target-feature=+crt-static"
$extra = @()
$ico = "$Root/assets/brand/icon.ico"
$rc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\rc.exe" -ErrorAction SilentlyContinue |
      Sort-Object FullName -Descending | Select-Object -First 1
if ((Test-Path $ico) -and $rc) {
    $res = "$TargetDir/darkfield-icon.res"
    New-Item -ItemType Directory -Force $TargetDir | Out-Null
    Push-Location "$Root/packaging/windows"
    & $rc.FullName /nologo /fo $res darkfield.rc
    if ($LASTEXITCODE) { throw "rc.exe failed" }
    Pop-Location
    $extra = @("--", "-C", "link-arg=$res")
} else {
    Write-Warning "icon.ico or rc.exe not found; exe will have the default icon"
}
cargo rustc --profile dist --bin darkfield --manifest-path "$Root/Cargo.toml" @extra
if ($LASTEXITCODE) { throw "cargo build failed" }

$stage = Join-Path $Dist "DarkField-$Version-windows-x64"
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory $stage | Out-Null
Copy-Item "$TargetDir/dist/darkfield.exe" "$stage/DarkField.exe"
Copy-Item "$Root/packaging/README-BETA.txt" $stage
$zip = "$stage.zip"
Remove-Item -Force $zip -ErrorAction SilentlyContinue
Compress-Archive -Path $stage -DestinationPath $zip
Write-Host "built: $zip"
