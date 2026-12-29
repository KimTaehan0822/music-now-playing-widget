# Builds dist/MusicNowPlayingWidget-v<version>.zip: a single exe plus docs and licenses.
# The version is the one in Cargo.toml.
param([string]$Dist)
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
if (-not $Dist) { $Dist = Join-Path $root "dist" }
$version = [regex]::Match((Get-Content (Join-Path $root "Cargo.toml") -Raw), '(?m)^version = "(.+?)"').Groups[1].Value
if (-not $version) { throw "No version in Cargo.toml" }
$out = Join-Path $Dist "MusicNowPlayingWidget"
$zip = Join-Path $Dist "MusicNowPlayingWidget-v$version.zip"

# These replace the flags in .cargo\config.toml: the C runtime goes inside the exe, and this PC's folder names stay out of it.
$env:CARGO_ENCODED_RUSTFLAGS = @("-Ctarget-feature=+crt-static", "--remap-path-prefix=$env:USERPROFILE=~") -join [char]0x1f
# Set CARGO_TARGET_DIR when the exe in target\release is running and can't be replaced.
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
cargo build --release --locked --manifest-path (Join-Path $root "Cargo.toml") --target-dir $target
$env:CARGO_ENCODED_RUSTFLAGS = $null
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item (Join-Path $target "release\MusicNowPlayingWidget.exe") $out
Copy-Item (Join-Path $root "README.md"), (Join-Path $root "README.ko.md"), (Join-Path $root "README.ja.md"), (Join-Path $root "LICENSE") $out
Copy-Item (Join-Path $root "licenses") $out -Recurse
Copy-Item (Join-Path $root "docs\manual\*.pdf") $out
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $out "*") -DestinationPath $zip
Get-ChildItem $out | Format-Table Name, Length
Write-Host "Created $zip ($([math]::Round((Get-Item $zip).Length / 1MB, 1)) MB)"
