@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"

echo === Sounddeck Auto Setup ===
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
    echo Сборка Sounddeck ^(Release^)...
    cargo build --release
    if errorlevel 1 (
        echo [!] Ошибка сборки.
        pause
        exit /b 1
    )
    copy /Y "%~dp0target\release\sounddeck.exe" "%~dp0Sounddeck.exe" >nul
)

powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\setup.ps1"
echo.
set /p DO_VC="Установить или настроить VB-CABLE для Discord/игр сейчас? [y/N]: "
if /I "%DO_VC%"=="y" goto do_vc
if /I "%DO_VC%"=="yes" goto do_vc
if /I "%DO_VC%"=="д" goto do_vc
if /I "%DO_VC%"=="да" goto do_vc
goto after_vc
:do_vc
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install_vbcable_safe.ps1"
:after_vc

start "" /D "%~dp0" "%~dp0Sounddeck.exe"
