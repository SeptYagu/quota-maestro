param([Parameter(Mandatory)][string]$HelperPath)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or -not $env:RUNNER_TEMP) {
    throw 'This diagnostic requires a disposable GitHub-hosted runner.'
}
$helper = (Resolve-Path -LiteralPath $HelperPath).Path
$root = Join-Path $env:RUNNER_TEMP ('quota-retention-probe-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null
foreach ($mode in @('--no-restart', '--no-restart-staged', '--no-restart-staged-bound')) {
    $case = Join-Path $root $mode.TrimStart('-')
    New-Item -ItemType Directory -Path $case | Out-Null
    $staging = Join-Path $case ('.quota-maestro-update-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $staging | Out-Null
    $current = Join-Path $case 'synthetic-app.exe'
    $staged = Join-Path $staging 'CodexUsageOverlay.exe'
    $helperTarget = Join-Path $case 'synthetic-updater.exe'
    $stagedHelper = Join-Path $staging 'CodexUsageUpdater.exe'
    Copy-Item -LiteralPath $helper -Destination $stagedHelper
    $sharedNext = Join-Path $case 'CodexUsageUpdater.next.exe'
    [IO.File]::WriteAllText($sharedNext, 'unrelated existing file')
    [IO.File]::WriteAllText($current, 'old synthetic executable')
    $baseHash = (Get-FileHash -LiteralPath $current -Algorithm SHA256).Hash.ToLowerInvariant()
    Copy-Item -LiteralPath (Join-Path $env:SystemRoot 'System32\cmd.exe') -Destination $staged
    $expectedHash = (Get-FileHash -LiteralPath $staged -Algorithm SHA256).Hash
    $sleeper = Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe') `
        -ArgumentList @('-NoProfile', '-NonInteractive', '-Command', 'Start-Sleep -Seconds 10') -WindowStyle Hidden -PassThru
    $arguments = @($sleeper.Id.ToString(), ('"' + $current + '"'), ('"' + $staged + '"'), ('"' + $helperTarget + '"'), $mode)
    if ($mode -ceq '--no-restart-staged-bound') { $arguments += $baseHash }
    $updater = Start-Process -FilePath $stagedHelper -ArgumentList $arguments -WindowStyle Hidden -PassThru
    if (-not $updater.WaitForExit(90000)) {
        # This is the exact helper process created above, never the overlay.
        $updater.Kill()
        throw 'The synthetic updater did not finish within 90 seconds.'
    }
    if ($updater.ExitCode -ne 0) { throw "Synthetic updater failed in $mode with exit code $($updater.ExitCode)." }
    if ((Get-FileHash -LiteralPath $current -Algorithm SHA256).Hash -cne $expectedHash) {
        throw "Synthetic replacement failed in $mode."
    }
    if (-not (Test-Path -LiteralPath $stagedHelper -PathType Leaf) -or
        [IO.File]::ReadAllText($sharedNext) -cne 'unrelated existing file') {
        throw "Staged helper was not retained or the unrelated fixed helper path was modified in $mode."
    }
    $backups = @(Get-ChildItem -LiteralPath $case -File -Filter 'synthetic-app.exe.previous-*')
    if ($backups.Count -ne 1 -or [IO.File]::ReadAllText($backups[0].FullName) -cne 'old synthetic executable') {
        throw "Synthetic previous program was not retained in $mode."
    }
    Write-Output "PASS: $mode replaced only the synthetic program and retained its old version"
}
