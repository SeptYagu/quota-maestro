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
