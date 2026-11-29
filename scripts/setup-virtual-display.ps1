# PenBridge 16:10 Virtual Display Preset Helper (Galaxy Tab S12+)
# Configures Virtual-Display-Driver (VirtualDrivers/Virtual-Display-Driver)
# with native 2800x1752 @ 120Hz and 1920x1200 @ 120Hz presets.

$ErrorActionPreference = "Stop"

Write-Host "[PenBridge] Checking Virtual Display Driver installation..." -ForegroundColor Cyan

$vddDirs = @(
    "C:\VirtualDisplayDriver",
    "C:\IddSampleDriver",
    "$env:ProgramFiles\Virtual Display Driver",
    "$env:ProgramFiles\MttVDD"
)

$foundDir = $vddDirs | Where-Object { Test-Path $_ } | Select-Object -First 1

if (-not $foundDir) {
    Write-Host ""
    Write-Host "Virtual Display Driver가 아직 설치되지 않았습니다." -ForegroundColor Yellow
    Write-Host "1) 아래 공식 GitHub 릴리스에서 최신 Virtual-Display-Driver를 설치해 주세요:"
    Write-Host "   https://github.com/VirtualDrivers/Virtual-Display-Driver/releases" -ForegroundColor Green
    Write-Host "2) 설치 후 이 스크립트를 다시 실행하면 2800x1752 @ 120Hz (16:10) 프리셋이 자동 적용됩니다."
    exit 0
}

Write-Host "[PenBridge] Found Virtual Display Driver at: $foundDir" -ForegroundColor Green

$xmlPath = Join-Path $foundDir "vdd_settings.xml"
$optPath = Join-Path $foundDir "option.txt"

if (Test-Path $xmlPath) {
    $content = Get-Content $xmlPath -Raw
    if ($content -notmatch "2800") {
        $backup = "$xmlPath.penbridge.bak"
        Copy-Item $xmlPath $backup -Force
        $inject = @"
        <resolution>
            <width>2800</width>
            <height>1752</height>
            <refresh_rate>120</refresh_rate>
        </resolution>
        <resolution>
            <width>1920</width>
            <height>1200</height>
            <refresh_rate>120</refresh_rate>
        </resolution>
"@
        $updated = $content -replace "(</resolutions>)", "$inject`r`n`$1"
        Set-Content -Path $xmlPath -Value $updated -Encoding UTF8
        Write-Host "[PenBridge] Added 2800x1752@120Hz & 1920x1200@120Hz to $xmlPath (backup: $backup)" -ForegroundColor Green
    } else {
        Write-Host "[PenBridge] 2800x1752 preset already exists in $xmlPath" -ForegroundColor Cyan
    }
} elseif (Test-Path $optPath) {
    $lines = Get-Content $optPath
    if (-not ($lines -match "2800,\s*1752")) {
        Copy-Item $optPath "$optPath.penbridge.bak" -Force
        Add-Content -Path $optPath -Value "`r`n2800, 1752, 120`r`n2800, 1752, 60`r`n1920, 1200, 120"
        Write-Host "[PenBridge] Added 2800x1752@120Hz presets to $optPath" -ForegroundColor Green
    } else {
        Write-Host "[PenBridge] 2800x1752 preset already exists in $optPath" -ForegroundColor Cyan
    }
} else {
    Write-Host "[PenBridge] Config file (vdd_settings.xml / option.txt) not found in $foundDir." -ForegroundColor Yellow
    Write-Host "드라이버 설정 UI에서 2800x1752 @ 120Hz 또는 1920x1200 @ 120Hz를 직접 추가해 주세요."
}

Write-Host ""
Write-Host "[PenBridge] 완료! Windows 디스플레이 설정에서 3번 모니터를 '확장' 및 120Hz로 설정한 뒤 PenBridge 트레이에서 선택하세요." -ForegroundColor Cyan
