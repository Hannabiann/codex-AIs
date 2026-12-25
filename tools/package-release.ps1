param(
    [Parameter(Mandatory = $true)]
    [string] $Version,
    [string] $Binary = "target\release\codex-AIs.exe"
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$binaryPath = Join-Path $repo $Binary
if (!(Test-Path -LiteralPath $binaryPath -PathType Leaf)) {
    throw "Windows binary not found: $binaryPath"
}

$dist = Join-Path $repo "dist\$Version"
$temporary = Join-Path $env:TEMP ("codex-release-" + [guid]::NewGuid())
$source = Join-Path $temporary 'source'
$windows = Join-Path $temporary 'windows'
New-Item -ItemType Directory -Path $source,$windows | Out-Null
try {
    # Do not pipe a tar stream through PowerShell. Windows PowerShell can
    # transcode binary pipeline data and produce a damaged archive. Ask git
    # to write the archive directly, then expand it as a ZIP.
    $sourceZip = Join-Path $temporary 'source.zip'
    git -C $repo archive --format=zip --output=$sourceZip HEAD
    if ($LASTEXITCODE -ne 0) { throw 'Unable to create source archive' }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::ExtractToDirectory($sourceZip, $source)

    foreach ($name in @('CHANGELOG.md','LICENSE','NOTICE','README.md','THIRD_PARTY_LICENSES.md')) {
        Copy-Item (Join-Path $source $name) (Join-Path $windows $name) -Force
    }
    Copy-Item (Join-Path $source 'docs') (Join-Path $windows 'docs') -Recurse -Force
    New-Item -ItemType Directory -Path (Join-Path $windows 'assets') -Force | Out-Null
    Copy-Item (Join-Path $source 'assets\codex-AIs.ico') (Join-Path $windows 'assets\codex-AIs.ico') -Force
    Copy-Item (Join-Path $source 'assets\codex-AIs.png') (Join-Path $windows 'assets\codex-AIs.png') -Force
    foreach ($name in @(
        'vendor\duktape\AUTHORS.rst',
        'vendor\duktape\CODEX-CHANGES.md',
        'vendor\duktape\LICENSE.txt',
        'vendor\libxml2\CODEX-CHANGES.md',
        'vendor\libxml2\Copyright',
        'vendor\libxslt\CODEX-CHANGES.md',
        'vendor\libxslt\Copyright'
    )) {
        $destination = Join-Path $windows $name
        New-Item -ItemType Directory -Path (Split-Path -Parent $destination) -Force | Out-Null
        Copy-Item (Join-Path $source $name) $destination -Force
    }
    Copy-Item $binaryPath (Join-Path $windows 'codex-AIs.exe') -Force

    New-Item -ItemType Directory -Path $dist -Force | Out-Null
    Remove-Item (Join-Path $dist '*') -Recurse -Force -ErrorAction SilentlyContinue
    $gitZip = Join-Path $dist "codex-AIs-$Version-git.zip"
    $windowsZip = Join-Path $dist "codex-AIs-$Version-windows-x86_64.zip"
    git -C $repo archive --format=zip --output=$gitZip HEAD
    if ($LASTEXITCODE -ne 0) { throw 'Unable to create source ZIP' }
    Compress-Archive -Path (Join-Path $windows '*') -DestinationPath $windowsZip -CompressionLevel Optimal
    Copy-Item $binaryPath (Join-Path $dist 'codex-AIs.exe') -Force
    $sums = Get-ChildItem $dist -File | Where-Object Name -ne 'SHA256SUMS' | Sort-Object Name |
        ForEach-Object { "$((Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant())  $($_.Name)" }
    [IO.File]::WriteAllLines((Join-Path $dist 'SHA256SUMS'), $sums, [Text.UTF8Encoding]::new($false))
    Get-ChildItem $dist -File | Select-Object Name,Length
    Get-Content (Join-Path $dist 'SHA256SUMS')
}
finally {
    Remove-Item $temporary -Recurse -Force -ErrorAction SilentlyContinue
}
