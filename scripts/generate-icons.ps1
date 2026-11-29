# Generates PenBridge Windows .ico, 32x32 BGRA tray bitmap, and Android launcher icons
# from a high-resolution source logo image.
param(
    [Parameter(Mandatory = $true)]
    [string]$SourceImage
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent $PSScriptRoot
$assetsDir = Join-Path $root "assets"
$resDir = Join-Path $root "android\app\src\main\res"
New-Item -ItemType Directory -Path $assetsDir -Force | Out-Null

$src = [System.Drawing.Image]::FromFile($SourceImage)

function New-ResizedBitmap([System.Drawing.Image]$img, [int]$size, [bool]$roundedMask) {
    $bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    if ($roundedMask) {
        $path = New-Object System.Drawing.Drawing2D.GraphicsPath
        $r = [float]([Math]::Max(2.0, $size * 0.22))
        $d = $r * 2.0
        $path.AddArc(0, 0, $d, $d, 180, 90)
        $path.AddArc($size - $d, 0, $d, $d, 270, 90)
        $path.AddArc($size - $d, $size - $d, $d, $d, 0, 90)
        $path.AddArc(0, $size - $d, $d, $d, 90, 90)
        $path.CloseFigure()
        $g.SetClip($path)
        $g.DrawImage($img, 0, 0, $size, $size)
        $g.ResetClip()
        $path.Dispose()
    } else {
        $g.DrawImage($img, 0, 0, $size, $size)
    }
    $g.Dispose()
    return $bmp
}

# 1. Master 1024x1024 PNG
$master = New-ResizedBitmap $src 1024 $false
$master.Save((Join-Path $assetsDir "penbridge-logo.png"), [System.Drawing.Imaging.ImageFormat]::Png)
$master.Dispose()

# 2. Multi-resolution PNG-compressed Windows .ico (16, 24, 32, 48, 64, 128, 256) with rounded corners
$icoSizes = @(16, 24, 32, 48, 64, 128, 256)
$pngBlobs = @()
foreach ($sz in $icoSizes) {
    $bmp = New-ResizedBitmap $src $sz $true
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $pngBlobs += ,($ms.ToArray())
    $ms.Dispose()
    $bmp.Dispose()
}

$icoPath = Join-Path $assetsDir "penbridge.ico"
$fs = [System.IO.File]::Create($icoPath)
$bw = New-Object System.IO.BinaryWriter($fs)
$bw.Write([UInt16]0)                   # idReserved
$bw.Write([UInt16]1)                   # idType = ICO
$bw.Write([UInt16]$icoSizes.Count)     # idCount

$offset = 6 + (16 * $icoSizes.Count)
for ($i = 0; $i -lt $icoSizes.Count; $i++) {
    $sz = $icoSizes[$i]
    $dimByte = if ($sz -ge 256) { [byte]0 } else { [byte]$sz }
    $blob = $pngBlobs[$i]
    $bw.Write($dimByte)                # bWidth
    $bw.Write($dimByte)                # bHeight
    $bw.Write([byte]0)                 # bColorCount
    $bw.Write([byte]0)                 # bReserved
    $bw.Write([UInt16]1)               # wPlanes
    $bw.Write([UInt16]32)              # wBitCount
    $bw.Write([UInt32]$blob.Length)    # dwBytesInRes
    $bw.Write([UInt32]$offset)         # dwImageOffset
    $offset += $blob.Length
}
foreach ($blob in $pngBlobs) {
    $bw.Write($blob)
}
$bw.Close()
$fs.Close()

# 3. Raw 32x32 BGRA pixels for embedded Windows System Tray icon
$trayBmp = New-ResizedBitmap $src 32 $true
$bgra = New-Object byte[] (32 * 32 * 4)
for ($y = 0; $y -lt 32; $y++) {
    for ($x = 0; $x -lt 32; $x++) {
        $c = $trayBmp.GetPixel($x, $y)
        $idx = ($y * 32 + $x) * 4
        $bgra[$idx] = $c.B
        $bgra[$idx + 1] = $c.G
        $bgra[$idx + 2] = $c.R
        $bgra[$idx + 3] = $c.A
    }
}
[System.IO.File]::WriteAllBytes((Join-Path $assetsDir "tray-32.bgra"), $bgra)
$trayBmp.Dispose()

# 4. Android Adaptive Foreground (432x432 with safe-zone inset so OS squircle/circle never clips artwork)
$nodpiDir = Join-Path $resDir "drawable-nodpi"
New-Item -ItemType Directory -Path $nodpiDir -Force | Out-Null
$fg = New-Object System.Drawing.Bitmap(432, 432, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$gFg = [System.Drawing.Graphics]::FromImage($fg)
$gFg.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
$gFg.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
$gFg.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
$gFg.Clear([System.Drawing.Color]::FromArgb(255, 11, 14, 20))
# Fit full artwork inside 340x340 centered within 432x432 adaptive canvas (leaves generous mask margin)
$inset = 46
$gFg.DrawImage($src, $inset, $inset, 432 - 2 * $inset, 432 - 2 * $inset)
$gFg.Dispose()
$fg.Save((Join-Path $nodpiDir "ic_launcher_fg.png"), [System.Drawing.Imaging.ImageFormat]::Png)
$fg.Dispose()

# 5. Android Multi-density legacy/fallback mipmap icons
$densities = @{
    "mipmap-mdpi"    = 48
    "mipmap-hdpi"    = 72
    "mipmap-xhdpi"   = 96
    "mipmap-xxhdpi"  = 144
    "mipmap-xxxhdpi" = 192
}
foreach ($kv in $densities.GetEnumerator()) {
    $dDir = Join-Path $resDir $kv.Key
    New-Item -ItemType Directory -Path $dDir -Force | Out-Null
    $bmp = New-ResizedBitmap $src $kv.Value $true
    $bmp.Save((Join-Path $dDir "ic_launcher.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Save((Join-Path $dDir "ic_launcher_round.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}

$src.Dispose()
Write-Host "[PenBridge] Generated all Windows ICO, Tray BGRA, and Android launcher icons successfully." -ForegroundColor Green
