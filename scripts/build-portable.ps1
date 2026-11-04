<#
.SYNOPSIS
  Build Limusic-PEQ-win-x64-portable.zip on an unrestricted Windows x64 development machine.

.DESCRIPTION
  Run from the repository root in an ordinary PowerShell window (no admin needed):

      powershell -ExecutionPolicy Bypass -File scripts\build-portable.ps1

  Needs, installed beforehand (see docs\BUILD-PLATFORMS.md, "Windows"):
    - Visual Studio 2022 Build Tools with "Desktop development with C++" (MSVC + Windows SDK)
    - Rust via rustup, with the stable-msvc toolchain
    - Node.js 20 or newer and pnpm (corepack enable)
    - 7-Zip (7z.exe on PATH or in Program Files)

  What it does, in order: downloads the pinned libmpv archive and checks its SHA-256; builds the
  MSVC import library from the DLL's exports; refuses a libmpv that needs DLLs Windows does not
  ship; builds the UI and the app with the `portable` feature (no self-update, its own app id);
  checks the exe's DLL imports the same way; stages the folder with licenses, README, build info
  and a runtime manifest; writes the ZIP with sorted entries and fixed timestamps, and its .sha256.

  Output: dist\Limusic-PEQ-win-x64-portable.zip and dist\Limusic-PEQ-win-x64-portable.zip.sha256
#>
[CmdletBinding()]
param(
    # Skip the slow compile and re-stage from an existing target\release build.
    [switch]$StageOnly
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $Root
$Inputs = Get-Content (Join-Path $Root 'build\portable-inputs.json') -Raw | ConvertFrom-Json

function Step($m) { Write-Host "`n==> $m" -ForegroundColor Cyan }
function Fail($m) { Write-Host "ERROR: $m" -ForegroundColor Red; exit 1 }
function Sha256($p) { (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLowerInvariant() }

# --- 0. Tools ------------------------------------------------------------------------------------
Step 'Checking build tools'
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { Fail 'Build on Windows x64.' }
foreach ($tool in 'rustup', 'cargo', 'node', 'pnpm') {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { Fail "$tool is not on PATH." }
}
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) { Fail 'Visual Studio Build Tools are not installed (vswhere.exe not found).' }
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { Fail 'Visual Studio is installed without the MSVC x64 tools ("Desktop development with C++").' }
$sevenZip = (Get-Command 7z -ErrorAction SilentlyContinue).Source
if (-not $sevenZip) { $sevenZip = Join-Path $env:ProgramFiles '7-Zip\7z.exe' }
if (-not (Test-Path $sevenZip)) { Fail '7-Zip is required to unpack the libmpv archive.' }
# Use the MSVC toolchain for this build only, without changing the machine's rustup default.
$env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-msvc'
& rustup toolchain install stable-x86_64-pc-windows-msvc --profile minimal | Out-Null
$toolVersions = [ordered]@{
    rustc = (& rustc --version)
    cargo = (& cargo --version)
    node  = (& node --version)
    pnpm  = (& pnpm --version)
    msvc  = (& $vswhere -latest -products * -property catalog_productDisplayVersion)
    tauriCli = $Inputs.tauriCli
}
$toolVersions.GetEnumerator() | ForEach-Object { Write-Host ("  {0,-9} {1}" -f $_.Key, $_.Value) }

# Developer shell for dumpbin/lib.
Import-Module (Join-Path $vs 'Common7\Tools\Microsoft.VisualStudio.DevShell.dll')
$here = Get-Location
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64' | Out-Null
Set-Location $here

# Every DLL the shipped binaries import must be part of Windows itself. Same list as upstream's
# windows-release.yml, plus the ones a Tauri/WebView2 exe imports.
$SystemDlls = @($Inputs.systemDlls | ForEach-Object { $_.ToLowerInvariant() })
function Assert-Imports($file, $allowExtra) {
    $imports = & dumpbin /dependents $file | Select-String -Pattern '^\s+(\S+\.dll)\s*$' |
        ForEach-Object { $_.Matches[0].Groups[1].Value }
    if (@($imports).Count -lt 3) { Fail "Could not read the imports of $file (dumpbin output changed?)." }
    $foreign = @($imports | Where-Object {
        $n = $_.ToLowerInvariant()
        -not ($SystemDlls -contains $n -or $allowExtra -contains $n -or $n -like 'api-ms-win-*' -or $n -like 'ext-ms-*')
    })
    if ($foreign.Count) { Fail "$(Split-Path $file -Leaf) imports DLLs Windows does not ship: $($foreign -join ', ')" }
    return @($imports)
}

# --- 1. libmpv -----------------------------------------------------------------------------------
$MpvDir = Join-Path $Root '.libmpv'
Step "libmpv: $($Inputs.libmpv.url)"
New-Item -ItemType Directory -Force -Path $MpvDir | Out-Null
$archive = Join-Path $MpvDir 'libmpv.7z'
if (-not (Test-Path $archive) -or (Sha256 $archive) -ne $Inputs.libmpv.archiveSha256) {
    & curl.exe -fsSL -o $archive $Inputs.libmpv.url
    if ($LASTEXITCODE) { Fail 'Downloading libmpv failed.' }
}
if ((Sha256 $archive) -ne $Inputs.libmpv.archiveSha256) { Fail 'libmpv archive does not match the pinned SHA-256.' }
& $sevenZip x $archive "-o$MpvDir" -y | Out-Null
$dll = Join-Path $MpvDir 'libmpv-2.dll'
if ((Sha256 $dll) -ne $Inputs.libmpv.dllSha256) { Fail 'libmpv-2.dll does not match the pinned SHA-256.' }
$mpvImports = Assert-Imports $dll @()
if (-not (Test-Path (Join-Path $MpvDir 'mpv.lib'))) {
    Push-Location $MpvDir
    $names = & dumpbin /exports libmpv-2.dll |
        Select-String -Pattern '^\s+\d+\s+[0-9A-Fa-f]+\s+[0-9A-Fa-f]+\s+(\S+)' |
        ForEach-Object { $_.Matches[0].Groups[1].Value }
    if (@($names).Count -lt 50) { Fail 'Could not read libmpv exports.' }
    @('EXPORTS') + ($names | ForEach-Object { "    $_" }) | Set-Content -Path mpv.def -Encoding ascii
    & lib /nologo /def:mpv.def /name:libmpv-2.dll /out:mpv.lib /machine:x64 | Out-Null
    Pop-Location
}
Copy-Item $dll (Join-Path $Root 'src-tauri\libmpv-2.dll') -Force

# --- 2. Build ------------------------------------------------------------------------------------
# Cargo names the exe after the package; some Tauri CLI versions rename it to productName.
$exe = @('limusic-app.exe', 'Limusic PEQ.exe') | ForEach-Object { Join-Path $Root "target\release\$_" } |
    Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (-not $StageOnly) {
    Step 'Building the UI (portable flavor)'
    Push-Location (Join-Path $Root 'ui')
    & pnpm install --frozen-lockfile
    if ($LASTEXITCODE) { Fail 'pnpm install failed.' }
    $env:VITE_LIMUSIC_PORTABLE = '1'
    & pnpm build
    if ($LASTEXITCODE) { Fail 'UI build failed.' }
    Pop-Location

    Step 'Building the app (cargo --locked, feature "portable", no installer)'
    # crt-static: the C runtime is linked in, so the exe does not need the Visual C++
    # Redistributable (vcruntime140.dll), which a locked-down PC may not have and cannot install.
    $env:RUSTFLAGS = "-L native=$MpvDir -C target-feature=+crt-static"
    Push-Location (Join-Path $Root 'src-tauri')
    & npx --yes "@tauri-apps/cli@$($Inputs.tauriCli)" build --no-bundle --features portable `
        --config tauri.portable.conf.json -- --locked
    if ($LASTEXITCODE) { Fail 'tauri build failed.' }
    Pop-Location
}
if (-not $exe) { Fail 'No limusic-app.exe in target\release.' }
$exeImports = Assert-Imports $exe @('libmpv-2.dll')

# --- 3. Stage ------------------------------------------------------------------------------------
Step 'Staging dist\Limusic-PEQ'
$Dist = Join-Path $Root 'dist'
$Stage = Join-Path $Dist 'Limusic-PEQ'
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path (Join-Path $Stage 'licenses') | Out-Null
Copy-Item $exe (Join-Path $Stage 'limusic.exe')
Copy-Item $dll (Join-Path $Stage 'libmpv-2.dll')
Copy-Item (Join-Path $Root 'README-portable.md') $Stage
Copy-Item (Join-Path $Root 'scripts\verify-portable.ps1') $Stage
Copy-Item (Join-Path $Root 'LICENSE') (Join-Path $Stage 'licenses\LICENSE-Limusic-GPL-3.0.txt')
Copy-Item (Join-Path $Root 'licenses\*') (Join-Path $Stage 'licenses') -Recurse

# Licenses of the Rust crates and npm packages compiled into limusic.exe, from the lockfiles.
$meta = & cargo metadata --locked --format-version 1 --manifest-path (Join-Path $Root 'Cargo.toml') | ConvertFrom-Json
# This lists every package in the lockfile for all platforms, so it is a superset of what Windows links.
$meta.packages |
    Sort-Object name, version |
    ForEach-Object { "{0} {1}`t{2}`t{3}" -f $_.name, $_.version, $_.license, $_.repository } |
    Set-Content -Encoding utf8 (Join-Path $Stage 'licenses\rust-crates.tsv')
Push-Location (Join-Path $Root 'ui')
& pnpm licenses list --prod --json | Set-Content -Encoding utf8 (Join-Path $Stage 'licenses\npm-packages.json')
Pop-Location

$gitCommit = (& git -C $Root rev-parse HEAD 2>$null)
$buildInfo = [ordered]@{
    artifact       = 'Limusic-PEQ-win-x64-portable.zip'
    appVersion     = (Get-Content (Join-Path $Root 'src-tauri\tauri.conf.json') -Raw | ConvertFrom-Json).version
    appIdentifier  = 'com.limusic.peq.portable'
    upstream       = $Inputs.upstream
    sourceCommit   = if ($gitCommit) { $gitCommit } else { 'not a git checkout' }
    libmpv         = $Inputs.libmpv
    tools          = $toolVersions
    cargoLockSha256 = Sha256 (Join-Path $Root 'Cargo.lock')
    pnpmLockSha256 = Sha256 (Join-Path $Root 'ui\pnpm-lock.yaml')
    builtAtUtc     = (Get-Date).ToUniversalTime().ToString('s') + 'Z'
    dataFolders    = @('%APPDATA%\com.limusic.peq.portable', '%LOCALAPPDATA%\com.limusic.peq.portable')
}
$buildInfo | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 (Join-Path $Stage 'BUILD-INFO.json')

$files = Get-ChildItem -Recurse -File $Stage | Sort-Object FullName | ForEach-Object {
    [ordered]@{ path = $_.FullName.Substring($Stage.Length + 1).Replace('\', '/'); bytes = $_.Length; sha256 = Sha256 $_.FullName }
}
[ordered]@{
    files   = @($files)
    imports = [ordered]@{ 'limusic.exe' = $exeImports; 'libmpv-2.dll' = $mpvImports }
    note    = 'Every import is part of Windows except libmpv-2.dll, which ships alongside. WebView2 is the system Evergreen runtime.'
} | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 (Join-Path $Stage 'runtime-manifest.json')

# --- 4. ZIP --------------------------------------------------------------------------------------
Step 'Writing the ZIP'
$zip = Join-Path $Dist 'Limusic-PEQ-win-x64-portable.zip'
if (Test-Path $zip) { Remove-Item $zip }
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$fixed = [DateTimeOffset]::new(2026, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
$stream = [IO.File]::Open($zip, 'CreateNew')
$archiveOut = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Create)
try {
    # Ordinal sort, so the entry order does not depend on the machine's culture.
    $names = [string[]]@(Get-ChildItem -Recurse -File $Stage | ForEach-Object { $_.FullName.Substring($Stage.Length + 1).Replace('\', '/') })
    [Array]::Sort($names, [StringComparer]::Ordinal)
    foreach ($rel in $names) {
        $entry = $archiveOut.CreateEntry("Limusic-PEQ/$rel", [IO.Compression.CompressionLevel]::Optimal)
        $entry.LastWriteTime = $fixed
        $in = [IO.File]::OpenRead((Join-Path $Stage $rel.Replace('/', '\'))); $out = $entry.Open()
        try { $in.CopyTo($out) } finally { $out.Dispose(); $in.Dispose() }
    }
} finally { $archiveOut.Dispose(); $stream.Dispose() }
$hash = Sha256 $zip
"$hash  Limusic-PEQ-win-x64-portable.zip" | Set-Content -Encoding ascii "$zip.sha256"
Write-Host "`nDone: $zip`nSHA-256: $hash" -ForegroundColor Green
Write-Host 'Next: copy the ZIP and its .sha256 to the target PC and run verify-portable.ps1 -Zip there (it is also inside the ZIP; no build tools needed).'
