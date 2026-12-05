[CmdletBinding(DefaultParameterSetName = 'Legacy')]
param(
    [Parameter(Mandatory)][ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+$')][string]$ExpectedVersion,
    [Parameter(Mandatory, ParameterSetName = 'Cutover')][string]$MigrationVersion,
    [Parameter(Mandatory, ParameterSetName = 'Cutover')][string]$SuccessorRepository,
    [Parameter(Mandatory, ParameterSetName = 'Cutover')][string]$SuccessorVersion,
    [string]$Cargo = 'cargo'
)

# This is a read-only observation of the fixed v1.11.1 and v1.11.3 endpoints. The requests
# are separate and do not lock publication; repeat immediately before and after
# a coordinated cutover. This does not verify signatures or install packages.
$ErrorActionPreference = 'Stop'
$apiHeaders = @{ Accept = 'application/vnd.github+json' }
$agent = 'QuotaMaestro-LegacyDiscovery-Check'
$manifestPath = Join-Path (Split-Path -Parent $PSScriptRoot) 'src-tauri/Cargo.toml'

if ($PSCmdlet.ParameterSetName -eq 'Cutover') {
    . (Join-Path $PSScriptRoot 'ReleaseDraftPolicy.ps1')
    Assert-MigrationCutoverOrder -LegacyVersion $ExpectedVersion -MigrationVersion $MigrationVersion `
        -SuccessorVersion $SuccessorVersion -SuccessorRepository $SuccessorRepository
    $source = Split-Path -Parent $PSScriptRoot
    $configPath = Join-Path $source 'src-tauri/tauri.conf.json'
    $config = Get-Content -LiteralPath $configPath -Raw | ConvertFrom-Json
    $contract = Get-Content -LiteralPath (Join-Path $source 'release-channel.json') -Raw | ConvertFrom-Json
    if ($config.version -cne $MigrationVersion -or $contract.version -cne $MigrationVersion -or
        $contract.kind -cne 'migration' -or $contract.updaterRepository -cne $SuccessorRepository) {
        throw 'The checkout must contain the migration app and declare this exact successor repository.'
    }
}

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
if ($PSCmdlet.ParameterSetName -eq 'Cutover') {
    Test-RepositoryDiscovery $SuccessorRepository $SuccessorVersion
    $scratch = Join-Path ([IO.Path]::GetTempPath()) ('quota-successor-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $scratch | Out-Null
    & gh release download "v$SuccessorVersion" --repo $SuccessorRepository --dir $scratch
    if ($LASTEXITCODE -ne 0) { throw 'Could not download the public successor assets.' }
    & $Cargo run --quiet --manifest-path $manifestPath --locked -p release-verifier -- --check-successor $configPath $scratch $SuccessorRepository "v$SuccessorVersion"
    if ($LASTEXITCODE -ne 0) { throw 'Successor packages did not verify with the migration app key.' }
    Write-Output "Verified successor samples retained at $scratch"
}
