<#
.SYNOPSIS
  Check Limusic-PEQ-win-x64-portable on the PC that will run it. Needs no build tools or admin.

.DESCRIPTION
  Read-only except for one short test launch of the app. It never changes a policy, a security
  setting or the registry, and it never removes the download mark from files.

      # Check the ZIP against its .sha256, unpack it next to the ZIP, then check the folder:
      powershell -ExecutionPolicy Bypass -File verify-portable.ps1 -Zip .\Limusic-PEQ-win-x64-portable.zip

      # Check an already unpacked folder (this script also ships inside it):
      powershell -ExecutionPolicy Bypass -File .\Limusic-PEQ\verify-portable.ps1

  Checks, each reported as PASS, WARN or FAIL:
    1. The ZIP's SHA-256 matches the .sha256 file (with -Zip).
    2. Every file listed in runtime-manifest.json is present with the listed SHA-256.
    3. Windows 11 x64, the qualified target. Windows 10 is reported as a warning: it is not tested.
    4. The WebView2 Evergreen runtime is installed (machine-wide or for this user).
    5. Whether the files still carry the "downloaded from the internet" mark (information only).
    6. Smart App Control and AppLocker state (information only; this script cannot tell whether
       a policy will allow the app, only the test launch can).
    7. Test launch: the app starts and keeps running for -Seconds seconds; a missing DLL or a
       blocked start is reported with its exit code. The app is closed afterwards.
    8. The app wrote its data under %APPDATA% / %LOCALAPPDATA%\com.limusic.peq.portable and
       nothing inside its own folder.

  A report is written next to the app as verify-report.txt.
#>
[CmdletBinding()]
param(
    [string]$Zip,
    [string]$Folder,
    [int]$Seconds = 15,
    [switch]$NoLaunch
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$AppId = 'com.limusic.peq.portable'
$WebView2Guid = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
$results = New-Object System.Collections.Generic.List[object]
function Report($status, $check, $detail) {
    $results.Add([pscustomobject]@{ Status = $status; Check = $check; Detail = $detail })
    $color = @{ PASS = 'Green'; WARN = 'Yellow'; FAIL = 'Red'; INFO = 'Gray' }[$status]
    Write-Host ('[{0}] {1}: {2}' -f $status, $check, $detail) -ForegroundColor $color
}
function Sha256($p) { (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLowerInvariant() }
# A registry value, or $null when the key or the value is absent. Strict mode throws on reading a
# property that is not there, so check before reading.
function RegValue($path, $name) {
    $item = Get-ItemProperty -LiteralPath $path -ErrorAction SilentlyContinue
    if ($null -eq $item -or $null -eq $item.PSObject.Properties[$name]) { return $null }
    return $item.PSObject.Properties[$name].Value
}

# --- 1. ZIP --------------------------------------------------------------------------------------
if ($Zip) {
    if (-not (Test-Path -LiteralPath $Zip -PathType Leaf)) {
        Write-Host "ERROR: $Zip not found." -ForegroundColor Red; exit 1
    }
    $Zip = (Resolve-Path -LiteralPath $Zip).Path
    $sumFile = "$Zip.sha256"
    if (Test-Path -LiteralPath $sumFile) {
        $sumText = "$(Get-Content -LiteralPath $sumFile -Raw)".Trim()
        $expected = if ($sumText) { ($sumText -split '\s+')[0].ToLowerInvariant() } else { '(empty file)' }
        $actual = Sha256 $Zip
        if ($actual -eq $expected) { Report PASS 'ZIP checksum' $actual }
        else { Report FAIL 'ZIP checksum' "expected $expected, got $actual. Download it again."; }
    } else {
        Report WARN 'ZIP checksum' "No $([IO.Path]::GetFileName($sumFile)) next to the ZIP; compare Get-FileHash by hand."
    }
    if (-not $Folder) { $Folder = Join-Path (Split-Path $Zip) 'Limusic-PEQ' }
    if (-not ($results | Where-Object Status -eq 'FAIL')) {
        if (Test-Path $Folder) {
            Report INFO 'Unpack' "$Folder already exists; checking it as it is (delete it to unpack fresh)."
        } else {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            [IO.Compression.ZipFile]::ExtractToDirectory($Zip, (Split-Path $Folder))
            Report INFO 'Unpack' $Folder
        }
    }
}
if (-not $Folder) { $Folder = $PSScriptRoot }
if (-not (Test-Path -LiteralPath $Folder -PathType Container)) {
    Write-Host "ERROR: folder $Folder not found." -ForegroundColor Red; exit 1
}
$Folder = (Resolve-Path -LiteralPath $Folder).Path
$exe = Join-Path $Folder 'limusic.exe'

# --- 2. Files ------------------------------------------------------------------------------------
$manifestPath = Join-Path $Folder 'runtime-manifest.json'
if (-not (Test-Path $manifestPath)) {
    Report FAIL 'Files' "runtime-manifest.json not found in $Folder. Is this the Limusic-PEQ folder?"
} else {
    $manifest = $null
    try { $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json } catch { }
    $listed = if ($manifest -and $manifest.PSObject.Properties['files']) { @($manifest.files) } else { @() }
    $bad = @()
    if (-not $listed.Count) { $bad += 'runtime-manifest.json is unreadable or lists no files' }
    foreach ($f in $listed) {
        $p = Join-Path $Folder ($f.path -replace '/', '\')
        if (-not (Test-Path -LiteralPath $p)) { $bad += "missing $($f.path)" }
        elseif ((Sha256 $p) -ne $f.sha256) { $bad += "changed $($f.path)" }
    }
    foreach ($required in 'limusic.exe', 'libmpv-2.dll', 'vcruntime\vcruntime140.dll') {
        if (-not (Test-Path (Join-Path $Folder $required))) { $bad += "missing $required" }
    }
    if ($bad) { Report FAIL 'Files' ($bad -join '; ') }
    else { Report PASS 'Files' "$($listed.Count) files match runtime-manifest.json" }
}

# --- 3. Windows ----------------------------------------------------------------------------------
$os = [Environment]::OSVersion.Version
if (-not [Environment]::Is64BitOperatingSystem) { Report FAIL 'Windows' '64-bit Windows is required.' }
elseif ($os.Major -lt 10 -or $os.Build -lt 17763) { Report FAIL 'Windows' "Build $($os.Build) is too old for WebView2-based apps; this build targets Windows 11." }
elseif ($os.Build -lt 22000) { Report WARN 'Windows' "$($os.ToString()) is Windows 10. This build targets Windows 11 and has not been tested on Windows 10." }
else { Report PASS 'Windows' "$($os.ToString()) x64 (Windows 11)" }

# --- 4. WebView2 ---------------------------------------------------------------------------------
$wv = $null
foreach ($key in "HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\$WebView2Guid",
                 "HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\$WebView2Guid",
                 "HKCU:\Software\Microsoft\EdgeUpdate\Clients\$WebView2Guid") {
    $pv = RegValue $key 'pv'
    if ($pv -and $pv -ne '0.0.0.0') { $wv = "$pv ($($key.Split(':')[0]))"; break }
}
if ($wv) { Report PASS 'WebView2 runtime' $wv }
else {
    Report FAIL 'WebView2 runtime' ('Not found. Limusic draws its window with Microsoft Edge WebView2. ' +
        'Install the Evergreen runtime (a per-user install needs no admin), or ask IT; see README-portable.md.')
}

# --- 5. Download mark ----------------------------------------------------------------------------
$marked = @(Get-ChildItem -LiteralPath $Folder -Recurse -File | Where-Object {
    Get-Item -LiteralPath $_.FullName -Stream Zone.Identifier -ErrorAction SilentlyContinue })
if ($marked.Count) {
    Report INFO 'Download mark' ("$($marked.Count) files are marked as downloaded, so Windows may ask before " +
        'running limusic.exe. See README-portable.md, "First start".')
} else { Report INFO 'Download mark' 'none' }

# --- 6. Policies (information only) --------------------------------------------------------------
$sac = RegValue 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy' 'VerifiedAndReputablePolicyState'
$sacText = switch ($sac) { 0 { 'off' } 1 { 'ON: unsigned apps such as this one are blocked' } 2 { 'evaluation mode' } default { 'not present' } }
Report INFO 'Smart App Control' $sacText
try {
    $rules = @((Get-AppLockerPolicy -Effective -ErrorAction Stop).RuleCollections | Where-Object { $_.Count -gt 0 })
    if ($rules.Count) { Report INFO 'AppLocker' "rules are in effect ($($rules.Count) collections); only the test launch shows whether this folder is allowed" }
    else { Report INFO 'AppLocker' 'no rules in effect' }
} catch { Report INFO 'AppLocker' 'could not be read from this account' }

# --- 7. Test launch ------------------------------------------------------------------------------
$roaming = Join-Path $env:APPDATA $AppId
$local = Join-Path $env:LOCALAPPDATA $AppId
$before = @(Get-ChildItem -LiteralPath $Folder -Recurse -Force | ForEach-Object FullName)
if ($NoLaunch) { Report INFO 'Test launch' 'skipped (-NoLaunch)' }
elseif (-not (Test-Path $exe)) { Report FAIL 'Test launch' 'limusic.exe is missing.' }
else {
    $proc = $null
    try {
        $proc = Start-Process -FilePath $exe -WorkingDirectory $Folder -PassThru
    } catch {
        Report FAIL 'Test launch' ("Windows refused to start limusic.exe: $($_.Exception.Message). " +
            'This is usually Smart App Control, AppLocker or WDAC; see README-portable.md, "If Windows blocks it".')
    }
    if ($proc) {
        $exited = $proc.WaitForExit($Seconds * 1000)
        if ($exited) {
            $code = $proc.ExitCode
            $hex = '0x{0:X8}' -f [int]$code   # an Int32 formats as its two's complement, e.g. 0xC0000135
            $why = switch ($hex) {
                '0xC0000135' { 'a DLL was not found (is libmpv-2.dll next to limusic.exe?)' }
                '0xC0000142' { 'a DLL failed to initialise' }
                '0xC000007B' { 'a 32-bit/64-bit DLL mix-up' }
                '0xC0000022' { 'access denied, often an application control policy' }
                default { 'see the log in %APPDATA%\com.limusic.peq.portable' }
            }
            Report FAIL 'Test launch' "limusic.exe exited after start with $hex ($code): $why"
        } else {
            Report PASS 'Test launch' "still running after $Seconds s (pid $($proc.Id))"
            [void]$proc.CloseMainWindow()
            if (-not $proc.WaitForExit(5000)) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
            # WebView2 child processes exit with their parent.
        }
    }

    # --- 8. Where it wrote -----------------------------------------------------------------------
    Start-Sleep -Seconds 2
    $after = @(Get-ChildItem -LiteralPath $Folder -Recurse -Force | ForEach-Object FullName)
    $new = @($after | Where-Object { $before -notcontains $_ -and $_ -notlike '*verify-report.txt' })
    if ($new.Count) { Report WARN 'Data location' ("The app wrote into its own folder: " + (($new | Select-Object -First 5) -join ', ')) }
    elseif ((Test-Path $roaming) -or (Test-Path $local)) {
        Report PASS 'Data location' "$roaming ; $local (its own folder is untouched)"
    } else { Report WARN 'Data location' "Nothing written to $roaming or $local yet." }
}

# --- Summary -------------------------------------------------------------------------------------
$fails = @($results | Where-Object Status -eq 'FAIL').Count
$warns = @($results | Where-Object Status -eq 'WARN').Count
$summary = if ($fails) { "FAILED: $fails check(s) failed, $warns warning(s)." } elseif ($warns) { "PASSED with $warns warning(s)." } else { 'PASSED.' }
$reportPath = Join-Path $Folder 'verify-report.txt'
@(
    "Limusic PEQ portable check, $((Get-Date).ToString('s'))"
    "Folder: $Folder"
    "Windows: $([Environment]::OSVersion.VersionString)"
    ''
    ($results | Format-Table -AutoSize -Wrap | Out-String -Width 200).TrimEnd()
    ''
    $summary
) | Set-Content -Encoding utf8 $reportPath
Write-Host "`n$summary Report: $reportPath" -ForegroundColor $(if ($fails) { 'Red' } elseif ($warns) { 'Yellow' } else { 'Green' })
exit [int]($fails -gt 0)
