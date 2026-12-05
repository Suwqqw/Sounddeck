$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root

Write-Host "=== Настройка VB-CABLE для Sounddeck ===" -ForegroundColor Cyan

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
public class MMDeviceEnumerator {}
[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDeviceEnumerator {
    int EnumAudioEndpoints(int dataFlow, int dwStateMask, out IntPtr ppDevices);
    int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice ppEndpoint);
}
[Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDevice {
    int Activate(ref Guid iid, int dwClsCtx, IntPtr pActivationParams, out IntPtr ppInterface);
    int OpenPropertyStore(int stgmAccess, out IntPtr ppProperties);
    int GetId([MarshalAs(UnmanagedType.LPWStr)] out string ppstrId);
}
[ComImport, Guid("870af99c-171d-4f9e-af0d-e63df40c2bc9")]
public class PolicyConfigClient {}
[Guid("f8679f50-850a-41cf-9c72-430f290290c8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IPolicyConfig {
    int Unused1(); int Unused2(); int Unused3(); int Unused4(); int Unused5();
    int Unused6(); int Unused7(); int Unused8(); int Unused9(); int Unused10();
    int SetDefaultEndpoint([MarshalAs(UnmanagedType.LPWStr)] string wszDeviceId, int eRole);
}
public class SounddeckAudioPolicy {
    public static string GetDefaultId(int flow) {
        var en = (IMMDeviceEnumerator)(new MMDeviceEnumerator());
        IMMDevice dev;
        string id;
        if (en.GetDefaultAudioEndpoint(flow, 0, out dev) != 0) return "";
        dev.GetId(out id);
        return id ?? "";
    }
    public static int SetDefault(string id) {
        if (string.IsNullOrEmpty(id)) return 1;
        var pc = (IPolicyConfig)(new PolicyConfigClient());
        return pc.SetDefaultEndpoint(id, 0) | pc.SetDefaultEndpoint(id, 1) | pc.SetDefaultEndpoint(id, 2);
    }
}
'@

function Find-HardwareEndpoint {
    param(
        [string]$Kind,
        [bool]$SkipStereoMix
    )
    $base = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\$Kind"
    $fallback = $null
    $prefix = if ($Kind -eq 'Render') { '0' } else { '1' }
    foreach ($k in (Get-ChildItem $base -ErrorAction SilentlyContinue)) {
        $state = (Get-ItemProperty $k.PSPath -ErrorAction SilentlyContinue).DeviceState
        if ($state -ne 1) { continue }
        $props = Get-ItemProperty (Join-Path $k.PSPath 'Properties') -ErrorAction SilentlyContinue
        $name = [string]$props.'{a45c254e-df1c-4efd-8020-67d146a850e0},2'
        $desc = [string]$props.'{b3f8fa53-0004-438e-9003-51a46e139bfc},6'
        $full = "$name $desc".ToLowerInvariant()
        $isCable = $full -match 'cable|vb-audio|voicemeeter'
        $isMix = $full -match 'стерео микшер|stereo mix'
        if (-not $isCable -and (-not $SkipStereoMix -or -not $isMix)) {
            $ep = "{0.0.$prefix.00000000}.$($k.PSChildName)"
            if ($full -match 'headphones|headset|microphone|usb|наушники|микрофон|динамики|speakers') {
                return @{ Id = $ep; Label = "$name ($desc)" }
            }
            if (-not $fallback) {
                $fallback = @{ Id = $ep; Label = "$name ($desc)" }
            }
        }
    }
    return $fallback
}

$preRender = [SounddeckAudioPolicy]::GetDefaultId(0)
$hwRender = Find-HardwareEndpoint -Kind 'Render' -SkipStereoMix $false
if (-not $preRender -and $hwRender) { $preRender = $hwRender.Id }
$preCap = [SounddeckAudioPolicy]::GetDefaultId(1)
$hwCapture = Find-HardwareEndpoint -Kind 'Capture' -SkipStereoMix $true
$restoreCap = if ($hwCapture) { $hwCapture.Id } else { $null }
if ($preCap) {
    $capGuid = ($preCap -replace '^.*\.', '')
    $capProps = Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\$capGuid\Properties" -ErrorAction SilentlyContinue
    $capTxt = ("$($capProps.'{a45c254e-df1c-4efd-8020-67d146a850e0},2') $($capProps.'{b3f8fa53-0004-438e-9003-51a46e139bfc},6')").ToLowerInvariant()
    if (-not ($capTxt -match 'cable|vb-audio|voicemeeter|стерео микшер|stereo mix')) {
        $restoreCap = $preCap
    }
}

Write-Host ("Наушники для защиты: " + ($(if ($hwRender) { $hwRender.Label } else { $preRender })))
Write-Host ("Микрофон для защиты: " + ($(if ($hwCapture) { $hwCapture.Label } else { 'текущий по умолчанию' })))

$drvDir = Join-Path $root 'data\drivers\vbcable'
New-Item -ItemType Directory -Force -Path $drvDir | Out-Null
$zipPath = Join-Path $drvDir 'VBCABLE_Driver_Pack.zip'
$extractDir = Join-Path $drvDir 'extracted'

$setupExe = $null
if (Test-Path $extractDir) {
    $setupExe = Get-ChildItem -Path $extractDir -Recurse -Filter 'VBCABLE_Setup_x64.exe' | Select-Object -First 1
}

if (-not $setupExe) {
    Write-Host "Скачиваю официальный драйвер VB-CABLE..." -ForegroundColor Yellow
    $urls = @(
        'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip',
        'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack43.zip'
    )
    $downloaded = $false
    foreach ($u in $urls) {
        try {
            Invoke-WebRequest -Uri $u -OutFile $zipPath -UseBasicParsing -TimeoutSec 25
            if ((Test-Path $zipPath) -and ((Get-Item $zipPath).Length -gt 100000)) {
                $downloaded = $true
                break
            }
        } catch {}
    }
    if (-not $downloaded) {
        throw "Не удалось скачать VB-CABLE с vb-audio.com"
    }
    if (Test-Path $extractDir) { Remove-Item $extractDir -Recurse -Force }
    Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force
    $setupExe = Get-ChildItem -Path $extractDir -Recurse -Filter 'VBCABLE_Setup_x64.exe' | Select-Object -First 1
}

if (-not $setupExe) {
    throw "Не найден VBCABLE_Setup_x64.exe"
}

Write-Host ""
Write-Host "Сейчас откроется окно UAC и установщик VB-CABLE:" -ForegroundColor Yellow
Write-Host "1. Подтвердите UAC (Да)."
Write-Host "2. В окне VB-CABLE нажмите Install Driver."
Write-Host "3. После завершения я сразу верну ваши наушники и микрофон по умолчанию."
Write-Host ""

$proc = Start-Process -FilePath $setupExe.FullName -WorkingDirectory $setupExe.DirectoryName -Verb RunAs -PassThru
$proc.WaitForExit()

Start-Sleep -Milliseconds 700
if ($preRender) {
    [void][SounddeckAudioPolicy]::SetDefault($preRender)
}
if ($restoreCap) {
    [void][SounddeckAudioPolicy]::SetDefault($restoreCap)
}

Write-Host "Наушники и микрофон по умолчанию защищены и восстановлены." -ForegroundColor Green

$cableIn = Get-PnpDevice -Class AudioEndpoint -Status OK -ErrorAction SilentlyContinue |
    Where-Object { $_.FriendlyName -match 'CABLE Input' } |
    Select-Object -First 1

$libPath = Join-Path $root 'data\library.json'
if ($cableIn -and (Test-Path $libPath)) {
    try {
        $lib = Get-Content $libPath -Encoding UTF8 -Raw | ConvertFrom-Json
        $lib.settings.secondary_device = $cableIn.FriendlyName
        $lib.settings.mic_passthrough = $true
        $lib.settings.primary_volume = 100
        $lib.settings.mic_device = ''
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText((Resolve-Path $libPath).Path, ($lib | ConvertTo-Json -Depth 10), $utf8NoBom)
        Write-Host ("Sounddeck настроен на кабель: " + $cableIn.FriendlyName) -ForegroundColor Green
    } catch {
        Write-Warning "Не удалось обновить library.json: $($_.Exception.Message)"
    }
}

Write-Host ""
if ($cableIn) {
    Write-Host "ГОТОВО! В Discord (Голос и видео -> Устройство ввода) выберите CABLE Output," -ForegroundColor Cyan
    Write-Host "а затем запустите Sounddeck с ярлыка на Рабочем столе." -ForegroundColor Cyan
} else {
    Write-Host "Драйвер ещё не активировался в системе — перезагрузите ПК, а затем откройте Sounddeck." -ForegroundColor Yellow
}
