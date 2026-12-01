$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'ReleaseDraftPolicy.ps1')
$testRoot = Join-Path ([IO.Path]::GetTempPath()) ('quota-release-policy-' + [Guid]::NewGuid().ToString('N'))
try {
    New-Item -ItemType Directory -Path $testRoot | Out-Null
    [IO.File]::WriteAllText((Join-Path $testRoot 'first.zip'), 'first')
    [IO.File]::WriteAllText((Join-Path $testRoot 'latest.json'), 'manifest')
    $files = @(Get-ChildItem -LiteralPath $testRoot -File)
    $first = $files | Where-Object Name -eq 'first.zip'
    $digest = 'sha256:' + (Get-FileHash -LiteralPath $first.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    $release = [pscustomobject]@{ tagName = 'v1.2.3'; isDraft = $true; assets = @() }
    function Must-Fail([scriptblock]$Block, [string]$Case) {
        $failed = $false
        try { & $Block | Out-Null } catch { $failed = $true }
        if (-not $failed) { throw "Policy accepted $Case" }
    }
    if (@(Get-DraftAssetsToUpload $release 'v1.2.3' $files).Count -ne 2) { throw 'Empty draft must require both files.' }
    $release.assets = @([pscustomobject]@{ name = 'first.zip'; digest = $digest })
    $pending = @(Get-DraftAssetsToUpload $release 'v1.2.3' $files)
    if ($pending.Count -ne 1 -or $pending[0].Name -cne 'latest.json') { throw 'Matching asset must be reused.' }
    $release.assets[0].digest = 'sha256:' + ('0' * 64)
    Must-Fail { Get-DraftAssetsToUpload $release 'v1.2.3' $files } 'a different digest'
    $release.assets[0].digest = $null
    Must-Fail { Get-DraftAssetsToUpload $release 'v1.2.3' $files } 'a missing digest'
    $release.assets = @([pscustomobject]@{ name = 'unexpected'; digest = $digest })
    Must-Fail { Get-DraftAssetsToUpload $release 'v1.2.3' $files } 'an unexpected asset'
    $release.assets = @()
    $release.isDraft = $false
    Must-Fail { Get-DraftAssetsToUpload $release 'v1.2.3' $files } 'a published release'
    $release.isDraft = $true
    Must-Fail { Get-DraftAssetsToUpload $release 'v9.9.9' $files } 'a different tag'
    Must-Fail { Get-DraftAssetsToUpload $null 'v1.2.3' $files } 'a missing release'
    # Exercise the upload script with a fake GitHub CLI, without network access.
    $global:releaseFixture = [pscustomobject]@{ tagName = 'v1.2.3'; isDraft = $true; assets = @() }
    $global:releaseUploadCalls = 0
    function gh {
        if ($args[0] -cne 'release') { throw 'Unexpected gh command.' }
        if ($args[1] -ceq 'view') {
            $global:LASTEXITCODE = 0
            return ($global:releaseFixture | ConvertTo-Json -Depth 5 -Compress)
        }
        if ($args[1] -ceq 'upload') {
            if ($args -ccontains '--clobber') { throw 'Upload must not clobber assets.' }
            $path = $args[3]
            $hash = 'sha256:' + (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
            $global:releaseFixture.assets += [pscustomobject]@{ name = [IO.Path]::GetFileName($path); digest = $hash }
            $global:releaseUploadCalls++
            $global:LASTEXITCODE = 0
            return
        }
        throw 'Unexpected gh operation.'
    }
    & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot | Out-Null
    if ($global:releaseUploadCalls -ne 2) { throw 'Expected two asset uploads.' }
    & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot | Out-Null
    if ($global:releaseUploadCalls -ne 2) { throw 'Identical rerun re-uploaded assets.' }
    $global:releaseFixture.assets[0].digest = 'sha256:' + ('0' * 64)
    Must-Fail { & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot } 'a conflicting upload'
    if ($global:releaseUploadCalls -ne 2) { throw 'Conflicting upload was attempted.' }
    $global:releaseFixture.isDraft = $false
    Must-Fail { & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot } 'a published upload'
    if ($global:releaseUploadCalls -ne 2) { throw 'Published release upload was attempted.' }
    Write-Output 'PASS: draft, tag, digest, incomplete, conflicting and published upload policy'
} finally {
    $absolute = [IO.Path]::GetFullPath($testRoot)
    $tempPrefix = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\') + '\'
    if (-not $absolute.StartsWith($tempPrefix, [StringComparison]::OrdinalIgnoreCase) -or
        [IO.Path]::GetFileName($absolute) -notmatch '^quota-release-policy-[a-f0-9]{32}$') { throw 'Unexpected test fixture path.' }
    if (Test-Path -LiteralPath $absolute) { Remove-Item -LiteralPath $absolute -Recurse -Force }
}
