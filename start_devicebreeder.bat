@echo off
setlocal
cd /d "%~dp0" || exit /b 1
if /I "%~1"=="--server" goto server
if not "%~1"=="" goto cli
if exist "dist\devicebreeder-desktop.exe" (
    "dist\devicebreeder-desktop.exe"
) else (
    where cargo >nul 2>&1 || goto missing
    cargo run --locked --release --manifest-path desktop\Cargo.toml
)
exit /b %errorlevel%

:cli
if exist "dist\devicebreeder.exe" (
    "dist\devicebreeder.exe" %*
) else (
    where cargo >nul 2>&1 || goto missing
    cargo run --locked --release --manifest-path backend\Cargo.toml -- %*
)
exit /b %errorlevel%

:server
if exist "dist\devicebreeder.exe" (
    "dist\devicebreeder.exe" serve %2 %3 %4 %5 %6 %7 %8 %9
) else (
    where cargo >nul 2>&1 || goto missing
    cargo run --locked --release --manifest-path backend\Cargo.toml -- serve %2 %3 %4 %5 %6 %7 %8 %9
)
exit /b %errorlevel%

:missing
echo Building DeviceBreeder requires Rust 1.95+ and Cargo. See README.md or https://rustup.rs/. 1>&2
exit /b 1
