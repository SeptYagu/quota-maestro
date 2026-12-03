[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+$')][string]$ExpectedVersion,
    [string]$Cargo = 'cargo'
)

# This is a read-only observation of the fixed v1.11.1 and v1.11.3 endpoints. The requests
# are separate and do not lock publication; repeat immediately before and after
# a coordinated cutover. This does not verify signatures or install packages.
$ErrorActionPreference = 'Stop'
$apiHeaders = @{ Accept = 'application/vnd.github+json' }
$agent = 'QuotaMaestro-LegacyDiscovery-Check'
$manifestPath = Join-Path (Split-Path -Parent $PSScriptRoot) 'src-tauri/Cargo.toml'

function Test-RepositoryDiscovery([string]$Repository, [string]$Version) {
    $api = "https://api.github.com/repos/$Repository/releases"
    $downloads = "https://github.com/$Repository/releases"
    $stableRelease = Invoke-RestMethod -Uri "$api/latest" -Headers $apiHeaders -UserAgent $agent -TimeoutSec 20
    $stableManifest = Invoke-RestMethod -Uri "$downloads/latest/download/latest.json" -UserAgent $agent -TimeoutSec 20
    $previewResponse = Invoke-RestMethod -Uri "${api}?per_page=30" -Headers $apiHeaders -UserAgent $agent -TimeoutSec 20
    $previewManifest = Invoke-RestMethod -Uri "$downloads/download/v$Version/latest.json" -UserAgent $agent -TimeoutSec 20
    $snapshot = @{
        stable_release = $stableRelease
        stable_manifest = $stableManifest
        preview_releases = @($previewResponse)
        preview_manifest = $previewManifest
    }
    $snapshot | ConvertTo-Json -Depth 20 -Compress |
        & $Cargo run --quiet --manifest-path $manifestPath --locked -p release-verifier -- --check-legacy-discovery $Version $Repository
    if ($LASTEXITCODE -ne 0) { throw "Discovery check failed for $Repository (expected v$Version)." }
}

Test-RepositoryDiscovery 'SeptYagu/codex-usage-overlay' '1.11.2'
Test-RepositoryDiscovery 'SeptYagu/quota-maestro' $ExpectedVersion
