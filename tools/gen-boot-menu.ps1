# 生成 ISOLINUX vesamenu 的底图 assets/boot/menu-bg.png（1024×768，黑底 + 居中 logo + 品牌字）。
# 用法：pwsh -File tools/gen-boot-menu.ps1
Add-Type -AssemblyName System.Drawing

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$logoPath = Join-Path $root 'assets\boot\logo.png'
$outPath  = Join-Path $root 'assets\boot\menu-bg.png'

if (-not (Test-Path $logoPath)) { throw "缺 $logoPath（先跑 tools/gen-boot-logo）" }

$W = 1024; $H = 768
$bmp = New-Object System.Drawing.Bitmap($W, $H, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
$g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
$g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
$g.Clear([System.Drawing.Color]::Black)

# logo：200px，y=210
$logoSize = 200
$logo = [System.Drawing.Image]::FromFile($logoPath)
$g.DrawImage($logo, [int](($W - $logoSize) / 2), 210, $logoSize, $logoSize)
$logo.Dispose()

$center = New-Object System.Drawing.StringFormat
$center.Alignment = [System.Drawing.StringAlignment]::Center
$center.LineAlignment = [System.Drawing.StringAlignment]::Center

function Draw-Text($text, $fontName, $size, $style, $color, $y, $h) {
  $font = New-Object System.Drawing.Font($fontName, $size, $style)
  $brush = New-Object System.Drawing.SolidBrush($color)
  $rect = New-Object System.Drawing.RectangleF(0, $y, $W, $h)
  $g.DrawString($text, $font, $brush, $rect, $center)
  $brush.Dispose(); $font.Dispose()
}

$white = [System.Drawing.Color]::FromArgb(255, 245, 245, 247)
$grey  = [System.Drawing.Color]::FromArgb(255, 150, 150, 155)
$dim   = [System.Drawing.Color]::FromArgb(255, 100, 100, 105)

Draw-Text 'Aqua DE' 'Segoe UI Light' 46 ([System.Drawing.FontStyle]::Regular) $white 434 62
Draw-Text 'Live desktop' 'Segoe UI Light' 20 ([System.Drawing.FontStyle]::Regular) $grey 500 32

$pen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 52, 52, 56), 1)
$g.DrawLine($pen, 392, 560, 632, 560)
$pen.Dispose()

Draw-Text 'Aqua DE Live · 所有数据只在内存里，关机即消失' 'Microsoft YaHei' 14 ([System.Drawing.FontStyle]::Regular) $dim 734 24

$g.Dispose()
$flat = $bmp.Clone((New-Object System.Drawing.Rectangle(0, 0, $W, $H)), [System.Drawing.Imaging.PixelFormat]::Format24bppRgb)
$bmp.Dispose()
$flat.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
$flat.Dispose()
Write-Output "写出 $outPath ($((Get-Item $outPath).Length) B)"
