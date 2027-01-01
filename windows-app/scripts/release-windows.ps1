#Requires -Version 5.1
<#
.SYNOPSIS
  Builds, signs and packs the Oyna WinUI app into a Velopack channel.

.DESCRIPTION
  Reads windows-app/packaging/velopack.json and the repository-root VERSION,
  publishes the WinUI project, signs with signtool, runs `vpk pack`, then checks
  that Setup.exe exists and is signed and writes SHA256SUMS next to it.

  The shell itself is windows-app/Oyna.WinUI. It loads oyna_win_ffi.dll from
  its own directory, so this script builds that Rust DLL first and copies it
  beside the published executable. Treat the first run on a clean Windows VM
  as the packaging verification (docs/packaging.md, "Windows release").

  A release refuses to build without a signature. Set
  WINDOWS_CERT_THUMBPRINT to the signing certificate's SHA-1 thumbprint (the
  certificate must be in CurrentUser\My, or LocalMachine\My when run elevated),
  or pass -Unsigned for a throwaway build that is clearly marked as such.

.EXAMPLE
  # On a Windows machine, from the repository root:
  $env:WINDOWS_CERT_THUMBPRINT = 'A1B2C3…'
  pwsh -File .\windows-app\scripts\release-windows.ps1 -Channel beta

.EXAMPLE
  # A local, unsigned build for testing (never publish this):
  pwsh -File .\windows-app\scripts\release-windows.ps1 -Channel beta -Unsigned
#>
[CmdletBinding()]
param(
    # 'stable' or 'beta'; defaults to the channel in packaging/velopack.json.
    [string]$Channel,

    # Build without a signature. The output directory gets UNSIGNED-BUILD.txt.
    [switch]$Unsigned,

    # Reuse the existing publish output instead of running dotnet publish.
    [switch]$SkipBuild,

    # Stop after the app folder is complete; no installer, so no vpk needed.
    [switch]$NoPack,

    # Release version; defaults to the repository-root VERSION file.
    [string]$Version
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Write-Step($message) {
    Write-Host ''
    Write-Host "== $message"
}

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$AppRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$ConfigPath = Join-Path $AppRoot 'packaging\velopack.json'

if (-not (Test-Path -LiteralPath $ConfigPath)) {
    throw "missing config: $ConfigPath"
}
$Config = Get-Content -LiteralPath $ConfigPath -Raw | ConvertFrom-Json

if (-not $PSBoundParameters.ContainsKey('Channel') -or -not $Channel) {
    $Channel = $Config.channels.default
}
if ($Config.channels.list -notcontains $Channel) {
    throw "channel '$Channel' is not one of: $($Config.channels.list -join ', ')"
}

# --- version: the same VERSION file the macOS installer reads ----------------
if (-not $Version) {
    $versionFile = Join-Path $RepoRoot $Config.packaging.packVersionFrom
    if (-not (Test-Path -LiteralPath $versionFile)) {
        throw "missing version file: $versionFile"
    }
    $Version = (Get-Content -LiteralPath $versionFile -Raw).Trim()
}
if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') {
    throw "version '$Version' is not SemVer 2.0 (major.minor.patch[-prerelease]); Velopack needs one"
}

Write-Step "Oyna $Version, channel $Channel"
Write-Host "  config   $ConfigPath"
Write-Host "  packId   $($Config.packaging.packId)"

# --- signature policy -------------------------------------------------------
$Thumbprint = $env:WINDOWS_CERT_THUMBPRINT
if ($Unsigned) {
    if ($Thumbprint) {
        Write-Warning '-Unsigned wins over WINDOWS_CERT_THUMBPRINT; the package will not be signed.'
    }
    $Thumbprint = $null
} elseif ([string]::IsNullOrWhiteSpace($Thumbprint)) {
    throw @'
Refusing to build a release without a signature.

Set WINDOWS_CERT_THUMBPRINT to the certificate's SHA-1 thumbprint, or pass
-Unsigned for a local test build (which must not be published).
'@
}
if ($Thumbprint -and $Thumbprint -notmatch '^[0-9A-Fa-f]{40}$') {
    throw "WINDOWS_CERT_THUMBPRINT must be a 40-character SHA-1 thumbprint (got '$Thumbprint')"
}

function Resolve-SignTool {
    $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    if (Test-Path -LiteralPath $kits) {
        $found = Get-ChildItem -LiteralPath $kits -Recurse -Filter signtool.exe -File |
            Where-Object { $_.FullName -match '\\x64\\' } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    throw 'signtool.exe not found; install the Windows 10/11 SDK (Signing Tools) or put signtool on PATH'
}

$SignTool = $null
if ($Thumbprint) {
    $SignTool = Resolve-SignTool
    Write-Host "  signing  $Thumbprint via $SignTool"
} else {
    Write-Warning 'UNSIGNED build: SmartScreen will warn, and the updater will not accept it as a release.'
}

# --- build ------------------------------------------------------------------
$Project = Join-Path $AppRoot 'Oyna.WinUI\Oyna.WinUI.csproj'
if (-not (Test-Path -LiteralPath $Project)) {
    throw "missing WinUI project: $Project"
}

$PackDir = Join-Path $RepoRoot $Config.packaging.packDir
$OutputDir = Join-Path $RepoRoot $Config.packaging.outputDir

if (-not $SkipBuild) {
    Write-Step 'cargo build oyna-win-ffi'
    & cargo build -p oyna-win-ffi --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }
    $FfiDll = Join-Path $RepoRoot 'target\release\oyna_win_ffi.dll'
    if (-not (Test-Path -LiteralPath $FfiDll)) {
        throw "missing $FfiDll; run this on Windows with the MSVC toolchain"
    }

    Write-Step 'dotnet publish'
    if (Test-Path -LiteralPath $PackDir) {
        Remove-Item -LiteralPath $PackDir -Recurse -Force
    }
    & dotnet publish $Project `
        -c Release `
        -r win-x64 `
        --self-contained true `
        -p:PublishSingleFile=false `
        -p:WindowsAppSDKSelfContained=true `
        -p:Version=$Version `
        -p:InformationalVersion=$Version `
        -p:ContinuousIntegrationBuild=true `
        -o $PackDir
    if ($LASTEXITCODE -ne 0) {
        throw "dotnet publish failed with exit code $LASTEXITCODE"
    }
    Copy-Item -LiteralPath $FfiDll -Destination (Join-Path $PackDir 'oyna_win_ffi.dll') -Force

    # The WGC capture worker is a second process: WinUI cannot run the
    # --wgc-worker loop itself, so the shipping package carries the CLI beside
    # the app. `windows-host` finds this sibling when it starts a capture.
    Write-Step 'cargo build oyna-win-host (WGC worker)'
    & cargo build -p oyna-windows-host --release --bin oyna-win-host
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build oyna-win-host failed with exit code $LASTEXITCODE"
    }
    $WorkerExe = Join-Path $RepoRoot 'target\release\oyna-win-host.exe'
    if (-not (Test-Path -LiteralPath $WorkerExe)) {
        throw "missing $WorkerExe; the WGC worker would not ship"
    }
    Copy-Item -LiteralPath $WorkerExe -Destination (Join-Path $PackDir 'oyna-win-host.exe') -Force

    # WinUI 3's `dotnet publish -o` drops the compiled XAML (`.xbf`) and the
    # app `.pri` in this project's configuration; without them the installed
    # app dies in `InitializeComponent`. Copy them from the build output and
    # fail the release if they are missing.
    $BuildRoot = Join-Path $AppRoot 'Oyna.WinUI\bin\Release'
    $xaml = @(Get-ChildItem -LiteralPath $BuildRoot -Recurse -File -Include '*.xbf','Oyna.pri' -ErrorAction SilentlyContinue)
    if ($xaml.Count -eq 0) {
        throw "no compiled XAML under $BuildRoot; the app would not start"
    }
    foreach ($file in $xaml) {
        Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $PackDir $file.Name) -Force
    }
    if (-not (Test-Path -LiteralPath (Join-Path $PackDir 'Oyna.pri'))) {
        throw "publish output has no Oyna.pri after the XAML copy"
    }
}

$MainExe = Join-Path $PackDir $Config.packaging.mainExe
if (-not (Test-Path -LiteralPath $MainExe)) {
    throw "publish output has no $($Config.packaging.mainExe): $PackDir"
}
# Also checked here, not only while building, so -SkipBuild cannot pack an app
# without its capture worker or its compiled XAML index.
foreach ($name in 'oyna-win-host.exe', 'Oyna.pri') {
    if (-not (Test-Path -LiteralPath (Join-Path $PackDir $name))) {
        throw "publish output has no ${name}: rerun without -SkipBuild"
    }
}

# --- the controller driver installer (Phase 3 plan 04 M4) ------------------
# A third-party signed binary, so it is not in the source tree: the release
# takes it from the path in packaging/velopack.json, checks it against the
# pinned SHA-256, and ships it beside the app with the hash in a sidecar. The
# app refuses to run an installer whose hash does not match, and falls back to
# the download page when either file is missing.
$installerName = $Config.controllerDriver.installerName
if (-not $installerName) { $installerName = 'ViGEmBus_Setup.exe' }
$DriverInstaller = $Config.controllerDriver.installerPath
$DriverShipped = $false
Write-Step "controller installer ($installerName)"
if (-not $DriverInstaller) {
    Write-Host "  not configured (controllerDriver.installerPath is empty); the app will offer the download page"
} else {
    $DriverInstaller = Join-Path $RepoRoot $DriverInstaller
    if (-not (Test-Path -LiteralPath $DriverInstaller)) {
        # A signed release must not silently lose the driver; a throwaway
        # unsigned build can go without it.
        if ($Unsigned) {
            Write-Warning "controller installer not found at $DriverInstaller; continuing without it (-Unsigned). The app will offer the download page."
        } else {
            throw "missing controller installer: $DriverInstaller (see packaging/velopack.json), or pass -Unsigned for a test build"
        }
    } else {
        $expected = $Config.controllerDriver.sha256
        if (-not $expected -or $expected.Length -ne 64) {
            throw "packaging/velopack.json must pin the controller installer's SHA-256"
        }
        $actual = (Get-FileHash -LiteralPath $DriverInstaller -Algorithm SHA256).Hash
        if ($actual -ne $expected.ToUpperInvariant()) {
            throw "controller installer hash mismatch: expected $expected, got $actual"
        }
        Copy-Item -LiteralPath $DriverInstaller -Destination (Join-Path $PackDir $installerName) -Force
        Set-Content -LiteralPath (Join-Path $PackDir "$installerName.sha256") -Value $actual -NoNewline
        $DriverShipped = $true
        Write-Host "  bundled $installerName (sha256 $($actual.Substring(0, 12))…)"
    }
}
if (-not $DriverShipped) {
    # A stale copy from an earlier publish must not ship without its pin.
    Remove-Item -LiteralPath (Join-Path $PackDir $installerName), (Join-Path $PackDir "$installerName.sha256") -Force -ErrorAction SilentlyContinue
}
if (-not (Test-Path -LiteralPath (Join-Path $PackDir 'oyna_win_ffi.dll'))) {
    throw "publish output has no oyna_win_ffi.dll: build it or rerun without -SkipBuild"
}

# --- sign the app executable before packing --------------------------------
if ($SignTool) {
    Write-Step "signing $($Config.packaging.mainExe)"
    & $SignTool sign /sha1 $Thumbprint /fd sha256 /td sha256 /tr $Config.packaging.timestampUrl $MainExe
    if ($LASTEXITCODE -ne 0) {
        throw "signtool failed with exit code $LASTEXITCODE"
    }
    $sig = Get-AuthenticodeSignature -LiteralPath $MainExe
    if ($sig.Status -ne 'Valid') {
        throw "signature on $MainExe is $($sig.Status): $($sig.StatusMessage)"
    }
}

if ($NoPack) {
    Write-Step 'done, without an installer'
    Write-Host "  app      $MainExe"
    return
}

# --- pack -------------------------------------------------------------------
$vpk = Get-Command vpk -ErrorAction SilentlyContinue
if (-not $vpk) {
    throw @'
vpk not found. Install the Velopack CLI on the Windows machine:

  dotnet tool install --global vpk

(pin the version your feed was created with; see docs/packaging.md).
'@
}

if (Test-Path -LiteralPath $OutputDir) {
    Remove-Item -LiteralPath $OutputDir -Recurse -Force
}
New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null

$vpkArgs = @(
    'pack',
    '--packId', $Config.packaging.packId,
    '--packVersion', $Version,
    '--packDir', $PackDir,
    '--outputDir', $OutputDir,
    '--channel', $Channel,
    '--runtime', $Config.packaging.runtime,
    '--mainExe', $Config.packaging.mainExe,
    '--packTitle', $Config.packaging.packTitle,
    '--packAuthors', $Config.packaging.packAuthors,
    '--framework', $Config.packaging.framework,
    '--shortcuts', $Config.packaging.shortcuts,
    '--delta', $Config.packaging.delta
)
$icon = Join-Path $RepoRoot $Config.packaging.icon
if (Test-Path -LiteralPath $icon) {
    $vpkArgs += @('--icon', $icon)
} else {
    Write-Warning "icon not found, packing without it: $icon"
}
if ($SignTool) {
    # vpk passes this to signtool for Setup.exe/Update.exe and the package payload.
    $vpkArgs += @('--signParams', "/sha1 $Thumbprint /fd sha256 /td sha256 /tr $($Config.packaging.timestampUrl)")
}

Write-Step "vpk pack ($Channel)"
Write-Host "  vpk $($vpk.Source)"
& $vpk.Source @vpkArgs
if ($LASTEXITCODE -ne 0) {
    throw "vpk pack failed with exit code $LASTEXITCODE"
}

# --- verify -----------------------------------------------------------------
# vpk names the installer per channel: Oyna-beta-Setup.exe, Oyna-Setup.exe for
# stable. Find the one it wrote instead of hard-coding a channel into the
# config.
$setups = @(Get-ChildItem -LiteralPath $OutputDir -Filter '*Setup.exe' -File)
if ($setups.Count -ne 1) {
    throw "vpk produced $($setups.Count) Setup executables in $OutputDir; expected one"
}
$Setup = $setups[0].FullName

if ($SignTool) {
    $setupSig = Get-AuthenticodeSignature -LiteralPath $Setup
    if ($setupSig.Status -ne 'Valid') {
        throw "Setup.exe signature is $($setupSig.Status): $($setupSig.StatusMessage)"
    }
    Write-Host "  Setup.exe signed by $($setupSig.SignerCertificate.Subject)"
} else {
    $marker = Join-Path $OutputDir 'UNSIGNED-BUILD.txt'
    @(
        "UNSIGNED build of Oyna $Version ($Channel), $([DateTime]::UtcNow.ToString('u')).",
        'Do not publish this: the updater verifies signatures (plan 19 RL2).'
    ) | Set-Content -LiteralPath $marker -Encoding utf8
    Write-Warning "unsigned build marked by $marker"
}

$feedFiles = Get-ChildItem -LiteralPath $OutputDir -File |
    Where-Object { $_.Name -ne 'SHA256SUMS' } |
    Sort-Object Name
$feedFiles | ForEach-Object {
    "{0}  {1}" -f (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant(), $_.Name
} | Set-Content -LiteralPath (Join-Path $OutputDir 'SHA256SUMS') -Encoding ascii

Write-Step 'done'
Write-Host "  version  $Version ($Channel)"
Write-Host "  setup    $Setup"
Write-Host "  sums     $(Join-Path $OutputDir 'SHA256SUMS')"
Write-Host ''
Write-Host 'Publish (from a Windows machine with the feed credentials):'
$feedPath = "$($Config.feed.baseUrl)/$Channel"
Write-Host "  1. upload every file in $OutputDir to $feedPath"
Write-Host "  2. keep the previous package in the feed: it is the rollback target (plan 19 RL3)"
Write-Host "  3. a client on the $Channel channel updates on its next check"
Write-Host ''
Write-Host 'Promote the same signed files to stable (no rebuild):'
Write-Host "  upload the same files to $($Config.feed.baseUrl)/stable"
