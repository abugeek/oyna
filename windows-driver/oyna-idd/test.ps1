<#
.SYNOPSIS
    Runs the driver's unit tests.

.DESCRIPTION
    The EDID generator is the part of the driver most likely to be wrong and the
    hardest to notice: an EDID Windows rejects means the adapter arrives and the
    monitor does not, with nothing said about why. These checks find that
    without test signing and a reboot.

    Builds tests\edid_test.cpp against driver\Edid.cpp and runs it.

.EXAMPLE
    .\test.ps1
#>

[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$projectDir = $PSScriptRoot
$outDir = Join-Path $projectDir 'build\tests'
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$kitsRoot = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10 -ErrorAction SilentlyContinue).KitsRoot10
if (-not $kitsRoot) {
    throw 'The Windows Driver Kit is not installed: HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots has no KitsRoot10.'
}

$sdkVersion = Get-ChildItem (Join-Path $kitsRoot 'Include') -Directory |
    Where-Object { $_.Name -match '^10\.\d+\.\d+\.\d+$' } |
    Sort-Object { [version]$_.Name } -Descending |
    Select-Object -First 1 -ExpandProperty Name

$umdfVersion = '2.25'

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) {
    throw 'vswhere.exe is missing: install Visual Studio or the Build Tools with the C++ workload.'
}
$vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vsPath) {
    throw 'No Visual Studio installation with the MSVC C++ tools was found.'
}
$vcvars = Join-Path $vsPath 'VC\Auxiliary\Build\vcvars64.bat'

$includes = @(
    (Join-Path $kitsRoot "Include\$sdkVersion\um"),
    (Join-Path $kitsRoot "Include\$sdkVersion\shared"),
    (Join-Path $kitsRoot "Include\$sdkVersion\ucrt"),
    (Join-Path $kitsRoot "Include\wdf\umdf\$umdfVersion")
) | ForEach-Object { "/I`"$_`"" }

$sources = @(
    "`"$(Join-Path $projectDir 'tests\edid_test.cpp')`"",
    "`"$(Join-Path $projectDir 'driver\Edid.cpp')`""
)

$clArgs = @('/nologo', '/W4', '/EHsc', '/MT', '/wd4005', '/wd4324') + $includes + $sources +
    @("/Fe`"$outDir\edid_test.exe`"", "/Fo`"$outDir\\`"", '/link', 'OneCoreUAP.lib', 'ntdll.lib')

$buildCmd = Join-Path $outDir 'build.cmd'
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

& (Join-Path $outDir 'edid_test.exe')
if ($LASTEXITCODE -ne 0) {
    throw "The EDID checks failed with exit code $LASTEXITCODE."
}
