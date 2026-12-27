# Keep the desktop leaf and the original Folio IDE tree separate.
param([string]$Output = (Join-Path $PSScriptRoot '..\electron\build\leaf'))
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$leaf = [Drawing.Drawing2D.GraphicsPath]::new()
$leaf.AddBezier(43,201,13,112,82,70,151,58)
$leaf.AddBezier(151,58,194,50,215,34,234,13)
$leaf.AddBezier(234,13,237,145,177,221,75,213)
$leaf.AddBezier(75,213,53,211,46,226,36,244)
$leaf.AddBezier(36,244,28,257,9,247,17,232)
$leaf.AddBezier(17,232,23,219,33,206,43,201)
$leaf.CloseFigure()
$vein = [Drawing.Drawing2D.GraphicsPath]::new()
$vein.AddBezier(38,215,66,130,145,129,205,68)
$vein.AddBezier(205,68,163,131,86,148,57,217)
$vein.CloseFigure()
$brush = [Drawing.Drawing2D.LinearGradientBrush]::new(
    [Drawing.Point]::new(10,252), [Drawing.Point]::new(245,4),
    [Drawing.Color]::FromArgb(12,119,80), [Drawing.Color]::FromArgb(50,185,100))
$sizes = @(16,20,24,32,40,48,64,96,128,256)
function Write-FolioIconSet([string]$Directory, [string]$Name, [Drawing.Image]$Tree) {
    [IO.Directory]::CreateDirectory($Directory) | Out-Null
    $frames = @{}
    foreach ($size in ($sizes + @(70,150))) {
        $bitmap = [Drawing.Bitmap]::new($size,$size)
        $g = [Drawing.Graphics]::FromImage($bitmap)
        $g.SmoothingMode = 'AntiAlias'
        if ($Tree) {
            $g.InterpolationMode = 'HighQualityBicubic'
            $g.PixelOffsetMode = 'HighQuality'
            $g.DrawImage($Tree, 0, 0, $size, $size)
        } else {
            $g.ScaleTransform(($size/256.0),($size/256.0))
            $g.FillPath($brush,$leaf)
            $g.CompositingMode = 'SourceCopy'
            $g.FillPath([Drawing.Brushes]::Transparent,$vein)
        }
        $stream = [IO.MemoryStream]::new()
        $bitmap.Save($stream,[Drawing.Imaging.ImageFormat]::Png)
        $frames[$size] = $stream.ToArray()
        if ($size -in @(70,150,256)) {
            [IO.File]::WriteAllBytes((Join-Path $Directory "$Name-$size.png"),$frames[$size])
        }
        $stream.Dispose()
        $g.Dispose()
        $bitmap.Dispose()
    }
    $writer = [IO.BinaryWriter]::new([IO.File]::Create((Join-Path $Directory "folio-$Name.ico")))
    try {
        $writer.Write([uint16]0)
        $writer.Write([uint16]1)
        $writer.Write([uint16]$sizes.Count)
        $offset = 6 + 16 * $sizes.Count
        foreach ($size in $sizes) {
            $writer.Write([byte]($size % 256))
            $writer.Write([byte]($size % 256))
            $writer.Write([uint16]0)
            $writer.Write([uint16]1)
            $writer.Write([uint16]32)
            $writer.Write([uint32]$frames[$size].Length)
            $writer.Write([uint32]$offset)
            $offset += $frames[$size].Length
        }
        foreach ($size in $sizes) { $writer.Write([byte[]]$frames[$size]) }
    } finally { $writer.Dispose() }

}

$tree = [Drawing.Image]::FromFile((Join-Path $PSScriptRoot '..\electron\ide-extension\folio-ide-icon.png'))
try {
    Write-FolioIconSet $Output 'leaf' $null
    Write-FolioIconSet (Join-Path (Split-Path $Output) 'ide-tree') 'tree' $tree
} finally {
    $tree.Dispose()
    $brush.Dispose()
    $leaf.Dispose()
    $vein.Dispose()
}
