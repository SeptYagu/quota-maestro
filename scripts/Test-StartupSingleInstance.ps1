param([Parameter(Mandatory)] [string] $AppPath)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or -not $env:RUNNER_TEMP) {
    throw 'This test requires a disposable GitHub-hosted runner.'
}
$source = (Resolve-Path -LiteralPath $AppPath).Path
$fixture = Join-Path $env:RUNNER_TEMP ('quota-startup-order-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $fixture | Out-Null
$app = Join-Path $fixture 'quota-startup-fixture.exe'
Copy-Item -LiteralPath $source -Destination $app
$firstRoot = Join-Path $fixture 'first-data'
$secondRoot = Join-Path $fixture 'second-data'
$oldPath = $env:PATH
$oldOverride = $env:CODEX_OVERLAY_TEST_RUNTIME_DIR
try {
    # The debug binary supports this fixture-only data root override. Keep the
    # WebView loader next to the original build directory on PATH.
    $env:PATH = (Split-Path -Parent $source) + [IO.Path]::PathSeparator + $oldPath
    $env:CODEX_OVERLAY_TEST_RUNTIME_DIR = $firstRoot
    $first = Start-Process -FilePath $app -PassThru -WindowStyle Hidden
    $deadline = [DateTime]::UtcNow.AddSeconds(90)
    while (-not (Test-Path -LiteralPath (Join-Path $firstRoot 'settings.json'))) {
        $first.Refresh()
        if ($first.HasExited) { throw "Fixture primary exited before initialization: $($first.ExitCode)" }
        if ([DateTime]::UtcNow -ge $deadline) { throw 'Fixture primary did not initialize in time.' }
        Start-Sleep -Milliseconds 200
    }
    $env:CODEX_OVERLAY_TEST_RUNTIME_DIR = $secondRoot
    $second = Start-Process -FilePath $app -PassThru -WindowStyle Hidden
    if (-not $second.WaitForExit(120000)) { throw 'Fixture secondary did not exit in time.' }
    if ($second.ExitCode -ne 0) { throw "Fixture secondary failed: $($second.ExitCode)" }
    if (Test-Path -LiteralPath $secondRoot) { throw 'The second instance touched its data root before single-instance exit.' }
    $first.Refresh()
    if ($first.HasExited) { throw 'The fixture primary exited unexpectedly.' }
    Write-Output 'PASS: duplicate main process exited without touching its distinct data root.'
} finally {
    $env:PATH = $oldPath
    $env:CODEX_OVERLAY_TEST_RUNTIME_DIR = $oldOverride
    # The hosted runner is discarded after this final job step. Do not kill
    # overlay or WebView processes or touch any non-fixture user data.
}
