@echo off
setlocal
cd /d "%~dp0"
chcp 65001 >nul
if exist ".cargo\bin\cargo.exe" (
    set "RUSTUP_HOME=%CD%\.rustup"
    set "CARGO_HOME=%CD%\.cargo"
    set "PATH=%CD%\.cargo\bin;%PATH%"
)
cargo build --release --locked
if errorlevel 1 exit /b 1
copy /y "target\release\samsung-video.exe" "SamsungVideoMetadataTransfer.exe" >nul
if errorlevel 1 exit /b 1
echo SamsungVideoMetadataTransfer.exe
