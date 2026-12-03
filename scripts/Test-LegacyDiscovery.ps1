[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+$')][string]$ExpectedVersion,
    [string]$Cargo = 'cargo'
)

# This is a read-only observation of the fixed v1.11.3 endpoints. The requests
# are separate and do not lock publication; repeat immediately before and after
# a coordinated cutover. This does not verify signatures or install packages.
$ErrorActionPreference = 'Stop'
$apiHeaders = @{ Accept = 'application/vnd.github+json' }
$agent = 'QuotaMaestro-LegacyDiscovery-Check'
$stableRelease = Invoke-RestMethod -Uri 'https://api.github.com/repos/SeptYagu/quota-maestro/releases/latest' -Headers $apiHeaders -UserAgent $agent -TimeoutSec 20
$stableManifest = Invoke-RestMethod -Uri 'https://github.com/SeptYagu/quota-maestro/releases/latest/download/latest.json' -UserAgent $agent -TimeoutSec 20
$previewResponse = Invoke-RestMethod -Uri 'https://api.github.com/repos/SeptYagu/quota-maestro/releases?per_page=30' -Headers $apiHeaders -UserAgent $agent -TimeoutSec 20
$expectedTag = "v$ExpectedVersion"
$previewManifest = Invoke-RestMethod -Uri "https://github.com/SeptYagu/quota-maestro/releases/download/$expectedTag/latest.json" -UserAgent $agent -TimeoutSec 20
$previewReleases = @(
    foreach ($release in $previewResponse) {
        $assets = @(
            foreach ($asset in $release.assets) {
                [ordered]@{ name = $asset.name; browser_download_url = $asset.browser_download_url }
            }
        )
        [ordered]@{ tag_name = $release.tag_name; draft = $release.draft; prerelease = $release.prerelease; assets = $assets }
    }
)
$snapshot = [ordered]@{
    stable_release = [ordered]@{ tag_name = $stableRelease.tag_name; draft = $stableRelease.draft; prerelease = $stableRelease.prerelease }
    stable_manifest = $stableManifest
    preview_releases = $previewReleases
    preview_manifest = $previewManifest
}
$manifestPath = Join-Path (Split-Path -Parent $PSScriptRoot) 'src-tauri/Cargo.toml'
$snapshot | ConvertTo-Json -Depth 100 -Compress | & $Cargo run --quiet --manifest-path $manifestPath --locked -p release-verifier -- --check-legacy-discovery $ExpectedVersion
if ($LASTEXITCODE -ne 0) { throw 'Legacy discovery did not select the expected release.' }
