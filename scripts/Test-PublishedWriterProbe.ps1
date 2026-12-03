param([Parameter(Mandatory)][ValidateSet('x64', 'arm64')][string]$Arch)

# Run only on a fresh GitHub-hosted Windows runner. This deliberately invokes a
# verified historical helper against that runner's disposable user profile.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or -not $env:RUNNER_TEMP) {
    throw 'This probe requires a fresh GitHub-hosted runner; never run it on a user machine.'
}
if (($Arch -ceq 'x64' -and $env:RUNNER_ARCH -cne 'X64') -or ($Arch -ceq 'arm64' -and $env:RUNNER_ARCH -cne 'ARM64')) {
    throw 'The historical sample architecture does not match the native runner.'
}
$localRoot = [Environment]::GetFolderPath([Environment+SpecialFolder]::LocalApplicationData)
if (-not $localRoot -or [IO.Path]::GetFullPath($localRoot) -ine [IO.Path]::GetFullPath($env:LOCALAPPDATA)) {
    throw 'The runner local profile could not be verified.'
}
$oldRoot = Join-Path $localRoot 'CodexUsageOverlay'
$newRoot = Join-Path $localRoot 'QuotaMaestro'
$claudeConfig = Join-Path ([Environment]::GetFolderPath([Environment+SpecialFolder]::UserProfile)) '.claude.json'
if ((Test-Path -LiteralPath $oldRoot) -or (Test-Path -LiteralPath $newRoot) -or (Test-Path -LiteralPath $claudeConfig)) {
    throw 'The runner profile is not empty; refusing to run the historical helper.'
}
$sampleRoot = Join-Path $env:RUNNER_TEMP ('migration-probe-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $sampleRoot | Out-Null
& gh release download v1.11.3 --repo SeptYagu/quota-maestro --dir $sampleRoot
if ($LASTEXITCODE -ne 0) { throw 'Could not download the historical release.' }
$config = Get-Content -LiteralPath 'src-tauri/tauri.conf.json' -Raw | ConvertFrom-Json
$keyText = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($config.plugins.updater.pubkey))
$keyBytes = [Convert]::FromBase64String(($keyText -split "`n")[1].Trim())
$keyHash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($keyBytes)).ToLowerInvariant()
if ($keyHash -cne 'b77f4aba4a91140e55d2ea953f41941b8236b18db882dc1d7613dd1ff8b33c81') {
    throw 'The historical updater public key does not match the frozen baseline.'
}
$config.version = '1.11.3'
$configPath = Join-Path $sampleRoot 'verification-config.json'
$config | ConvertTo-Json -Depth 50 | Set-Content -LiteralPath $configPath -Encoding utf8NoBOM
& cargo run --manifest-path src-tauri/Cargo.toml --locked -p release-verifier -- $configPath $sampleRoot 'SeptYagu/quota-maestro' 'v1.11.3'
if ($LASTEXITCODE -ne 0) { throw 'Historical release signature verification failed.' }
# Inspect the actual signed MSI without installing it or launching the app.
$msiPath = Join-Path $sampleRoot "codex-usage-overlay_1.11.3_${Arch}_en-US.msi"
$installer = New-Object -ComObject WindowsInstaller.Installer
$database = $installer.OpenDatabase($msiPath, 0)
$view = $database.OpenView('SELECT * FROM `Directory`')
$view.Execute()
try {
    while ($row = $view.Fetch()) {
        Write-Output ("MSI directory: {0} | {1} | {2}" -f $row.StringData(1), $row.StringData(2), $row.StringData(3))
    }
} finally { $view.Close() }

$archive = Join-Path $sampleRoot "CodexUsageOverlay-v1.11.3-Windows-$Arch.zip"
$archiveHash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
# The release verifier above authenticated this exact archive before staging.
& cargo run --quiet --manifest-path src-tauri/Cargo.toml --locked -p portable-update-archive --bin published-archive-probe -- $archive
if ($LASTEXITCODE -ne 0) { throw 'Historical portable archive staging failed.' }
$binaryRoot = Join-Path $sampleRoot 'extracted'
Expand-Archive -LiteralPath $archive -DestinationPath $binaryRoot
$helper = Join-Path $binaryRoot 'claude-usage-bridge.exe'
if (-not (Test-Path -LiteralPath $helper -PathType Leaf)) { throw 'Historical Claude helper is missing.' }
$antigravityHelper = Join-Path $binaryRoot 'antigravity-usage-bridge.exe'
if (-not (Test-Path -LiteralPath $antigravityHelper -PathType Leaf)) { throw 'Historical Antigravity helper is missing.' }
$created = $false
$mutex = [Threading.Mutex]::new($true, 'com.codex.usage.overlay-sim', [ref]$created)
if (-not $created) { $mutex.Dispose(); throw 'The runner already has the application mutex.' }
try {
    # Synthetic input only. The old helper must write even while the app mutex
    # is held, demonstrating that mutex alone cannot guard migration.
    '{"rate_limits":{"five_hour":{"used_percentage":23}}}' | & $helper statusline | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Historical helper failed.' }
    $snapshot = Join-Path $oldRoot 'claude-rate-limits.json'
    if (-not (Test-Path -LiteralPath $snapshot -PathType Leaf)) { throw 'No historical helper write observed.' }
    $parsed = Get-Content -LiteralPath $snapshot -Raw | ConvertFrom-Json
    if ($parsed.fiveHour.usedPercent -ne 23) { throw 'Historical helper did not write the synthetic observation.' }
    Write-Output "PASS: signed v1.11.3 $Arch helper wrote synthetic data while app mutex was held; ZIP SHA-256 $archiveHash"
    '{"rate_limits":{"gemini-5h":{"used_percentage":24}}}' | & $antigravityHelper statusline | Out-Null
    $antigravitySnapshot = Join-Path $oldRoot 'antigravity-rate-limits.json'
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $antigravitySnapshot -PathType Leaf) -or
        (Get-Content -LiteralPath $antigravitySnapshot -Raw | ConvertFrom-Json).gemini.fiveHour.usedPercent -ne 24) {
        throw 'Historical Antigravity helper did not write the synthetic observation.'
    }
    Write-Output "PASS: signed v1.11.3 $Arch Antigravity helper wrote synthetic data while app mutex was held"
    # A lock on one old data file cannot protect every file in the old root.
    $guard = Join-Path $oldRoot 'claude-guard.json'
    '{"enabled":true,"fiveHourThresholdPercent":90,"weeklyThresholdPercent":0,"locale":"en"}' |
        Set-Content -LiteralPath $guard -Encoding utf8NoBOM
    $lockedFile = [IO.File]::Open($snapshot, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        '{}' | & $helper hook prompt | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'Historical hook failed.' }
        $guardState = Join-Path $oldRoot 'claude-guard-state.json'
        if (-not (Test-Path -LiteralPath $guardState -PathType Leaf)) {
            throw 'Historical hook did not write a separate file while the snapshot was locked.'
        }
        Write-Output "PASS: signed v1.11.3 $Arch hook wrote a separate old-root file while the snapshot file was locked"
        $dshArchive = Join-Path $sampleRoot 'dsh-codex-usage-overlay-bridge-0.1.2.tgz'
        $dshHash = (Get-FileHash -LiteralPath $dshArchive -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($dshHash -cne 'db2a83dcdade693b5e9a30efb0fbb3a4087d14987ba1a3d2ed2292143a601514') {
            throw 'Historical DSH companion does not match the frozen release hash.'
        }
        $dshExtract = Join-Path $sampleRoot 'dsh-extracted'
        New-Item -ItemType Directory -Path $dshExtract | Out-Null
        & tar -xzf $dshArchive -C $dshExtract
        if ($LASTEXITCODE -ne 0) { throw 'Could not extract the historical DSH companion.' }
        & node (Join-Path $PSScriptRoot 'Test-PublishedDshWriter.mjs') (Join-Path $dshExtract 'package')
        if ($LASTEXITCODE -ne 0) { throw 'Historical DSH companion probe failed.' }
    } finally { $lockedFile.Dispose() }

    # Directory share modes and child-file opens have separate semantics. Test
    # the published writer itself; never treat a successful directory open as
    # evidence that all descendants are protected.
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class MigrationDirectoryProbe {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern SafeFileHandle CreateFileW(string name, uint access, uint share,
        IntPtr security, uint disposition, uint flags, IntPtr template);
}
'@
    # An earlier child-file handle can survive acquisition of a directory
    # handle. Keep it open to test whether a writer already in flight can write.
    $retainedPath = Join-Path $oldRoot 'synthetic-retained-handle.txt'
    $childShare = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
    $retained = [IO.File]::Open($retainedPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::ReadWrite, $childShare)
    $directoryHandle = [MigrationDirectoryProbe]::CreateFileW(
        $oldRoot, 0x81, 0, [IntPtr]::Zero, 3, 0x02200000, [IntPtr]::Zero)
    if ($directoryHandle.IsInvalid) {
        $errorCode = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
        $directoryHandle.Dispose()
        $retained.Dispose()
        throw "Could not open the synthetic old root with exclusive sharing (Windows error $errorCode)."
    }
    try {
        try {
            $retained.WriteByte(1)
            $retained.Flush($true)
            Write-Output "OBSERVED: $Arch pre-opened child file remained writable while the old-root directory was exclusively opened"
        } catch {
            Write-Output "OBSERVED: $Arch pre-opened child file write failed while the old-root directory was exclusively opened"
        }
        try {
            [IO.File]::WriteAllText((Join-Path $oldRoot 'synthetic-direct-child.txt'), 'fixture')
            Write-Output "OBSERVED: $Arch direct child-file creation succeeded while the old-root directory was exclusively opened"
        } catch {
            Write-Output "OBSERVED: $Arch direct child-file creation failed while the old-root directory was exclusively opened"
        }
        '{"rate_limits":{"five_hour":{"used_percentage":41}}}' | & $helper statusline | Out-Null
        $helperExit = $LASTEXITCODE
        '{"rate_limits":{"gemini-5h":{"used_percentage":43}}}' | & $antigravityHelper statusline | Out-Null
        $antigravityExit = $LASTEXITCODE
        & node (Join-Path $PSScriptRoot 'Test-PublishedDshWriter.mjs') (Join-Path $dshExtract 'package') --observe-exclusive
        if ($LASTEXITCODE -ne 0) { throw 'Historical DSH exclusive-handle observation failed.' }
    } finally { $directoryHandle.Dispose(); $retained.Dispose() }
    $observed = (Get-Content -LiteralPath $snapshot -Raw | ConvertFrom-Json).fiveHour.usedPercent
    if ($observed -eq 41) {
        Write-Output "OBSERVED: signed v1.11.3 $Arch helper wrote under an exclusively opened old-root directory; exit $helperExit"
    } else {
        Write-Output "OBSERVED: signed v1.11.3 $Arch helper did not persist the synthetic value under an exclusively opened old-root directory; exit $helperExit"
    }
    $antigravityObserved = (Get-Content -LiteralPath $antigravitySnapshot -Raw | ConvertFrom-Json).gemini.fiveHour.usedPercent
    if ($antigravityObserved -eq 43) {
        Write-Output "OBSERVED: signed v1.11.3 $Arch Antigravity helper wrote under an exclusively opened old-root directory; exit $antigravityExit"
    } else {
        Write-Output "OBSERVED: signed v1.11.3 $Arch Antigravity helper did not persist the synthetic value under an exclusively opened old-root directory; exit $antigravityExit"
    }
    # Confirm the same writer and destination remain functional after release.
    '{"rate_limits":{"five_hour":{"used_percentage":42}}}' | & $helper statusline | Out-Null
    if ($LASTEXITCODE -ne 0 -or (Get-Content -LiteralPath $snapshot -Raw | ConvertFrom-Json).fiveHour.usedPercent -ne 42) {
        throw 'Historical writer did not recover after directory handle release.'
    }
    Write-Output "PASS: signed v1.11.3 $Arch helper wrote after directory handle release"
    '{"rate_limits":{"gemini-5h":{"used_percentage":44}}}' | & $antigravityHelper statusline | Out-Null
    if ($LASTEXITCODE -ne 0 -or (Get-Content -LiteralPath $antigravitySnapshot -Raw | ConvertFrom-Json).gemini.fiveHour.usedPercent -ne 44) {
        throw 'Historical Antigravity writer did not recover after directory handle release.'
    }
    Write-Output "PASS: signed v1.11.3 $Arch Antigravity helper wrote after directory handle release"
    & node (Join-Path $PSScriptRoot 'Test-PublishedDshWriter.mjs') (Join-Path $dshExtract 'package')
    if ($LASTEXITCODE -ne 0) { throw 'Historical DSH companion did not recover after directory handle release.' }
    Write-Output "PASS: historical $Arch DSH companion wrote after directory handle release"
} finally {
    $mutex.ReleaseMutex()
    $mutex.Dispose()
}
# The MSI is installed only after signature verification on this disposable
# runner. The custom directory has no old default-path marker.
$installDir = Join-Path $sampleRoot 'Custom MSI Install'
$msiLog = Join-Path $sampleRoot 'msi-install.log'
$msiexec = Join-Path $env:SystemRoot 'System32/msiexec.exe'
$install = Start-Process -FilePath $msiexec -WindowStyle Hidden -Wait -PassThru -ArgumentList @(
    '/i', ('"' + $msiPath + '"'), '/qn', '/norestart',
    ('INSTALLDIR="' + $installDir + '"'), '/l*v', ('"' + $msiLog + '"')
)
if ($install.ExitCode -ne 0) { throw "Historical MSI custom installation failed with exit code $($install.ExitCode)." }
$installedExe = Join-Path $installDir 'codex-usage-overlay.exe'
if (-not (Test-Path -LiteralPath $installedExe -PathType Leaf)) { throw 'MSI did not install its app into the requested custom directory.' }
if (Test-Path -LiteralPath (Join-Path $installDir 'uninstall.exe')) { throw 'The custom MSI directory unexpectedly contains an NSIS uninstaller.' }
$oldPath = $installedExe.ToLowerInvariant()
if ($oldPath.Contains('\appdata\local\programs\codex-usage-overlay') -or
    $oldPath.Contains('\program files\codex-usage-overlay') -or
    $oldPath.Contains('\program files (x86)\codex-usage-overlay')) {
    throw 'The chosen test directory accidentally matches an old default installation path.'
}
# Resolve the installed executable through the MSI database and Installer API;
# this is evidence for a possible exact ownership check, not updater testing.
$productCode = $null
$propertyView = $database.OpenView('SELECT * FROM `Property`')
$propertyView.Execute()
try {
    while ($row = $propertyView.Fetch()) {
        if ($row.StringData(1) -ceq 'ProductCode') { $productCode = $row.StringData(2); break }
    }
} finally { $propertyView.Close() }
if (-not $productCode) { throw 'MSI ProductCode is missing.' }
$fileComponent = $null
$fileView = $database.OpenView('SELECT * FROM `File`')
$fileView.Execute()
try {
    while ($row = $fileView.Fetch()) {
        $fileName = ($row.StringData(3) -split '\|')[-1]
        if ($fileName -ieq 'codex-usage-overlay.exe') { $fileComponent = $row.StringData(2); break }
    }
} finally { $fileView.Close() }
if (-not $fileComponent) { throw 'MSI executable component is missing.' }
$componentGuid = $null
$componentView = $database.OpenView('SELECT * FROM `Component`')
$componentView.Execute()
try {
    while ($row = $componentView.Fetch()) {
        if ($row.StringData(1) -ceq $fileComponent) { $componentGuid = $row.StringData(2); break }
    }
} finally { $componentView.Close() }
if (-not $componentGuid) { throw 'MSI executable component GUID is missing.' }
$componentPath = $installer.ComponentPath($productCode, $componentGuid)
if ([IO.Path]::GetFullPath($componentPath) -ine [IO.Path]::GetFullPath($installedExe)) {
    throw 'Windows Installer did not resolve the executable to the custom installation path.'
}
Write-Output "PASS: Windows Installer resolved the signed $Arch MSI executable component to its actual custom path"
# Run the independent ownership prototype against the installed product; it
# reads the cached registered MSI rather than this downloaded sample database.
. (Join-Path $PSScriptRoot 'Find-LegacyMsiOwner.ps1')
$owner = Find-LegacyMsiOwner -Executable $installedExe
if ($owner.State -cne 'Msi' -or $owner.ProductCode -ine $productCode) {
    throw 'The read-only owner prototype did not identify the installed MSI.'
}
$portableCopy = Join-Path $sampleRoot 'portable-copy.exe'
Copy-Item -LiteralPath $installedExe -Destination $portableCopy
$unknown = Find-LegacyMsiOwner -Executable $portableCopy
if ($unknown.State -cne 'Unknown') { throw 'The ownership prototype misidentified an unrelated copy.' }
Write-Output "PASS: read-only $Arch MSI ownership prototype identifies the installed path and leaves a separate copy unknown"
$nativeOwner = & cargo run --quiet --manifest-path src-tauri/Cargo.toml --locked -p legacy-msi-owner -- $installedExe
if ($LASTEXITCODE -ne 0 -or ($nativeOwner | Out-String).Trim() -cne 'msi') {
    throw 'The native ownership prototype did not identify the installed MSI.'
}
$nativeUnknown = & cargo run --quiet --manifest-path src-tauri/Cargo.toml --locked -p legacy-msi-owner -- $portableCopy
if ($LASTEXITCODE -ne 0 -or ($nativeUnknown | Out-String).Trim() -cne 'unknown') {
    throw 'The native ownership prototype misidentified a separate copy.'
}
Write-Output "PASS: native $Arch MSI ownership identifies the installed path and leaves a separate copy unknown"
$blockedMsi = & cargo run --quiet --manifest-path src-tauri/Cargo.toml --locked -p legacy-msi-owner -- --reject-detected-msi $installedExe
if ($LASTEXITCODE -ne 0 -or ($blockedMsi | Out-String).Trim() -cne 'blocked') {
    throw 'The portable update guard did not reject the known MSI installation.'
}
$notDetected = & cargo run --quiet --manifest-path src-tauri/Cargo.toml --locked -p legacy-msi-owner -- --reject-detected-msi $portableCopy
if ($LASTEXITCODE -ne 0 -or ($notDetected | Out-String).Trim() -cne 'not-detected') {
    throw 'The portable update guard incorrectly rejected the separate sample.'
}
Write-Output "PASS: portable update guard rejects the identified $Arch MSI; the unmatched copy remains unproven"
Write-Output "PASS: signed v1.11.3 $Arch MSI installed into a custom directory with neither old detection marker; no application was launched by the probe"
& cargo run --quiet --manifest-path src-tauri/Cargo.toml --locked -p migration-policy --bin migration-path-probe
if ($LASTEXITCODE -ne 0) { throw 'Directory rename diagnostic failed.' }
& (Join-Path $PSScriptRoot 'Test-MigrationReadonlyParent.ps1')
if ($Arch -ceq 'x64') {
    & (Join-Path $PSScriptRoot 'Test-PublishedLegacyUpdater.ps1')
}

# The disposable hosted runner owns all created data; do not touch local user profiles.
