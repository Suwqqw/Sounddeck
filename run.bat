@echo off
chcp 65001 >nul
cd /d "%~dp0"

if not exist "%~dp0Sounddeck.exe" (
    where cargo >nul 2>nul
    if errorlevel 1 (
        echo Rust (cargo) не найден. Установите с https://rustup.rs/ или запустите setup.bat.
        pause
        exit /b 1
    )
    cargo build --release
    if errorlevel 1 (
        pause
        exit /b 1
    )
    copy /Y "%~dp0target\release\sounddeck.exe" "%~dp0Sounddeck.exe" >nul
)

start "" /D "%~dp0" "%~dp0Sounddeck.exe"
