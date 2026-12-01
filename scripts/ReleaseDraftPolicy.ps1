# Shared policy for release preflight and asset uploads. Dot-source this file.
function Assert-ReleaseDraft {
    param($Release, [string]$Tag)
    if (-not $Release -or $Release.tagName -cne $Tag -or $Release.isDraft -cne $true) {
        throw 'The matching GitHub Release must already exist as a draft.'
    }
}

function Get-DraftAssetsToUpload {
    param($Release, [string]$Tag, [System.IO.FileInfo[]]$Files)
    Assert-ReleaseDraft $Release $Tag
    if (-not $Files -or $Files.Count -lt 2) { throw 'Release assets are missing.' }
    $existing = @{}
    foreach ($asset in @($Release.assets)) {
        if (-not $asset.name -or $existing.ContainsKey($asset.name)) { throw 'Duplicate or unnamed remote asset.' }
        $existing[$asset.name] = $asset
    }
    $local = @{}
    foreach ($file in $Files) {
        if ($local.ContainsKey($file.Name)) { throw 'Duplicate local asset name.' }
        $local[$file.Name] = $true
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
        if (-not $local.ContainsKey($name)) { throw "Unexpected remote asset: $name" }
    }
}

function Get-GitHubReleaseDraft {
    param([string]$Repository, [string]$Tag)
    if ($Repository -notmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$' -or $Tag -notmatch '^v[0-9A-Za-z][0-9A-Za-z.+-]*$') {
        throw 'Invalid repository or tag.'
    }
    $json = & gh release view $Tag --repo $Repository --json tagName,isDraft,assets
    if ($LASTEXITCODE -ne 0) { throw 'Unable to read the target GitHub Release.' }
    $release = $json | ConvertFrom-Json
    Assert-ReleaseDraft $release $Tag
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

function Get-ReleaseSourceCommit {
    param([string]$Repository, [string]$Tag)
    if ($Repository -notmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$' -or $Tag -notmatch '^v[0-9A-Za-z][0-9A-Za-z.+-]*$') {
        throw 'Invalid repository or tag.'
    }
    $commit = (& git rev-parse "refs/tags/$Tag^{commit}").Trim().ToLowerInvariant()
    if ($LASTEXITCODE -ne 0 -or $commit -cnotmatch '^[0-9a-f]{40}$') { throw 'Could not resolve release tag to a commit.' }
    $head = (& git rev-parse 'HEAD^{commit}').Trim().ToLowerInvariant()
    if ($LASTEXITCODE -ne 0 -or $head -cne $commit) { throw 'Checked-out source differs from the release tag.' }
    $version = (Get-Content -LiteralPath 'src-tauri/tauri.conf.json' -Raw | ConvertFrom-Json).version
    $json = & gh api --method GET "repos/$Repository/actions/workflows/ci.yml/runs" -f "head_sha=$commit" -f 'per_page=100'
    if ($LASTEXITCODE -ne 0) { throw 'Unable to check source CI provenance.' }
    $result = $json | ConvertFrom-Json
    Assert-ReleaseProvenance -Tag $Tag -Version $version -Commit $commit -Runs $result.workflow_runs
    return $commit
}
