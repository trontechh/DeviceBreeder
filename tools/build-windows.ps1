# Build an x64 per-user installer using Rust MSVC and NSIS 3.
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    $nsis = (Get-Command makensis.exe -ErrorAction SilentlyContinue).Source
    if (-not $nsis) { $nsis = Join-Path ${env:ProgramFiles(x86)} 'NSIS\makensis.exe' }
    if (-not (Test-Path $nsis)) { throw 'Install NSIS 3 and run this script again.' }
    $version = (Select-String -Path desktop/Cargo.toml -Pattern '^version = "([^"]+)"').Matches[0].Groups[1].Value
    $target = 'x86_64-pc-windows-msvc'
    $out = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $PWD 'target' }
    New-Item -ItemType Directory -Force -Path dist/windows | Out-Null
    foreach ($crate in @('desktop', 'backend')) {
        cargo build --locked --release --target $target --target-dir $out --manifest-path "$crate/Cargo.toml"
        if ($LASTEXITCODE -ne 0) { throw "Failed to build $crate" }
    }
    foreach ($exe in @('devicebreeder-desktop.exe', 'devicebreeder.exe')) {
        Copy-Item (Join-Path $out "$target\release\$exe") "dist/windows/$exe" -Force
    }
    & $nsis "/DAPP_VERSION=$version" 'tools\windows.nsi'
    if ($LASTEXITCODE -ne 0) { throw 'NSIS packaging failed.' }
    Get-Item "dist/DeviceBreeder-$version-windows-x64-setup.exe"
} finally {
    Pop-Location
}
