# Local package contract shared by the builders, merge and upload steps.
function Get-TauriAssetNames([string]$Version, [string]$Arch) {
    "QuotaMaestro_${Version}_${Arch}-setup.exe"
    "QuotaMaestro_${Version}_${Arch}_en-US.msi"
    "QuotaMaestro-v$Version-Windows-$Arch.zip"
}

function Get-CompanionMetadata {
    $path = Join-Path $PSScriptRoot '../integrations/dsh-bridge/package.json'
    $metadata = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
    if ($metadata.name -cne 'dsh-codex-usage-overlay-bridge' -or $metadata.version -notmatch '^\d+\.\d+\.\d+$') {
        throw 'Unexpected DSH companion package identity.'
    }
    $metadata
}

function Get-VerifiedReleaseFiles([string]$Directory, [string]$Tag) {
    if ($Tag -cnotmatch '^v\d+\.\d+\.\d+(?:-preview\.[1-9][0-9]*)?$') { throw 'Invalid release tag.' }
    $packages = foreach ($arch in 'x64', 'arm64') { Get-TauriAssetNames $Tag.Substring(1) $arch }
    $metadata = Get-CompanionMetadata
    $payloads = $packages + "$($metadata.name)-$($metadata.version).tgz"
    $signatures = foreach ($name in $packages) { "$name.sig" }
    $expected = $payloads + $signatures + @('latest.json', 'SHA256SUMS.txt')
    $files = @(Get-ChildItem -LiteralPath $Directory -File -Force)
    foreach ($name in $expected) {
        if ($files.Name -cnotcontains $name) { throw "Missing release asset: $name" }
    }
    foreach ($file in $files) {
        if ($expected -cnotcontains $file.Name) { throw "Unexpected local release asset: $($file.Name)" }
    }
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($line in Get-Content -LiteralPath (Join-Path $Directory 'SHA256SUMS.txt')) {
        if ($line -cnotmatch '^([0-9a-f]{64})  (\S+)$') { throw "Malformed checksum line: $line" }
        $hash, $name = $Matches[1], $Matches[2]
        if ($payloads -cnotcontains $name -or -not $seen.Add($name)) { throw "Unexpected or duplicate checksum: $name" }
        $actual = (Get-FileHash -LiteralPath (Join-Path $Directory $name) -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -cne $hash) { throw "Checksum mismatch: $name" }
    }
    foreach ($name in $payloads) {
        if (-not $seen.Contains($name)) { throw "No checksum for $name" }
    }
    $files
}
