@echo off
chcp 65001 >nul
title Настройка VB-CABLE для Sounddeck (с защитой наушников и микрофона)
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install_vbcable_safe.ps1"
echo.
pause
