@echo off
chcp 65001 >nul
cd /d "%~dp0"

if not exist "%~dp0Sounddeck.exe" (
    echo [i] Sounddeck.exe не найден, скачиваю готовый релиз...
    powershell -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; try { Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/Suwqqw/Sounddeck/releases/latest/download/Sounddeck.exe' -OutFile '%~dp0Sounddeck.exe' } catch { exit 1 }"
)

if not exist "%~dp0Sounddeck.exe" (
    where cargo >nul 2>nul
    if errorlevel 1 (
        echo [!] Не удалось скачать Sounddeck.exe и Rust ^(cargo^) не установлен.
        echo Скачайте готовый архив с https://github.com/Suwqqw/Sounddeck/releases/latest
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
