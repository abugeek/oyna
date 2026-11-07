<#
.SYNOPSIS
    Builds the Oyna virtual display driver package.

.DESCRIPTION
    The WDK's MSBuild integration (the WindowsUserModeDriver10.0 platform
    toolset) only installs into a Visual Studio version the WDK recognises, so
    oyna-idd.vcxproj needs a matching Visual Studio. This script drives cl.exe
    directly against the WDK headers and stub libraries instead, which works
    with any MSVC toolchain, and then stamps the INF and builds the catalogue.

    The output directory is a complete driver package: oyna-idd.dll,
    oyna-idd.inf and oyna-idd.cat.

.PARAMETER Configuration
    Debug or Release. Release is optimised and is what gets signed.

.PARAMETER OutDir
    Where to put the package. Defaults to build\<Configuration> next to this
    script.

.EXAMPLE
    .\build.ps1
    .\build.ps1 -Configuration Debug
#>

[CmdletBinding()]
param(
    [ValidateSet('Debug', 'Release')]
    [string]$Configuration = 'Release',

    [string]$OutDir
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$projectDir = $PSScriptRoot
if (-not $OutDir) {
    $OutDir = Join-Path $projectDir "build\$Configuration"
}
$OutDir = [System.IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

# ---------------------------------------------------------------- toolchain

$kitsRoot = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10 -ErrorAction SilentlyContinue).KitsRoot10
if (-not $kitsRoot) {
    throw 'The Windows Driver Kit is not installed: HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots has no KitsRoot10.'
}

$sdkVersion = Get-ChildItem (Join-Path $kitsRoot 'Include') -Directory |
    Where-Object { $_.Name -match '^10\.\d+\.\d+\.\d+$' } |
    Sort-Object { [version]$_.Name } -Descending |
    Select-Object -First 1 -ExpandProperty Name
if (-not $sdkVersion) {
    throw "No Windows SDK headers under $kitsRoot\Include."
}

$iddcxVersion = Get-ChildItem (Join-Path $kitsRoot "Include\$sdkVersion\um\iddcx") -Directory |
    Sort-Object { [version]$_.Name } -Descending |
    Select-Object -First 1 -ExpandProperty Name
if (-not $iddcxVersion) {
    throw "No IddCx headers under $kitsRoot\Include\$sdkVersion\um\iddcx."
}

# UMDF 2.25 is the oldest runtime that supports IddCx 1.10 and is present on
# every Windows 10 2004 or later machine, so it is the floor we compile against.
$umdfVersion = '2.25'
if (-not (Test-Path (Join-Path $kitsRoot "Include\wdf\umdf\$umdfVersion"))) {
    throw "No UMDF $umdfVersion headers under $kitsRoot\Include\wdf\umdf."
}

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) {
    throw 'vswhere.exe is missing: install Visual Studio or the Build Tools with the C++ workload.'
}
$vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vsPath) {
    throw 'No Visual Studio installation with the MSVC C++ tools was found.'
}
$vcvars = Join-Path $vsPath 'VC\Auxiliary\Build\vcvars64.bat'
if (-not (Test-Path $vcvars)) {
    throw "vcvars64.bat is missing from $vsPath."
}

Write-Host "WDK      $kitsRoot (SDK $sdkVersion, IddCx $iddcxVersion, UMDF $umdfVersion)"
Write-Host "MSVC     $vsPath"
Write-Host "Output   $OutDir"

# ---------------------------------------------------------------- compile

$defines = @(
    '/D_WIN64', '/DAMD64', '/DUMDF_DRIVER',
    '/DIDDCX_VERSION_MAJOR=1', '/DIDDCX_VERSION_MINOR=10', '/DIDDCX_MINIMUM_VERSION_REQUIRED=4',
    '/DUNICODE', '/D_UNICODE'
)

$includes = @(
    (Join-Path $projectDir 'include'),
    (Join-Path $kitsRoot "Include\$sdkVersion\um\iddcx\$iddcxVersion"),
    (Join-Path $kitsRoot "Include\$sdkVersion\um"),
    (Join-Path $kitsRoot "Include\$sdkVersion\shared"),
    (Join-Path $kitsRoot "Include\$sdkVersion\ucrt"),
    (Join-Path $kitsRoot "Include\wdf\umdf\$umdfVersion")
) | ForEach-Object { "/I`"$_`"" }

$libPaths = @(
    (Join-Path $kitsRoot "Lib\$sdkVersion\um\x64"),
    (Join-Path $kitsRoot "Lib\$sdkVersion\um\x64\iddcx\$iddcxVersion"),
    (Join-Path $kitsRoot "Lib\wdf\umdf\x64\$umdfVersion")
) | ForEach-Object { "/LIBPATH:`"$_`"" }

# ntdll.lib is where the UMDF stub library's DbgPrintEx import resolves.
$libs = @('iddcxstub.lib', 'WdfDriverStubUm.lib', 'OneCoreUAP.lib', 'ntdll.lib', 'd3d11.lib', 'dxgi.lib', 'ole32.lib', 'avrt.lib')

$sources = @('Driver.cpp', 'Monitor.cpp', 'Edid.cpp') | ForEach-Object { "`"$(Join-Path $projectDir "driver\$_")`"" }

$optimise = if ($Configuration -eq 'Release') { @('/O2', '/DNDEBUG') } else { @('/Od', '/Zi', '/DDEBUG') }

$clArgs = @(
    '/nologo', '/LD', '/MT', '/EHsc', '/W4', '/GS', '/Gy', '/Gw',
    '/D_CRT_SECURE_NO_WARNINGS',
    # 4005: the WDK's own headers define the STATUS_* macros twice, because
    #       wudfwdm.h pulls in ntstatus.h after windows.h already did.
    # 4324: wdfrequest.h pads a union on purpose.
    '/wd4005', '/wd4324'
) + $optimise + $defines + $includes + @("/Fo`"$OutDir\\`"") + $sources + @(
    '/link', '/INCREMENTAL:NO', '/DEBUG', '/OPT:REF', '/OPT:ICF'
) + $libPaths + $libs + @("/OUT:`"$OutDir\oyna-idd.dll`"")

# A response file would be tidier, but cl mis-tokenises one written by
# PowerShell, so the arguments go on the command line. It stays well under the
# 8191-character limit.
$buildCmd = Join-Path $OutDir 'build.cmd'
Set-Content -Path $buildCmd -Encoding ascii -Value @"
@echo off
call "$vcvars" >nul || exit /b 1
cl $($clArgs -join ' ')
exit /b %ERRORLEVEL%
"@

& cmd.exe /c "`"$buildCmd`""
if ($LASTEXITCODE -ne 0) {
    throw "cl.exe failed with exit code $LASTEXITCODE."
}

$dll = Join-Path $OutDir 'oyna-idd.dll'
if (-not (Test-Path $dll)) {
    throw "cl.exe reported success but $dll is missing."
}

# ---------------------------------------------------------------- package

$binDir = Join-Path $kitsRoot "bin\$sdkVersion"

# The kit tools are not all in the same architecture directory: Inf2Cat ships
# only as x86, stampinf as both.
function Find-KitTool([string]$Name) {
    foreach ($arch in @('x64', 'x86')) {
        $candidate = Join-Path $binDir "$arch\$Name"
        if (Test-Path $candidate) {
            return $candidate
        }
    }
    return $null
}

$stampinf = Find-KitTool 'stampinf.exe'
$inf2cat = Find-KitTool 'inf2cat.exe'

$inf = Join-Path $OutDir 'oyna-idd.inf'
Copy-Item (Join-Path $projectDir 'oyna-idd.inf') $inf -Force

if ($stampinf) {
    # -a AMD64 fills in the $ARCH$ decoration in [Manufacturer]; without it
    # stampinf leaves the section undecorated and inf2cat rejects the package.
    & $stampinf -f $inf -a AMD64 -d '*'
    if ($LASTEXITCODE -ne 0) {
        throw "stampinf failed with exit code $LASTEXITCODE."
    }
} else {
    Write-Warning "stampinf.exe is missing from $binDir; the INF keeps its literal version."
}

if ($inf2cat) {
    & $inf2cat /driver:"$OutDir" /os:10_X64,10_NI_X64 /verbose
    if ($LASTEXITCODE -ne 0) {
        throw "inf2cat failed with exit code $LASTEXITCODE."
    }
} else {
    Write-Warning "inf2cat.exe is missing from $binDir; no catalogue was built."
}

Write-Host ''
Write-Host "Built $dll"
Get-ChildItem $OutDir -File | Where-Object { $_.Extension -in '.dll', '.inf', '.cat', '.sys' } |
    ForEach-Object { Write-Host ("  {0,-20} {1,10:N0} bytes" -f $_.Name, $_.Length) }
