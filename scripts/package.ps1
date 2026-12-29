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

# From the project folder: .cargo\config.toml there puts the C runtime inside the exe.
Push-Location $root
try { cargo build --release --locked } finally { Pop-Location }
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item (Join-Path $root "target\release\MusicNowPlayingWidget.exe") $out
Copy-Item (Join-Path $root "README.md"), (Join-Path $root "README.ko.md"), (Join-Path $root "README.ja.md"), (Join-Path $root "LICENSE") $out
Copy-Item (Join-Path $root "licenses") $out -Recurse
Copy-Item (Join-Path $root "docs\manual\*.pdf") $out
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $out "*") -DestinationPath $zip
Get-ChildItem $out | Format-Table Name, Length
Write-Host "Created $zip ($([math]::Round((Get-Item $zip).Length / 1MB, 1)) MB)"
