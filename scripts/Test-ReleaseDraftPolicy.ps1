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
    $channel = [pscustomobject]@{ version = '1.2.3'; kind = 'legacy'; updaterRepository = 'SeptYagu/quota-maestro' }
    Assert-LegacyReleaseChannel $channel 'v1.2.3'
    Must-Fail { Assert-LegacyReleaseChannel $channel 'v1.2.4' } 'a channel version mismatch'
    $channel.version = '01.2.3'
    Must-Fail { Assert-LegacyReleaseChannel $channel 'v01.2.3' } 'a noncanonical version'
    $channel.version = '1.2.3'
    $channel.updaterRepository = 'ExampleOwner/other'
    Must-Fail { Assert-LegacyReleaseChannel $channel 'v1.2.3' } 'a legacy release targeting another channel'
    $channel.kind = 'migration'
    Must-Fail { Assert-LegacyReleaseChannel $channel 'v1.2.3' } 'a migration release without the cross-repository gate'
    $channel.kind = 'legacy'
    $channel.updaterRepository = 'SeptYagu/quota-maestro'
    $channel | Add-Member -NotePropertyName extra -NotePropertyValue $true
    Must-Fail { Assert-LegacyReleaseChannel $channel 'v1.2.3' } 'an unexpected channel contract field'
    $currentVersion = (Get-Content -LiteralPath 'src-tauri/tauri.conf.json' -Raw | ConvertFrom-Json).version
    $currentContract = Get-Content -LiteralPath 'release-channel.json' -Raw | ConvertFrom-Json
    Assert-LegacyReleaseChannel $currentContract "v$currentVersion"
    Assert-MigrationCutoverOrder '1.12.1' '1.13.0' '1.13.1' 'example/new-releases'
    Assert-MigrationCutoverOrder '1.13.0' '1.13.0' '1.13.1' 'example/new-releases'
    Must-Fail { Assert-MigrationCutoverOrder '1.12.1' '1.13.0' '1.13.1' 'septyagu/QUOTA-MAESTRO' } 'a successor in the original discovery channel'
    Must-Fail { Assert-MigrationCutoverOrder '1.11.1' '1.11.2' '1.11.3' 'example/new-releases' } 'a migration version equal to the original bridge'
    Must-Fail { Assert-MigrationCutoverOrder '1.13.1' '1.13.0' '1.13.2' 'example/new-releases' } 'a legacy entry beyond the migration version'
    Must-Fail { Assert-MigrationCutoverOrder '1.12.1' '1.13.0' '1.13.0' 'example/new-releases' } 'a non-increasing successor version'
    Must-Fail { Assert-MigrationCutoverOrder '1.12.1' '1.13.0' '1.13.1-preview.1' 'example/new-releases' } 'a prerelease successor'
    if (@(Get-DraftAssetsToUpload $release 'v1.2.3' $files).Count -ne 2) { throw 'Empty draft must require both files.' }
    $release.assets = @([pscustomobject]@{ name = 'first.zip'; digest = $digest })
    $pending = @(Get-DraftAssetsToUpload $release 'v1.2.3' $files)
    if ($pending.Count -ne 1 -or $pending[0].Name -cne 'latest.json') { throw 'Matching asset must be reused.' }
    $release.assets[0].digest = 'sha256:' + ('0' * 64)
    Must-Fail { Get-DraftAssetsToUpload $release 'v1.2.3' $files } 'a different digest'
    $release.assets[0].digest = $null
    Must-Fail { Get-DraftAssetsToUpload $release 'v1.2.3' $files } 'a missing digest'
    $release.assets = @([pscustomobject]@{ name = 'FIRST.zip'; digest = $digest })
    Must-Fail { Get-DraftAssetsToUpload $release 'v1.2.3' $files } 'an asset whose name differs only by case'
    $release.assets = @([pscustomobject]@{ name = 'first.zip'; digest = $digest },
                        [pscustomobject]@{ name = 'FIRST.zip'; digest = $digest })
    Must-Fail { Get-DraftAssetsToUpload $release 'v1.2.3' $files } 'a case-variant extra asset'
    $release.assets = @([pscustomobject]@{ name = 'unexpected'; digest = $digest })
    Must-Fail { Get-DraftAssetsToUpload $release 'v1.2.3' $files } 'an unexpected asset'
    $release.assets = @()
    $release.isDraft = $false
    Must-Fail { Get-DraftAssetsToUpload $release 'v1.2.3' $files } 'a published release'
    $release.isDraft = $true
    Must-Fail { Get-DraftAssetsToUpload $release 'v9.9.9' $files } 'a different tag'
    Must-Fail { Get-DraftAssetsToUpload $null 'v1.2.3' $files } 'a missing release'
    $commit = 'a' * 40
    $run = [pscustomobject]@{ head_sha = $commit; head_branch = 'main'; event = 'push'; status = 'completed'; conclusion = 'success' }
    Assert-ReleaseProvenance 'v1.2.3' '1.2.3' $commit @($run)
    Must-Fail { Assert-ReleaseProvenance 'v1.2.4' '1.2.3' $commit @($run) } 'a tag/version mismatch'
    Must-Fail { Assert-ReleaseProvenance 'v1.2.3' '1.2.3' ('b' * 40) @($run) } 'another source commit'
    $run.conclusion = 'failure'
    Must-Fail { Assert-ReleaseProvenance 'v1.2.3' '1.2.3' $commit @($run) } 'failed CI'
    $run.conclusion = 'success'; $run.event = 'pull_request'
    Must-Fail { Assert-ReleaseProvenance 'v1.2.3' '1.2.3' $commit @($run) } 'PR-only CI'
    $run.event = 'push'; $run.head_branch = 'other'
    Must-Fail { Assert-ReleaseProvenance 'v1.2.3' '1.2.3' $commit @($run) } 'another branch'

    # Exercise the upload script with a fake GitHub CLI, without network access.
    $global:releaseFixture = [pscustomobject]@{ tagName = 'v1.2.3'; isDraft = $true; assets = @() }
    $global:releaseUploadCalls = 0
    $global:fixtureCommit = 'a' * 40
    $global:fixtureHead = $global:fixtureCommit
    $global:remoteObject = @{ type = 'commit'; sha = $global:fixtureCommit }
    $global:tagObjects = @{}
    $global:remoteRefOverride = $null
    $global:switchAfterUpload = 0
    function git {
        if ($args[0] -cne 'rev-parse') { throw 'Unexpected git command.' }
        $global:LASTEXITCODE = 0
        if ($args[1] -ceq 'HEAD^{commit}') { return $global:fixtureHead }
        return $global:fixtureCommit
    }
    function gh {
        if ($args[0] -ceq 'api') {
            $endpoint = [string]$args[3]
            if ($endpoint -cmatch '/git/ref/tags/') {
                $global:LASTEXITCODE = 0
                if ($null -ne $global:remoteRefOverride) { return $global:remoteRefOverride }
                $ref = $endpoint.Substring($endpoint.IndexOf('/git/ref/', [StringComparison]::Ordinal) + 9)
                return (@{ ref = "refs/$ref"; object = $global:remoteObject } | ConvertTo-Json -Depth 5 -Compress)
            }
            if ($endpoint -cmatch '/git/tags/([0-9a-f]{40})$') {
                $global:LASTEXITCODE = 0
                return ($global:tagObjects[$Matches[1]] | ConvertTo-Json -Depth 5 -Compress)
            }
            if ($args -cnotcontains "head_sha=$global:fixtureCommit") { throw 'CI query did not bind the commit.' }
            $global:LASTEXITCODE = 0
            return (@{ workflow_runs = @(@{ head_sha = $global:fixtureCommit; head_branch = 'main'; event = 'push'; status = 'completed'; conclusion = 'success' }) } | ConvertTo-Json -Depth 5 -Compress)
        }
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
            if ($global:switchAfterUpload -eq $global:releaseUploadCalls) {
                $global:remoteObject = @{ type = 'commit'; sha = ('b' * 40) }
            }
            $global:LASTEXITCODE = 0
            return
        }
        throw 'Unexpected gh operation.'
    }
    $version = (Get-Content -LiteralPath 'src-tauri/tauri.conf.json' -Raw | ConvertFrom-Json).version
    $resolved = Get-ReleaseSourceCommit -Repository 'test/repo' -Tag "v$version"
    if ($resolved -cne $global:fixtureCommit) { throw 'Preflight did not return the verified commit.' }
    $global:fixtureHead = 'b' * 40
    Must-Fail { Get-ReleaseSourceCommit -Repository 'test/repo' -Tag "v$version" } 'a checkout different from the tag'
    $global:fixtureHead = $global:fixtureCommit
    $global:releaseFixture | Add-Member -NotePropertyName targetCommitish -NotePropertyValue $global:fixtureCommit
    $null = Get-GitHubReleaseDraft 'test/repo' 'v1.2.3' $global:fixtureCommit
    $global:releaseFixture.targetCommitish = 'other-branch'
    Must-Fail { Get-GitHubReleaseDraft 'test/repo' 'v1.2.3' $global:fixtureCommit } 'a different draft target'
    $global:releaseFixture.targetCommitish = 'main'

    $nearby = @{ ref = 'refs/tags/v1.2.3-preview.1'; object = $global:remoteObject }
    $global:remoteRefOverride = ConvertTo-Json -InputObject @($nearby) -Depth 5 -Compress
    Must-Fail { Assert-RemoteReleaseTag 'test/repo' 'v1.2.3' $global:fixtureCommit } 'a one-element prefix-match array pointing to the expected commit'
    $global:remoteRefOverride = ConvertTo-Json -InputObject $nearby -Depth 5 -Compress
    Must-Fail { Assert-RemoteReleaseTag 'test/repo' 'v1.2.3' $global:fixtureCommit } 'a different ref on the expected commit'
    $global:remoteRefOverride = $null
    Must-Fail { Assert-RemoteReleaseTag 'test/repo' 'v1.2.3+build' $global:fixtureCommit } 'a tag rejected by the packaging script'
    Assert-RemoteReleaseTag 'test/repo' 'v1.2.3' $global:fixtureCommit
    $global:remoteObject = @{ type = 'commit'; sha = ('b' * 40) }
    Must-Fail { Assert-RemoteReleaseTag 'test/repo' 'v1.2.3' $global:fixtureCommit } 'a moved remote tag'
    Must-Fail { & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot -ExpectedCommit $global:fixtureCommit } 'a moved tag before upload'
    if ($global:releaseUploadCalls -ne 0) { throw 'An asset was uploaded for a moved tag.' }
    $annotated = 'c' * 40
    $global:remoteObject = @{ type = 'tag'; sha = $annotated }
    $global:tagObjects[$annotated] = @{ object = @{ type = 'commit'; sha = $global:fixtureCommit } }
    Assert-RemoteReleaseTag 'test/repo' 'v1.2.3' $global:fixtureCommit
    $global:tagObjects[$annotated] = @{ object = @{ type = 'tag'; sha = $annotated } }
    Must-Fail { Assert-RemoteReleaseTag 'test/repo' 'v1.2.3' $global:fixtureCommit } 'a cyclic annotated tag'
    $global:remoteObject = @{ type = 'commit'; sha = $global:fixtureCommit }
    & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot -ExpectedCommit $global:fixtureCommit | Out-Null
    if ($global:releaseUploadCalls -ne 2) { throw 'Expected two asset uploads.' }
    & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot -ExpectedCommit $global:fixtureCommit | Out-Null
    if ($global:releaseUploadCalls -ne 2) { throw 'Identical rerun re-uploaded assets.' }
    $global:releaseFixture.assets[0].digest = 'sha256:' + ('0' * 64)
    Must-Fail { & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot -ExpectedCommit $global:fixtureCommit } 'a conflicting upload'
    if ($global:releaseUploadCalls -ne 2) { throw 'Conflicting upload was attempted.' }
    $global:releaseFixture.isDraft = $false
    Must-Fail { & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot -ExpectedCommit $global:fixtureCommit } 'a published upload'
    if ($global:releaseUploadCalls -ne 2) { throw 'Published release upload was attempted.' }
    $global:releaseFixture.isDraft = $true
    $global:releaseFixture.assets = @()
    $global:releaseUploadCalls = 0
    $global:switchAfterUpload = 1
    Must-Fail { & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot -ExpectedCommit $global:fixtureCommit } 'a tag moved during upload'
    if ($global:releaseUploadCalls -ne 1 -or -not $global:releaseFixture.isDraft) { throw 'Moved tag did not stop the partial draft upload.' }
    $global:releaseFixture.assets = @()
    $global:releaseUploadCalls = 0
    $global:remoteObject = @{ type = 'commit'; sha = $global:fixtureCommit }
    $global:switchAfterUpload = 2
    Must-Fail { & (Join-Path $PSScriptRoot 'Upload-ReleaseDraft.ps1') -Repository 'test/repo' -Tag 'v1.2.3' -AssetDirectory $testRoot -ExpectedCommit $global:fixtureCommit } 'a tag moved after the last upload'
    if ($global:releaseUploadCalls -ne 2 -or -not $global:releaseFixture.isDraft) { throw 'Final tag change was not detected.' }
    Write-Output 'PASS: draft, remote tag, CI provenance, digest and upload policy'
} finally {
    $absolute = [IO.Path]::GetFullPath($testRoot)
    $tempPrefix = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\') + '\'
    if (-not $absolute.StartsWith($tempPrefix, [StringComparison]::OrdinalIgnoreCase) -or
        [IO.Path]::GetFileName($absolute) -notmatch '^quota-release-policy-[a-f0-9]{32}$') { throw 'Unexpected test fixture path.' }
    if (Test-Path -LiteralPath $absolute) { Remove-Item -LiteralPath $absolute -Recurse -Force }
}
