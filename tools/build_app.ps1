# Builds Dory.exe into the project folder. Needs Rust (MSVC) and Bun.
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot
$app = Join-Path $root "app"
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
# Keep the builder's user name and folders out of the exe. (0x1f separates flags, so spaces are safe.)
$env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$app=app") -join [char]0x1f
Push-Location $app
try {
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw "build failed" }
    $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
} finally { Pop-Location }
Copy-Item (Join-Path $target "release\dory.exe") (Join-Path $root "Dory.exe")
Write-Host "built $root\Dory.exe"
