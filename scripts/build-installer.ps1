[CmdletBinding()]
param(
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version,

    [ValidateSet('none', 'patch', 'minor', 'major')]
    [string]$Bump = 'none',

    [string]$IsccPath = $env:INNO_SETUP_ISCC,

    [switch]$SkipTests
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$cargoToml = Join-Path $root 'Cargo.toml'
$issFile = Join-Path $root 'packaging\LiteShot.iss'

$cargoText = [IO.File]::ReadAllText($cargoToml)
$versionRegex = '(?ms)^\[package\]\s*\r?\n(?:(?!^\[).)*?^(version\s*=\s*")([^"\r\n]+)(")'
$versionMatch = [regex]::Match($cargoText, $versionRegex)
if (-not $versionMatch.Success) {
    throw "Could not read [package] version from $cargoToml"
}

$currentVersion = $versionMatch.Groups[2].Value
$targetVersion = $currentVersion

if ($Bump -ne 'none' -and $PSBoundParameters.ContainsKey('Version')) {
    throw 'Specify either -Version or -Bump, not both.'
}

if ($Bump -ne 'none') {
    $parts = $currentVersion.Split('.')
    if ($parts.Count -ne 3) {
        throw "Current version is not major.minor.patch: $currentVersion"
    }

    $major = [int]$parts[0]
    $minor = [int]$parts[1]
    $patch = [int]$parts[2]

    switch ($Bump) {
        'patch' { $patch++ }
        'minor' { $minor++; $patch = 0 }
        'major' { $major++; $minor = 0; $patch = 0 }
    }
    $targetVersion = "$major.$minor.$patch"
}
elseif ($PSBoundParameters.ContainsKey('Version')) {
    $targetVersion = $Version
}

if ($targetVersion -notmatch '^\d+\.\d+\.\d+$') {
    throw "Invalid version '$targetVersion'. Expected major.minor.patch, for example 0.1.1."
}
if ([version]$targetVersion -lt [version]$currentVersion) {
    throw "Version cannot decrease from $currentVersion to $targetVersion."
}

if ($targetVersion -ne $currentVersion) {
    $group = $versionMatch.Groups[2]
    $cargoText = $cargoText.Substring(0, $group.Index) + $targetVersion + $cargoText.Substring($group.Index + $group.Length)
    [IO.File]::WriteAllText($cargoToml, $cargoText, [Text.UTF8Encoding]::new($false))
    Write-Host "Bumped Cargo package version: $currentVersion -> $targetVersion"
}

function Resolve-Iscc {
    param([string]$ExplicitPath)

    if ($ExplicitPath) {
        if (Test-Path -LiteralPath $ExplicitPath -PathType Leaf) {
            return (Resolve-Path -LiteralPath $ExplicitPath).Path
        }
        throw "ISCC.exe not found at: $ExplicitPath"
    }

    $command = Get-Command iscc -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($command) {
        return $command.Source
    }

    $candidates = @()
    if ($env:LOCALAPPDATA) {
        $candidates += (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    }
    if (${env:ProgramFiles(x86)}) {
        $candidates += (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe')
    }
    if ($env:ProgramFiles) {
        $candidates += (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
    }

    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return $candidate
        }
    }

    throw 'Inno Setup 6 was not found. Install it first: winget install --id JRSoftware.InnoSetup --exact --scope user'
}

if (-not (Test-Path -LiteralPath $issFile -PathType Leaf)) {
    throw "Inno Setup script not found: $issFile"
}
$iscc = Resolve-Iscc -ExplicitPath $IsccPath

Push-Location $root
try {
    if (-not $SkipTests) {
        & cargo test
        if ($LASTEXITCODE -ne 0) {
            throw "cargo test failed with exit code $LASTEXITCODE"
        }
    }

    & cargo build --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }

    & $iscc "/DMyAppVersion=$targetVersion" $issFile
    if ($LASTEXITCODE -ne 0) {
        throw "Inno Setup compilation failed with exit code $LASTEXITCODE"
    }
}
finally {
    Pop-Location
}

$installer = Join-Path $root "dist\LiteShot-Setup-$targetVersion.exe"
if (-not (Test-Path -LiteralPath $installer -PathType Leaf)) {
    throw "Installer was not created: $installer"
}

$file = Get-Item -LiteralPath $installer
$hash = (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host ""
Write-Host "Installer: $($file.FullName)"
Write-Host "Version:   $targetVersion"
Write-Host "Size:      $($file.Length) bytes"
Write-Host "SHA256:    $hash"
