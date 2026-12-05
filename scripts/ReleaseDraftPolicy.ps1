# Shared policy for release preflight and asset uploads. Dot-source this file.
function Assert-LegacyReleaseChannel {
    param($Contract, [string]$Tag)
    if ($null -eq $Contract -or $Contract -isnot [pscustomobject]) { throw 'Release channel contract is missing or invalid.' }
    $names = @($Contract.PSObject.Properties.Name)
    if ($names.Count -ne 3 -or $names -cnotcontains 'version' -or
        $names -cnotcontains 'kind' -or $names -cnotcontains 'updaterRepository') {
        throw 'Release channel contract has missing or unexpected fields.'
    }
    if ($Contract.version -isnot [string] -or
        $Contract.version -cnotmatch '^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:-preview\.[1-9][0-9]*)?$' -or
        $Tag -cne "v$($Contract.version)") {
        throw 'Release channel contract has an invalid version or tag.'
    }
    if ($Contract.kind -isnot [string] -or $Contract.kind -cne 'legacy') {
        throw 'Only legacy publication is enabled. Migration publication requires cross-repository coordination and acceptance.'
    }
    if ($Contract.updaterRepository -isnot [string] -or $Contract.updaterRepository -cne 'SeptYagu/quota-maestro') {
        throw 'Legacy builds must retain the existing update repository.'
    }
}

# Compare the versions the clients will actually see. The caller verifies
# discovery against live manifests before accepting any of these claims.
function Assert-MigrationCutoverOrder {
    param(
        [string]$LegacyVersion,
        [string]$MigrationVersion,
        [string]$SuccessorVersion,
        [string]$SuccessorRepository
    )
    foreach ($version in @($LegacyVersion, $MigrationVersion, $SuccessorVersion)) {
        if ($version -cnotmatch '^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$') {
            throw 'The cutover check requires canonical stable release versions.'
        }
    }
    if ($SuccessorRepository -cnotmatch '^[A-Za-z0-9-]+/[A-Za-z0-9][A-Za-z0-9_.-]*$' -or
        $SuccessorRepository -iin @('SeptYagu/codex-usage-overlay', 'SeptYagu/quota-maestro')) {
        throw 'Cutover requires a distinct successor release repository.'
    }
    if ([version]$MigrationVersion -le [version]'1.11.2' -or
        [version]$LegacyVersion -gt [version]$MigrationVersion -or
        [version]$MigrationVersion -ge [version]$SuccessorVersion) {
        throw 'The migration version must exceed the original bridge and cover the legacy entry. The successor must be higher.'
    }
}

function Assert-ReleaseDraft {
    param($Release, [string]$Tag, [string]$ExpectedCommit)
    if (-not $Release -or $Release.tagName -cne $Tag -or $Release.isDraft -cne $true) {
        throw 'The matching GitHub Release must already exist as a draft.'
    }
    $target = [string]$Release.targetCommitish
    if ($target -and $target -cnotin @('main', 'refs/heads/main', $ExpectedCommit)) {
        throw 'The draft target is neither main nor the verified source commit.'
    }
}

function Get-DraftAssetsToUpload {
    param($Release, [string]$Tag, [System.IO.FileInfo[]]$Files, [string]$ExpectedCommit)
    Assert-ReleaseDraft $Release $Tag $ExpectedCommit
    if (-not $Files -or $Files.Count -lt 2) { throw 'Release assets are missing.' }
    # GitHub asset names and download URLs are case-sensitive. PowerShell's
    # default hashtable is not, and would treat FIRST.zip as first.zip even
    # though the manifest points at only one of those names.
    $existing = [Collections.Generic.Dictionary[string, object]]::new([StringComparer]::Ordinal)
    foreach ($asset in @($Release.assets)) {
        if (-not $asset.name -or $existing.ContainsKey($asset.name)) { throw 'Duplicate or unnamed remote asset.' }
        $existing[$asset.name] = $asset
    }
    $local = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($file in $Files) {
        if (-not $local.Add($file.Name)) { throw 'Duplicate local asset name.' }
        if ($existing.ContainsKey($file.Name)) {
            $digest = 'sha256:' + (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($existing[$file.Name].digest -cne $digest) {
                throw "Existing asset has a missing or different digest: $($file.Name)"
            }
        } else {
            $file
        }
    }
    foreach ($name in $existing.Keys) {
        if (-not $local.Contains($name)) { throw "Unexpected remote asset: $name" }
    }
}

function Get-GitHubReleaseDraft {
    param([string]$Repository, [string]$Tag, [string]$ExpectedCommit)
    if ($Repository -notmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$' -or $Tag -notmatch '^v\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?$') {
        throw 'Invalid repository or tag.'
    }
    $json = & gh release view $Tag --repo $Repository --json tagName,isDraft,assets,targetCommitish
    if ($LASTEXITCODE -ne 0) { throw 'Unable to read the target GitHub Release.' }
    $release = $json | ConvertFrom-Json
    Assert-ReleaseDraft $release $Tag $ExpectedCommit
    return $release
}

function Assert-ReleaseProvenance {
    param([string]$Tag, [string]$Version, [string]$Commit, $Runs)
    if ($Tag -cne "v$Version" -or $Commit -cnotmatch '^[0-9a-f]{40}$') {
        throw 'Release tag, application version, or source commit is invalid.'
    }
    $valid = @($Runs | Where-Object {
        $_.head_sha -ceq $Commit -and $_.head_branch -ceq 'main' -and
        $_.event -ceq 'push' -and $_.status -ceq 'completed' -and $_.conclusion -ceq 'success'
    })
    if ($valid.Count -eq 0) { throw 'No successful main-branch CI run matches the source commit.' }
}

function Assert-RemoteReleaseTag {
    param([string]$Repository, [string]$Tag, [string]$ExpectedCommit)
    if ($Repository -notmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$' -or
        $Tag -notmatch '^v\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?$' -or
        $ExpectedCommit -cnotmatch '^[0-9a-f]{40}$') {
        throw 'Invalid repository, tag, or expected source commit.'
    }
    $json = & gh api --method GET "repos/$Repository/git/ref/tags/$Tag"
    if ($LASTEXITCODE -ne 0) { throw 'Unable to read the remote release tag.' }
    # Preserve a one-element JSON array so a prefix match cannot pass as an exact ref.
    $parsed = ($json -join "`n") | ConvertFrom-Json -NoEnumerate
    if ($parsed -is [Array] -or $parsed.ref -cne "refs/tags/$Tag") {
        throw 'GitHub did not return the exact release tag.'
    }
    $object = $parsed.object
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    for ($depth = 0; $depth -lt 8; $depth++) {
        if (-not $object -or $object.sha -cnotmatch '^[0-9a-f]{40}$') { throw 'Invalid remote tag object.' }
        if ($object.type -ceq 'commit') {
            if ($object.sha -cne $ExpectedCommit) { throw 'Remote release tag no longer points to the verified source commit.' }
            return
        }
        if ($object.type -cne 'tag' -or -not $seen.Add([string]$object.sha)) { throw 'Invalid annotated tag chain.' }
        $json = & gh api --method GET "repos/$Repository/git/tags/$($object.sha)"
        if ($LASTEXITCODE -ne 0) { throw 'Unable to resolve an annotated release tag.' }
        $object = ($json | ConvertFrom-Json).object
    }
    throw 'Annotated tag chain exceeds the supported depth.'
}

function Get-ReleaseSourceCommit {
    param([string]$Repository, [string]$Tag)
    if ($Repository -notmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$' -or $Tag -notmatch '^v\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?$') {
        throw 'Invalid repository or tag.'
    }
    $commit = (& git rev-parse "refs/tags/$Tag^{commit}").Trim().ToLowerInvariant()
    if ($LASTEXITCODE -ne 0 -or $commit -cnotmatch '^[0-9a-f]{40}$') { throw 'Could not resolve release tag to a commit.' }
    $head = (& git rev-parse 'HEAD^{commit}').Trim().ToLowerInvariant()
    if ($LASTEXITCODE -ne 0 -or $head -cne $commit) { throw 'Checked-out source differs from the release tag.' }
    Assert-RemoteReleaseTag -Repository $Repository -Tag $Tag -ExpectedCommit $commit
    $version = (Get-Content -LiteralPath 'src-tauri/tauri.conf.json' -Raw | ConvertFrom-Json).version
    $json = & gh api --method GET "repos/$Repository/actions/workflows/ci.yml/runs" -f "head_sha=$commit" -f 'per_page=100'
    if ($LASTEXITCODE -ne 0) { throw 'Unable to check source CI provenance.' }
    $result = $json | ConvertFrom-Json
    Assert-ReleaseProvenance -Tag $Tag -Version $version -Commit $commit -Runs $result.workflow_runs
    return $commit
}
