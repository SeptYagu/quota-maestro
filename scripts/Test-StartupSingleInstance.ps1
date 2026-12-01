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
    # Hold the exact old single-instance mutex without creating its target
    # window. The plugin alone falls through in this state. Close only the
    # error dialog belonging to our disposable fixture process.
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class QuotaStartupFixtureDialog {
    private delegate bool EnumProc(IntPtr window, IntPtr parameter);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumProc callback, IntPtr parameter);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, ExactSpelling=true)] private static extern int GetWindowTextW(IntPtr window, StringBuilder text, int max);
    [DllImport("user32.dll", ExactSpelling=true)] private static extern bool PostMessageW(IntPtr window, uint message, IntPtr wparam, IntPtr lparam);
    public static bool CloseForProcess(uint processId, string expectedTitle) {
        bool posted = false;
        EnumWindows((window, parameter) => {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner != processId) return true;
            var title = new StringBuilder(128);
            GetWindowTextW(window, title, title.Capacity);
            if (title.ToString() != expectedTitle) return true;
            posted = PostMessageW(window, 0x0010, IntPtr.Zero, IntPtr.Zero);
            return false;
        }, IntPtr.Zero);
        return posted;
    }
}
'@
    $created = $false
    $orphanMutex = [Threading.Mutex]::new($true, 'com.codex.usage.overlay-sim', [ref]$created)
    try {
        if (-not $created) { throw 'The test single-instance mutex was already present.' }
        $orphanRoot = Join-Path $fixture 'orphan-data'
        $env:CODEX_OVERLAY_TEST_RUNTIME_DIR = $orphanRoot
        $orphanProcess = Start-Process -FilePath $app -PassThru -WindowStyle Hidden
        $dialogDeadline = [DateTime]::UtcNow.AddSeconds(90)
        $closed = $false
        while (-not $closed) {
            $orphanProcess.Refresh()
            if ($orphanProcess.HasExited) { throw 'Fixture exited before its startup error dialog appeared.' }
            $closed = [QuotaStartupFixtureDialog]::CloseForProcess($orphanProcess.Id, 'QuotaMaestro startup / 启动')
            if (-not $closed -and [DateTime]::UtcNow -ge $dialogDeadline) { throw 'Fixture startup error dialog did not appear.' }
            if (-not $closed) { Start-Sleep -Milliseconds 200 }
        }
        if (-not $orphanProcess.WaitForExit(30000)) { throw 'Fixture did not exit after its error dialog closed.' }
        if ($orphanProcess.ExitCode -ne 1) { throw "Fixture startup error returned $($orphanProcess.ExitCode), expected 1." }
        if (Test-Path -LiteralPath $orphanRoot) { throw 'The mutex-only fixture touched its data root.' }
        Write-Output 'PASS: an existing mutex without its window fails closed before data initialization.'
    } finally {
        if ($created) { $orphanMutex.ReleaseMutex() }
        $orphanMutex.Dispose()
    }
    # An unknown new root must stop the real debug app before it creates the
    # legacy root or writes any settings. The entire fixture belongs to this run.
    $conflictRoot = Join-Path $fixture 'conflict-data'
    $newRoot = Join-Path $fixture 'QuotaMaestro'
    New-Item -ItemType Directory -Path $newRoot | Out-Null
    $sentinel = Join-Path $newRoot 'keep.txt'
    [IO.File]::WriteAllText($sentinel, 'synthetic data')
    $env:CODEX_OVERLAY_TEST_RUNTIME_DIR = $conflictRoot
    $conflictProcess = Start-Process -FilePath $app -PassThru -WindowStyle Hidden
    $dialogDeadline = [DateTime]::UtcNow.AddSeconds(90)
    $closed = $false
    while (-not $closed) {
        $conflictProcess.Refresh()
        if ($conflictProcess.HasExited) { throw 'Conflict fixture exited before its data error dialog appeared.' }
        $closed = [QuotaStartupFixtureDialog]::CloseForProcess($conflictProcess.Id, 'QuotaMaestro data / 数据')
        if (-not $closed -and [DateTime]::UtcNow -ge $dialogDeadline) { throw 'Conflict fixture data dialog did not appear.' }
        if (-not $closed) { Start-Sleep -Milliseconds 200 }
    }
    if (-not $conflictProcess.WaitForExit(30000) -or $conflictProcess.ExitCode -ne 1) { throw 'Conflict fixture did not exit with its data error.' }
    if ((Test-Path -LiteralPath $conflictRoot) -or [IO.File]::ReadAllText($sentinel) -cne 'synthetic data') {
        throw 'Conflict fixture changed a data root.'
    }
    Remove-Item -LiteralPath $sentinel
    Remove-Item -LiteralPath $newRoot
    Write-Output 'PASS: an unknown new root stops startup before either fixture root is changed.'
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
