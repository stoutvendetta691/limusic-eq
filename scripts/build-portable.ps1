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
    [switch]$StageOnly,
    # Build even if Node, pnpm, MSVC or the Windows SDK differ from the pins in
    # build\portable-inputs.json. The differences are recorded in BUILD-INFO.json.
    [switch]$AllowToolDrift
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
# 7-Zip on PATH, else its default install folder. (Strict mode: never read a property of a
# lookup that may have found nothing.)
$sevenZipCommand = Get-Command 7z -ErrorAction SilentlyContinue
$sevenZip = if ($sevenZipCommand) { $sevenZipCommand.Source } else { Join-Path $env:ProgramFiles '7-Zip\7z.exe' }
if (-not (Test-Path -LiteralPath $sevenZip)) { Fail '7-Zip is required to unpack the libmpv archive (not on PATH and not in Program Files\7-Zip).' }
# The pinned Rust, for this build only, without changing the machine's rustup default.
$rustToolchain = "$($Inputs.tools.rust)-x86_64-pc-windows-msvc"
& rustup toolchain install $rustToolchain --profile minimal | Out-Null
if ($LASTEXITCODE) { Fail "Could not install Rust $rustToolchain." }
$env:RUSTUP_TOOLCHAIN = $rustToolchain

# Developer shell for dumpbin/lib, and for the MSVC and SDK versions it selects.
Import-Module (Join-Path $vs 'Common7\Tools\Microsoft.VisualStudio.DevShell.dll')
$here = Get-Location
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64' | Out-Null
Set-Location $here

$toolVersions = [ordered]@{
    rust       = ((& rustc --version) -split ' ')[1]
    node       = (& node --version).TrimStart('v')
    pnpm       = (& pnpm --version)
    msvc       = $env:VCToolsVersion
    windowsSdk = "$env:WindowsSDKVersion".TrimEnd('\')
    visualStudio = (& $vswhere -latest -products * -property catalog_productDisplayVersion)
    tauriCli   = $Inputs.tauriCli
}
$toolVersions.GetEnumerator() | ForEach-Object { Write-Host ("  {0,-12} {1}" -f $_.Key, $_.Value) }

# Each pinned tool must match. MSVC and the SDK start unpinned (null): the first good build prints
# them, and writing them into portable-inputs.json pins them from then on.
$toolDrift = @()
foreach ($name in 'rust', 'node', 'pnpm', 'msvc', 'windowsSdk') {
    $want = $Inputs.tools.$name
    if ($null -eq $want) { Write-Host "  $name is not pinned yet; record $($toolVersions[$name]) in build\portable-inputs.json"; continue }
    if ($toolVersions[$name] -ne $want) { $toolDrift += "$name $($toolVersions[$name]) (pinned $want)" }
}
if ($toolDrift -and -not $AllowToolDrift) {
    Fail ("Tool versions differ from build\portable-inputs.json: $($toolDrift -join '; '). " +
        'Install the pinned versions (see docs\BUILD-PLATFORMS.md), or pass -AllowToolDrift to build anyway and record the difference.')
}
foreach ($d in $toolDrift) { Write-Host "  WARNING: $d" -ForegroundColor Yellow }

# Every DLL the shipped binaries import must be part of Windows itself. Same list as upstream's
# windows-release.yml, plus the ones a Tauri/WebView2 exe imports, and mmdevapi.dll (the Windows
# audio endpoint API, in System32 since Vista) for the EQ panel's spectrum capture.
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

# --- 2. Build inputs that are not in the lockfiles ----------------------------------------------
# The player-cipher table baked into the exe, as upstream's release workflow does, but from a
# pinned commit with a pinned hash instead of whatever the registry holds today. The app still
# refreshes it at run time.
$cipherFile = Join-Path $Root 'src-tauri\cipher_configs.json'
$cipherOriginal = Join-Path $MpvDir 'cipher_configs.source.json'
Copy-Item -LiteralPath $cipherFile $cipherOriginal -Force
$cipherSnapshot = Join-Path $MpvDir 'cipher_configs.json'
Step "Player-cipher snapshot: $($Inputs.cipherRegistry.url)"
if (-not (Test-Path $cipherSnapshot) -or (Sha256 $cipherSnapshot) -ne $Inputs.cipherRegistry.sha256) {
    & curl.exe -fsSL -o $cipherSnapshot $Inputs.cipherRegistry.url
    if ($LASTEXITCODE) { Fail 'Downloading the player-cipher snapshot failed.' }
}
if ((Sha256 $cipherSnapshot) -ne $Inputs.cipherRegistry.sha256) { Fail 'The player-cipher snapshot does not match its pinned SHA-256.' }
$cipherPlayers = @((Get-Content -LiteralPath $cipherSnapshot -Raw | ConvertFrom-Json).players.PSObject.Properties).Count
if ($cipherPlayers -lt 1) { Fail 'The player-cipher snapshot has no players.' }

# Last.fm keys are optional and never recorded: only whether the builder supplied them.
$lastFmKeys = Test-Path -LiteralPath (Join-Path $Root 'src-tauri\lastfm.keys')
Write-Host ("  Last.fm keys: " + $(if ($lastFmKeys) { 'src-tauri\lastfm.keys found, scrobbling will work' } else { 'none (src-tauri\lastfm.keys absent), scrobbling will say it is not configured' }))

# --- 3. Build ------------------------------------------------------------------------------------
# Cargo names the exe after the package; some Tauri CLI versions rename it to productName.
$exeNames = @('limusic-app.exe', 'Limusic PEQ.exe') | ForEach-Object { Join-Path $Root "target\release\$_" }
if (-not $StageOnly) {
    # A fresh build must not stage an older exe left over from another build.
    $exeNames | Where-Object { Test-Path -LiteralPath $_ } | ForEach-Object { Remove-Item -LiteralPath $_ }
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
    Copy-Item -LiteralPath $cipherSnapshot $cipherFile -Force
    try {
        & npx --yes "@tauri-apps/cli@$($Inputs.tauriCli)" build --no-bundle --features portable `
            --config tauri.portable.conf.json -- --locked
        $tauriExit = $LASTEXITCODE
    } finally {
        # Leave the tracked file byte for byte as it was in the source.
        Copy-Item -LiteralPath $cipherOriginal $cipherFile -Force
        Pop-Location
    }
    if ($tauriExit) { Fail 'tauri build failed.' }
}
# Looked up after the build, so a fresh build finds the exe it just made.
$exe = $exeNames | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (-not $exe) { Fail 'No limusic-app.exe in target\release.' }
$exeImports = Assert-Imports $exe @('libmpv-2.dll')

# --- 4. Stage ------------------------------------------------------------------------------------
Step 'Staging dist\Limusic-PEQ'
$Dist = Join-Path $Root 'dist'
$Stage = Join-Path $Dist 'Limusic-PEQ'
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path (Join-Path $Stage 'licenses') | Out-Null
Copy-Item $exe (Join-Path $Stage 'limusic.exe')
Copy-Item $dll (Join-Path $Stage 'libmpv-2.dll')
# Karaoke (upstream 1.5) loads ONNX Runtime by full path only when it is switched on, and that
# runtime needs the VC++ runtime 14.44 or newer. Like upstream's installer, ship it in
# `vcruntime\` next to the exe (the app's resource folder), so karaoke works on a PC without the
# Visual C++ Redistributable. limusic.exe itself does not import these (static CRT).
$vcStage = Join-Path $Stage 'vcruntime'
New-Item -ItemType Directory -Force -Path $vcStage | Out-Null
$redistRoot = Join-Path $vs 'VC\Redist\MSVC'
$redistTxt = Join-Path $vs 'VC\Auxiliary\Build\Microsoft.VCRedistVersion.default.txt'
$redistVersion = $null
if (Test-Path -LiteralPath $redistTxt) { $redistVersion = (Get-Content -Raw -LiteralPath $redistTxt).Trim() }
if (-not $redistVersion) {
    $newest = @(Get-ChildItem -Directory -LiteralPath $redistRoot -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^\d+\.\d+\.\d+' } | Sort-Object { [version]$_.Name } -Descending)
    if ($newest.Count) { $redistVersion = $newest[0].Name }
}
if (-not $redistVersion) { Fail "No VC++ redistributable found under $redistRoot." }
$crt = @(Get-ChildItem -Directory -LiteralPath (Join-Path $redistRoot "$redistVersion\x64") -Filter 'Microsoft.VC*.CRT' -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending)
if (-not $crt.Count) { Fail "No Microsoft.VC*.CRT folder in $redistRoot\$redistVersion\x64." }
$vcRuntime = [ordered]@{}
foreach ($name in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll', 'msvcp140_1.dll') {
    $src = Join-Path $crt[0].FullName $name
    if (-not (Test-Path -LiteralPath $src)) { Fail "Missing $name in $($crt[0].FullName)." }
    $vi = (Get-Item -LiteralPath $src).VersionInfo
    if (-not ($vi.FileMajorPart -gt 14 -or ($vi.FileMajorPart -eq 14 -and $vi.FileMinorPart -ge 44))) {
        Fail "$name is $($vi.FileMajorPart).$($vi.FileMinorPart); karaoke needs 14.44 or newer. Update Visual Studio Build Tools."
    }
    Copy-Item -LiteralPath $src (Join-Path $vcStage $name)
    $vcRuntime[$name] = "$($vi.FileMajorPart).$($vi.FileMinorPart).$($vi.FileBuildPart).$($vi.FilePrivatePart)"
}
Write-Host "  VC++ runtime for karaoke: $redistVersion ($($vcRuntime['vcruntime140.dll']))"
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
    toolDrift      = @($toolDrift)
    vcRuntime      = $vcRuntime
    cipherRegistry = [ordered]@{ url = $Inputs.cipherRegistry.url; sha256 = $Inputs.cipherRegistry.sha256; players = $cipherPlayers }
    lastFmKeys     = $lastFmKeys
    # -StageOnly re-staged an earlier build; the inputs above are then what this run checked,
    # not necessarily what that exe was compiled from.
    stageOnly      = [bool]$StageOnly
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
    note    = 'Every import is part of Windows except libmpv-2.dll, which ships alongside. vcruntime\ is loaded by full path only when karaoke is on. WebView2 is the system Evergreen runtime.'
} | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 (Join-Path $Stage 'runtime-manifest.json')

# --- 5. ZIP --------------------------------------------------------------------------------------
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
