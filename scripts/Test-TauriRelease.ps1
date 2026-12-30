$ErrorActionPreference = 'Stop'
$fixtureRoot = Join-Path ([IO.Path]::GetTempPath()) ('codex-release-test-' + [Guid]::NewGuid().ToString('N'))
$originalMode = $env:CODEX_PACKAGING_TEST_MODE
try {
    foreach ($relative in @('scripts', 'node_modules\.bin', 'src-tauri\target\release\bundle\nsis', 'src-tauri\target\release\bundle\msi')) {
        New-Item -ItemType Directory -Path (Join-Path $fixtureRoot $relative) -Force | Out-Null
    }
    $buildScript = Join-Path $fixtureRoot 'scripts\Build-TauriRelease.ps1'
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Build-TauriRelease.ps1') -Destination $buildScript
    $mergeScript = Join-Path $fixtureRoot 'scripts\Merge-TauriRelease.ps1'
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Merge-TauriRelease.ps1') -Destination $mergeScript
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'ReleaseAssets.ps1') -Destination (Join-Path $fixtureRoot 'scripts')
    $companionRoot = Join-Path $fixtureRoot 'integrations/dsh-bridge'
    New-Item -ItemType Directory -Path $companionRoot -Force | Out-Null
    [IO.File]::WriteAllText((Join-Path $companionRoot 'package.json'), '{"name":"dsh-codex-usage-overlay-bridge","version":"0.1.0"}')
    # First branded version in release-verifier. Earlier versions use legacy asset names.
    [IO.File]::WriteAllText((Join-Path $fixtureRoot 'src-tauri\tauri.conf.json'), '{"version":"1.12.2"}')
    foreach ($relative in @('README.md', 'README.en.md')) {
        [IO.File]::WriteAllText((Join-Path $fixtureRoot $relative), "test fixture: $relative")
    }
    $executables = @('QuotaMaestro.exe', 'codex-usage-updater.exe', 'claude-usage-bridge.exe', 'antigravity-usage-bridge.exe')
    # Minimal PE headers: the packaging script checks each binary's machine type.
    function Write-FixtureBinaries([int]$Machine) {
        foreach ($name in $executables) {
            $bytes = [byte[]]::new(0x80)
            $bytes[0] = 0x4D; $bytes[1] = 0x5A
            [BitConverter]::GetBytes([int]0x40).CopyTo($bytes, 0x3C)
            [BitConverter]::GetBytes([uint32]0x4550).CopyTo($bytes, 0x40)
            [BitConverter]::GetBytes([uint16]$Machine).CopyTo($bytes, 0x44)
            [Text.Encoding]::ASCII.GetBytes("fixture $name").CopyTo($bytes, 0x48)
            [IO.File]::WriteAllBytes((Join-Path $fixtureRoot "src-tauri\target\release\$name"), $bytes)
        }
    }
    function Assert-PortableFixture([string]$ArchivePath) {
        # Independent contract: in particular, don't let the packager and its
        # own archive check both omit a bridge or map it to the other helper.
        $expected = [ordered]@{
            'QuotaMaestro.exe' = 'src-tauri\target\release\QuotaMaestro.exe'
            'CodexUsageOverlay.exe' = 'src-tauri\target\release\QuotaMaestro.exe'
            'CodexUsageUpdater.exe' = 'src-tauri\target\release\codex-usage-updater.exe'
            'claude-usage-bridge.exe' = 'src-tauri\target\release\claude-usage-bridge.exe'
            'antigravity-usage-bridge.exe' = 'src-tauri\target\release\antigravity-usage-bridge.exe'
            'README.md' = 'README.md'
            'README.en.md' = 'README.en.md'
        }
        $archive = [IO.Compression.ZipFile]::OpenRead($ArchivePath)
        try {
            if ($archive.Entries.Count -ne $expected.Count) { throw 'Unexpected portable entry count' }
            foreach ($name in $expected.Keys) {
                $entry = $archive.GetEntry($name)
                if (-not $entry) { throw "Missing portable entry $name" }
                $stream = $entry.Open()
                try { $actual = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
                finally { $stream.Dispose() }
                $source = Join-Path $fixtureRoot $expected[$name]
                if ($actual -cne (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash) {
                    throw "Wrong portable payload for $name in $ArchivePath"
                }
            }
        } finally { $archive.Dispose() }
    }
    Write-FixtureBinaries 0x8664
    foreach ($arch in @('x64', 'arm64')) {
        foreach ($relative in @("src-tauri\target\release\bundle\nsis\QuotaMaestro_1.12.2_$arch-setup.exe",
            "src-tauri\target\release\bundle\msi\QuotaMaestro_1.12.2_${arch}_en-US.msi")) {
            [IO.File]::WriteAllText((Join-Path $fixtureRoot $relative), "test fixture: $relative")
        }
    }
    # Structurally valid Minisign fixture, not a cryptographic signature.
    $packet = [byte[]]::new(74)
    $packet[0] = 69; $packet[1] = 68
    $signatureText = "untrusted comment: packaging test`n$([Convert]::ToBase64String($packet))`ntrusted comment: fixture`n$([Convert]::ToBase64String([byte[]]::new(64)))`n"
    $encodedSignature = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($signatureText))
    $cliDirectory = Join-Path $fixtureRoot 'node_modules\.bin'
    [IO.File]::WriteAllText((Join-Path $cliDirectory 'signature.fixture.txt'), $encodedSignature)
    foreach ($arch in @('x64', 'arm64')) {
        foreach ($relative in @("src-tauri\target\release\bundle\nsis\QuotaMaestro_1.12.2_$arch-setup.exe.sig",
            "src-tauri\target\release\bundle\msi\QuotaMaestro_1.12.2_${arch}_en-US.msi.sig")) {
            [IO.File]::WriteAllText((Join-Path $fixtureRoot $relative), $encodedSignature)
        }
    }
    if ($IsWindows) {
        [IO.File]::WriteAllText((Join-Path $cliDirectory 'tauri.cmd'), '@echo off' + "`r`n" + 'pwsh.exe -NoProfile -File "%~dp0signer-stub.ps1" "%~3"' + "`r`n" + 'exit /b %errorlevel%' + "`r`n")
    } else {
        # Keep the Windows CLI filename but use the current pwsh on Unix.
        $shim = Join-Path $cliDirectory 'tauri.cmd'
        $command = '#!/bin/sh' + "`n" + 'exec "' + [Environment]::ProcessPath + '" -NoProfile -File "$(dirname "$0")/signer-stub.ps1" "$3"' + "`n"
        [IO.File]::WriteAllText($shim, $command)
        [IO.File]::SetUnixFileMode($shim, [IO.UnixFileMode]'UserRead, UserWrite, UserExecute')
    }
    $stub = @'
param([string]$ArchivePath)
$signature = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'signature.fixture.txt') -Raw
switch ($env:CODEX_PACKAGING_TEST_MODE) {
    'missing' { }
    'empty' { [IO.File]::WriteAllText("$ArchivePath.sig", '') }
    'invalid-base64' { [IO.File]::WriteAllText("$ArchivePath.sig", 'not a signature!') }
    'invalid-packet' {
        $text = "untrusted comment: test`nAA==`ntrusted comment: test`nAA==`n"
        [IO.File]::WriteAllText("$ArchivePath.sig", [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($text)))
    }
    'signer-failure' { exit 7 }
    default { [IO.File]::WriteAllText("$ArchivePath.sig", $signature.Trim()) }
}
Write-Output $signature.Trim()
Write-Output 'Make sure to include this into the signature field of your update server.'
exit 0
'@
    [IO.File]::WriteAllText((Join-Path $cliDirectory 'signer-stub.ps1'), $stub)
    foreach ($mode in @('valid', 'missing', 'empty', 'invalid-base64', 'invalid-packet', 'signer-failure')) {
        $env:CODEX_PACKAGING_TEST_MODE = $mode
        $caseOutput = Join-Path $fixtureRoot "output-$mode"
        $failure = $null
        try { & $buildScript -Tag v1.12.2 -OutputDirectory $caseOutput | Out-Null }
        catch { $failure = $_.Exception.Message }
        $manifestPath = Join-Path $caseOutput 'latest.json'
        if ($mode -eq 'valid') {
            if ($failure) { throw "Valid packaging failed: $failure" }
            $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
            if ($manifest.platforms.'windows-x86_64-portable'.signature -cne $encodedSignature) {
                throw 'Portable manifest signature came from console output instead of the .sig file'
            }
            if (@(Get-ChildItem -LiteralPath $caseOutput -File).Count -ne 8) { throw 'Expected eight assets' }
            $archivePath = Join-Path $caseOutput 'QuotaMaestro-v1.12.2-Windows-x64.zip'
            Assert-PortableFixture $archivePath
        } else {
            if (-not $failure) { throw "Packaging accepted $mode signature" }
            if (Test-Path -LiteralPath $manifestPath) { throw "Manifest generated for $mode signature" }
            $expectedFailure = switch ($mode) {
                'missing' { 'Missing updater signature' }
                'empty' { 'Empty updater signature' }
                'signer-failure' { 'Failed to sign the portable updater archive' }
                default { 'Malformed updater signature' }
            }
            if (-not $failure.Contains($expectedFailure)) { throw "Unexpected $mode failure: $failure" }
        }
        Write-Output "PASS: packaging $mode"
    }
    # A preview's manifest must carry the preview's own version.
    $env:CODEX_PACKAGING_TEST_MODE = 'valid'
    $failure = $null
    try { & $buildScript -Tag v1.12.2-preview.1 -OutputDirectory (Join-Path $fixtureRoot 'output-tag') | Out-Null }
    catch { $failure = $_.Exception.Message }
    if (-not $failure -or -not $failure.Contains('Tag and app versions must match')) { throw 'Packaging accepted a preview tag for a stable version' }
    Write-Output 'PASS: packaging tag mismatch'

    # x64 binaries are never packaged as arm64.
    $failure = $null
    try { & $buildScript -Tag v1.12.2 -Arch arm64 -OutputDirectory (Join-Path $fixtureRoot 'output-mislabelled') | Out-Null }
    catch { $failure = $_.Exception.Message }
    if (-not $failure -or -not $failure.Contains('Executable is not arm64')) { throw "Packaging accepted x64 binaries as arm64: $failure" }
    Write-Output 'PASS: packaging architecture mismatch'

    # An arm64 build names its own assets and updater platforms.
    Write-FixtureBinaries 0xAA64
    $armOutput = Join-Path $fixtureRoot 'output-arm64'
    & $buildScript -Tag v1.12.2 -Arch arm64 -OutputDirectory $armOutput | Out-Null
    $armManifest = Get-Content -LiteralPath (Join-Path $armOutput 'latest.json') -Raw | ConvertFrom-Json
    $armPlatforms = @($armManifest.platforms.PSObject.Properties.Name | Sort-Object)
    if (($armPlatforms -join ',') -cne 'windows-aarch64-msi,windows-aarch64-nsis,windows-aarch64-portable') {
        throw "Unexpected arm64 platforms: $($armPlatforms -join ',')"
    }
    if ($armManifest.platforms.'windows-aarch64-portable'.url -cnotlike '*/QuotaMaestro-v1.12.2-Windows-arm64.zip') {
        throw 'Unexpected arm64 portable URL'
    }
    if (@(Get-ChildItem -LiteralPath $armOutput -File).Count -ne 8) { throw 'Expected eight arm64 assets' }
    Assert-PortableFixture (Join-Path $armOutput 'QuotaMaestro-v1.12.2-Windows-arm64.zip')
    Write-Output 'PASS: packaging arm64'

    # Both architectures merge into one manifest and checksum list.
    $mergedOutput = Join-Path $fixtureRoot 'output-merged'
    $mergedParts = @((Join-Path $fixtureRoot 'output-valid'), $armOutput)
    $dates = @('2025-01-02T03:04:05Z', '2025-01-02T04:05:06Z')
    for ($i = 0; $i -lt $mergedParts.Count; $i++) {
        $path = Join-Path $mergedParts[$i] 'latest.json'
        $part = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json -AsHashtable
        $part.pub_date = $dates[$i]
        [IO.File]::WriteAllText($path, ($part | ConvertTo-Json -Depth 8))
    }
    $failure = $null
    try { & $mergeScript -Tag v1.12.2 -InputDirectory $mergedParts -OutputDirectory (Join-Path $fixtureRoot 'missing-companion') | Out-Null }
    catch { $failure = $_.Exception.Message }
    if (-not $failure -or -not $failure.Contains('dsh-codex-usage-overlay-bridge')) { throw "Merge accepted missing companion and checksum: $failure" }
    $companionName = 'dsh-codex-usage-overlay-bridge-0.1.0.tgz'
    $companion = Join-Path $mergedParts[0] $companionName
    [IO.File]::WriteAllText($companion, 'fixture companion')
    $digest = (Get-FileHash -LiteralPath $companion -Algorithm SHA256).Hash.ToLowerInvariant()
    Add-Content -LiteralPath (Join-Path $mergedParts[0] 'SHA256SUMS.txt') -Value "$digest  $companionName"
    $extra = Join-Path $mergedParts[0] 'unexpected.txt'
    [IO.File]::WriteAllText($extra, 'extra')
    $failure = $null
    try { & $mergeScript -Tag v1.12.2 -InputDirectory $mergedParts -OutputDirectory (Join-Path $fixtureRoot 'extra-asset') | Out-Null }
    catch { $failure = $_.Exception.Message }
    finally { Remove-Item -LiteralPath $extra }
    if (-not $failure -or -not $failure.Contains('unexpected.txt')) { throw "Merge accepted an unexpected asset: $failure" }
    Write-Output 'PASS: missing companion and unexpected local assets rejected'
    & $mergeScript -Tag v1.12.2 -InputDirectory $mergedParts -OutputDirectory $mergedOutput | Out-Null
    $merged = Get-Content -LiteralPath (Join-Path $mergedOutput 'latest.json') -Raw | ConvertFrom-Json
    if (@($merged.platforms.PSObject.Properties).Count -ne 6 -or $merged.version -cne '1.12.2') { throw 'Merged manifest is incomplete' }
    if (@($merged.platforms.PSObject.Properties.Value | Where-Object {
        $_.url -cnotlike 'https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.2/*'
    }).Count -gt 0) { throw 'The destination manifest must point to the release repository' }
    if (@(Get-Content -LiteralPath (Join-Path $mergedOutput 'SHA256SUMS.txt')).Count -ne 7) { throw 'Merged checksums are incomplete' }
    if (@(Get-ChildItem -LiteralPath $mergedOutput -File).Count -ne 15) { throw 'Expected fifteen merged assets' }

    $sums = @(Get-Content -LiteralPath (Join-Path $mergedOutput 'SHA256SUMS.txt'))
    foreach ($arch in 'x64', 'arm64') {
        $platformArch = @{ x64 = 'x86_64'; arm64 = 'aarch64' }[$arch]
        $part = if ($arch -eq 'x64') { $mergedParts[0] } else { $armOutput }
        $assets = [ordered]@{
            nsis = "QuotaMaestro_1.12.2_$arch-setup.exe"
            msi = "QuotaMaestro_1.12.2_${arch}_en-US.msi"
            portable = "QuotaMaestro-v1.12.2-Windows-$arch.zip"
        }
        foreach ($kind in $assets.Keys) {
            $key = "windows-$platformArch-$kind"
            $name = $assets[$kind]
            $entry = $merged.platforms.$key
            if ($entry.url -cne "https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.2/$name") {
                throw "Unexpected fixture asset for $key"
            }
            $source = if ($kind -eq 'portable') { Join-Path $part $name }
                else { Join-Path $fixtureRoot "src-tauri\target\release\bundle\$kind\$name" }
            $hash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($sums -cnotcontains "$hash  $name" -or
                (Get-FileHash -LiteralPath (Join-Path $mergedOutput $name) -Algorithm SHA256).Hash.ToLowerInvariant() -cne $hash) {
                throw "Wrong fixture contents or digest for $key"
            }
            Write-Output "PASS: synthetic $key asset mapping and checksum"
        }
    }

    # A retry of the publish job can run later and enumerate the same parts in reverse.
    Start-Sleep -Milliseconds 1100
    $retryOutput = Join-Path $fixtureRoot 'output-retry'
    & $mergeScript -Tag v1.12.2 -InputDirectory $mergedParts[1,0] -OutputDirectory $retryOutput | Out-Null
    $existing = foreach ($name in 'latest.json', 'SHA256SUMS.txt') {
        $digest = (Get-FileHash -LiteralPath (Join-Path $mergedOutput $name) -Algorithm SHA256).Hash
        if ((Get-FileHash -LiteralPath (Join-Path $retryOutput $name) -Algorithm SHA256).Hash -cne $digest) {
            throw "Repeated merge changed $name"
        }
        [pscustomobject]@{ name = $name; digest = 'sha256:' + $digest.ToLowerInvariant() }
    }
    if ($merged.pub_date -ne [datetime]::Parse($dates[1]).ToUniversalTime()) { throw 'Wrong merged publication date' }
    . (Join-Path $PSScriptRoot 'ReleaseDraftPolicy.ps1')
    $draft = [pscustomobject]@{ tagName = 'v1.12.2'; isDraft = $true; isPrerelease = $false; assets = $existing }
    $retryFiles = @(Get-ChildItem -LiteralPath $retryOutput -File)
    $pending = @(Get-DraftAssetsToUpload $draft 'v1.12.2' $retryFiles)
    if ($pending.Count -ne 13 -or $pending.Name -ccontains 'latest.json' -or $pending.Name -ccontains 'SHA256SUMS.txt') {
        throw 'Draft retry should upload only missing assets'
    }
    $retryManifest = Join-Path $retryOutput 'latest.json'
    $bytes = [IO.File]::ReadAllBytes($retryManifest)
    $bytes[0] = $bytes[0] -bxor 1
    [IO.File]::WriteAllBytes($retryManifest, $bytes)
    $failure = $null
    try { Get-DraftAssetsToUpload $draft 'v1.12.2' $retryFiles | Out-Null }
    catch { $failure = $_.Exception.Message }
    if (-not $failure -or -not $failure.Contains('different digest: latest.json')) {
        throw "Draft accepted changed manifest bytes: $failure"
    }
    Write-Output 'PASS: repeatable architecture merge and partial draft retry'

    $partPath = Join-Path $armOutput 'latest.json'
    $original = [IO.File]::ReadAllText($partPath)
    foreach ($field in 'pub_date', 'notes') {
        $invalid = $original | ConvertFrom-Json -AsHashtable
        $invalid[$field] = 'invalid'
        [IO.File]::WriteAllText($partPath, ($invalid | ConvertTo-Json -Depth 8))
        $failure = $null
        try {
            & $mergeScript -Tag v1.12.2 -InputDirectory $mergedParts -OutputDirectory (Join-Path $fixtureRoot "output-invalid-$field") | Out-Null
        } catch { $failure = $_.Exception.Message }
        finally { [IO.File]::WriteAllText($partPath, $original) }
        $expected = if ($field -eq 'pub_date') { 'invalid UTC publication date' } else { 'inconsistent release notes' }
        if (-not $failure -or -not $failure.Contains($expected)) { throw "Merge accepted invalid ${field}: $failure" }
    }

    $failure = $null
    try { & $mergeScript -Tag v1.12.2 -InputDirectory @($armOutput, $armOutput) -OutputDirectory (Join-Path $fixtureRoot 'output-duplicate') | Out-Null }
    catch { $failure = $_.Exception.Message }
    if (-not $failure -or -not $failure.Contains('Duplicate updater platform')) { throw "Merge accepted a duplicate platform: $failure" }
    $failure = $null
    try { & $mergeScript -Tag v1.12.3 -InputDirectory @($armOutput) -OutputDirectory (Join-Path $fixtureRoot 'output-wrong-tag') | Out-Null }
    catch { $failure = $_.Exception.Message }
    if (-not $failure -or -not $failure.Contains('does not match')) { throw "Merge accepted another version: $failure" }
    $failure = $null
    try { & $mergeScript -Tag v1.12.2 -InputDirectory @($armOutput) -OutputDirectory (Join-Path $fixtureRoot 'output-incomplete') | Out-Null }
    catch { $failure = $_.Exception.Message }
    if (-not $failure -or -not $failure.Contains('Expected all six Windows updater platforms')) {
        throw "Merge accepted an incomplete set of Windows assets: $failure"
    }
    $failure = $null
    try {
        & $mergeScript -Tag v1.12.2 -ReleaseRepository 'example/other-repo' -InputDirectory $mergedParts -OutputDirectory (Join-Path $fixtureRoot 'output-wrong-repo') | Out-Null
    } catch { $failure = $_.Exception.Message }
    if (-not $failure -or -not $failure.Contains('Unexpected download URL')) {
        throw "Merge accepted assets for the wrong repository: $failure"
    }
    $signaturePath = Join-Path $mergedParts[0] 'QuotaMaestro_1.12.2_x64-setup.exe.sig'
    [IO.File]::WriteAllText($signaturePath, 'wrong signature')
    $failure = $null
    try {
        & $mergeScript -Tag v1.12.2 -InputDirectory $mergedParts -OutputDirectory (Join-Path $fixtureRoot 'output-wrong-signature') | Out-Null
    } catch { $failure = $_.Exception.Message }
    if (-not $failure -or -not $failure.Contains('Manifest signature does not match')) {
        throw "Merge accepted a signature different from the updater manifest: $failure"
    }
    Write-Output 'PASS: packaging merge, repository and signature agreement'
} finally {
    $env:CODEX_PACKAGING_TEST_MODE = $originalMode
    # Delete only this newly-created fixture under the system temp root.
    $absoluteFixture = [IO.Path]::GetFullPath($fixtureRoot)
    $tempRoot = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath([IO.Path]::GetTempPath()))
    if ([IO.Path]::GetDirectoryName($absoluteFixture) -cne $tempRoot -or
        [IO.Path]::GetFileName($absoluteFixture) -notmatch '^codex-release-test-[a-f0-9]{32}$') {
        throw 'Unexpected test fixture cleanup path'
    }
    if (Test-Path -LiteralPath $absoluteFixture) { Remove-Item -LiteralPath $absoluteFixture -Recurse -Force }
}
exit 0
