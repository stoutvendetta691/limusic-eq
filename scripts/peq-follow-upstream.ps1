<#
.SYNOPSIS
  Put the PEQ on the newest Limusic release in this clone, and optionally build the portable ZIP.

.DESCRIPTION
  The same steps as the "PEQ on the newest Limusic" GitHub workflow, on your own PC. Run it from
  a clone of your fork with the PEQ branch checked out:

      powershell -ExecutionPolicy Bypass -File scripts\peq-follow-upstream.ps1
      powershell -ExecutionPolicy Bypass -File scripts\peq-follow-upstream.ps1 -Build
      powershell -ExecutionPolicy Bypass -File scripts\peq-follow-upstream.ps1 -Tag v1.5.0-rc.3 -Build

  It runs scripts/peq-follow-upstream.sh with the bash that comes with Git for Windows: that
  fetches Limusic's release tags, replays the PEQ commits onto the newest one on a new branch
  (peq-on-<version>), and writes dist\limusic-peq-<version>.bundle and .patch. Nothing is pushed.
  With -Build it then runs scripts\build-portable.ps1, which needs the tools listed there
  (Visual Studio Build Tools, Rust, Node.js, pnpm, 7-Zip).

  If the PEQ commits conflict with the release, it stops with the commit and files that
  conflict and leaves your branch as it was: send that message to Claude.
#>
[CmdletBinding()]
param(
    # A Limusic tag such as v1.5.0-rc.3. Empty: the newest release.
    [string]$Tag = '',
    # unstable: release candidates count as newest. stable: only full releases.
    [ValidateSet('unstable', 'stable')]
    [string]$Channel = 'unstable',
    # Build the portable ZIP afterwards.
    [switch]$Build,
    # Passed on to build-portable.ps1.
    [switch]$AllowToolDrift
)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $Root

$git = Get-Command git -ErrorAction SilentlyContinue
if (-not $git) { Write-Host 'ERROR: Git for Windows is not installed (git is not on PATH).' -ForegroundColor Red; exit 1 }
# git.exe lives in <Git>\cmd or <Git>\bin (or mingw64\bin); bash.exe in <Git>\bin.
$gitRoot = Split-Path (Split-Path $git.Source)
if ((Split-Path -Leaf $gitRoot) -eq 'mingw64') { $gitRoot = Split-Path $gitRoot }
$bash = Join-Path $gitRoot 'bin\bash.exe'
if (-not (Test-Path -LiteralPath $bash)) { Write-Host "ERROR: Git's bash.exe was not found at $bash." -ForegroundColor Red; exit 1 }

$arguments = @('scripts/peq-follow-upstream.sh', '--channel', $Channel)
if ($Tag) { $arguments += @('--tag', $Tag) }
& $bash @arguments
$code = $LASTEXITCODE
if ($code -eq 2) { exit 2 }
if ($code) { Write-Host 'ERROR: the replay failed (see above).' -ForegroundColor Red; exit $code }

if ($Build) {
    $buildArgs = @('-ExecutionPolicy', 'Bypass', '-File', (Join-Path $Root 'scripts\build-portable.ps1'))
    if ($AllowToolDrift) { $buildArgs += '-AllowToolDrift' }
    & powershell @buildArgs
    exit $LASTEXITCODE
}
