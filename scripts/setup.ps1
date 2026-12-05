$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$desktop = [Environment]::GetFolderPath('Desktop')
$exePath = Join-Path $root 'Sounddeck.exe'
$batVc = Join-Path $root 'install_vbcable_safe.bat'
$icoPath = Join-Path $root 'assets\app.ico'

$wsh = New-Object -ComObject WScript.Shell

if (Test-Path $exePath) {
    $sc = $wsh.CreateShortcut((Join-Path $desktop 'Sounddeck.lnk'))
    $sc.TargetPath = $exePath
    $sc.WorkingDirectory = $root
    $sc.IconLocation = if (Test-Path $icoPath) { "$icoPath,0" } else { "$exePath,0" }
    $sc.Description = 'Sounddeck Offline Soundpad'
    $sc.Save()
    Write-Host "Создан ярлык на Рабочем столе: Sounddeck.lnk" -ForegroundColor Green
}

if (Test-Path $batVc) {
    $sc2 = $wsh.CreateShortcut((Join-Path $desktop 'Настройка VB-CABLE для Sounddeck.lnk'))
    $sc2.TargetPath = $batVc
    $sc2.WorkingDirectory = $root
    if (Test-Path $icoPath) { $sc2.IconLocation = "$icoPath,0" }
    $sc2.Description = 'Безопасная установка VB-CABLE для Sounddeck'
    $sc2.Save()
    Write-Host "Создан ярлык на Рабочем столе: Настройка VB-CABLE для Sounddeck.lnk" -ForegroundColor Green
}

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class SounddeckShellNotify {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(int wEventId, int uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
'@ -ErrorAction SilentlyContinue
[SounddeckShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)
