param(
    [Parameter(Mandatory)][string]$Repository,
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string]$AssetDirectory,
    [Parameter(Mandatory)][string]$ExpectedCommit
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'ReleaseAssets.ps1')
. (Join-Path $PSScriptRoot 'ReleaseDraftPolicy.ps1')
$files = @(Get-VerifiedReleaseFiles $AssetDirectory $Tag)
Assert-RemoteReleaseTag -Repository $Repository -Tag $Tag -ExpectedCommit $ExpectedCommit
$release = Get-GitHubReleaseDraft -Repository $Repository -Tag $Tag -ExpectedCommit $ExpectedCommit
$pending = @(Get-DraftAssetsToUpload -Release $release -Tag $Tag -Files $files -ExpectedCommit $ExpectedCommit)
foreach ($file in $pending) {
    # Fail closed if the draft has changed or a concurrent uploader added a
    # conflicting asset. GitHub rejects duplicate names without --clobber.
    Assert-RemoteReleaseTag -Repository $Repository -Tag $Tag -ExpectedCommit $ExpectedCommit
    $release = Get-GitHubReleaseDraft -Repository $Repository -Tag $Tag -ExpectedCommit $ExpectedCommit
    $remaining = @(Get-DraftAssetsToUpload -Release $release -Tag $Tag -Files $files -ExpectedCommit $ExpectedCommit)
    if ($remaining.Name -cnotcontains $file.Name) { continue }
    & gh release upload $Tag $file.FullName --repo $Repository
    if ($LASTEXITCODE -ne 0) { throw "Could not upload $($file.Name); draft was not published." }
}
Assert-RemoteReleaseTag -Repository $Repository -Tag $Tag -ExpectedCommit $ExpectedCommit
$release = Get-GitHubReleaseDraft -Repository $Repository -Tag $Tag -ExpectedCommit $ExpectedCommit
if (@(Get-DraftAssetsToUpload -Release $release -Tag $Tag -Files $files -ExpectedCommit $ExpectedCommit).Count -ne 0) {
    throw 'The draft asset set is incomplete.'
}
Write-Output 'Draft assets uploaded and SHA-256 digests verified; publication remains separate.'
