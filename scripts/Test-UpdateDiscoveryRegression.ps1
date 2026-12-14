#requires -Version 7.0
# Exercise the real selection logic without depending on live GitHub releases.
$ErrorActionPreference = 'Stop'
$discovery = Join-Path $PSScriptRoot 'Test-UpdateDiscovery.ps1'
$cargoPath = (Get-Command cargo -CommandType Application).Source
$apiBase = 'https://api.github.com/repos/SeptYagu/quota-maestro/releases'
$releaseBase = 'https://github.com/SeptYagu/quota-maestro/releases'
$verified = [Collections.Generic.List[string]]::new()
$split = $true
$stale = $false
$badSignature = $false

function New-ReleaseFixture([string]$Tag) {
    @{
        tag_name = $Tag
        prerelease = $Tag.Contains('-')
        assets = @(@{ name = 'latest.json'; browser_download_url = "$releaseBase/download/$Tag/latest.json" })
    }
}

function Invoke-WebRequest($Uri, $OutFile, $UserAgent, $TimeoutSec) {
    $current = New-ReleaseFixture 'v1.12.5'
    $body = switch -Exact ($Uri) {
        "$apiBase/latest" { ConvertTo-Json -Depth 5 -InputObject $current }
        "${apiBase}?per_page=30" {
            $list = @($current)
            if ($split) { $list += New-ReleaseFixture 'v1.12.6-preview.2' }
            ConvertTo-Json -Depth 5 -InputObject $list
        }
        "$releaseBase/latest/download/latest.json" { if ($stale) { 'outdated' } else { 'v1.12.5' } }
        default {
            if (-not $Uri.StartsWith("$releaseBase/download/")) { throw "Unexpected request $Uri" }
            $Uri.Split('/')[-2]
        }
    }
    Set-Content -LiteralPath $OutFile -Value $body
}

function cargo {
    # Rust tests cover cryptographic validation. Check the script hands over every file.
    if ($args -contains '--verify-published') {
        $tag = $args[-1]
        $files = @(Get-ChildItem -LiteralPath $args[-3] -File)
        if ($args[-2] -cne 'SeptYagu/quota-maestro' -or $files.Count -ne 13 -or
            @($files | Where-Object Extension -eq '.sig').Count -ne 6) { throw 'Incomplete download' }
        foreach ($file in $files) {
            if ((Get-Content -LiteralPath $file.FullName -Raw).Trim() -cne $tag) { throw 'Mixed releases' }
        }
        $verified.Add($tag)
        $global:LASTEXITCODE = [int]$badSignature
    } else {
        & $cargoPath @args
    }
}

function Assert-DiscoveryFailure([scriptblock]$Command, [string]$Message) {
    try { & $Command | Out-Null } catch {
        if ($_.Exception.Message.Contains($Message)) { return }
        throw
    }
    throw "Expected failure containing '$Message'"
}

& $discovery -ExpectedStableVersion 1.12.5 -ExpectedPreviewVersion 1.12.6-preview.2 -PublishedTag v1.12.6-preview.2
if (($verified -join ',') -cne 'v1.12.5,v1.12.6-preview.2') { throw 'Split targets were not verified independently' }
Assert-DiscoveryFailure { & $discovery -ExpectedStableVersion 1.12.4 } 'Expected stable'
Assert-DiscoveryFailure { & $discovery -ExpectedPreviewVersion 1.12.5 } 'Expected preview'
Assert-DiscoveryFailure { & $discovery -PublishedTag v1.12.6 } 'was not selected'
Assert-DiscoveryFailure { & $discovery -PublishedTag v1.12.6-preview.3 } 'was not selected'
$split = $false
$verified.Clear()
& $discovery -PublishedTag v1.12.5
if (($verified -join ',') -cne 'v1.12.5') { throw 'Shared target must be verified once' }
$stale = $true
Assert-DiscoveryFailure { & $discovery } 'stable download endpoint differs'
$stale = $false
$badSignature = $true
Assert-DiscoveryFailure { & $discovery } 'Release verification failed (--verify-published)'
$global:LASTEXITCODE = 0
Write-Output 'PASS: public update discovery regression tests'
