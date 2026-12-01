# Diagnostic on a disposable GitHub-hosted x64 runner only. This launches a
# signed historical updater helper and synthetic cmd.exe, never the overlay.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or
    $env:RUNNER_ARCH -cne 'X64' -or -not $env:RUNNER_TEMP) {
    throw 'This probe requires a disposable GitHub-hosted x64 runner.'
}
$root = Join-Path $env:RUNNER_TEMP ('qm-old-updater-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null
& gh release download v1.0.1 --repo SeptYagu/codex-usage-overlay --pattern 'CodexUsageOverlay-v1.0.1-Windows-x64.zip*' --dir $root
if ($LASTEXITCODE -ne 0) { throw 'Could not download the historical updater sample.' }
$archive = Join-Path $root 'CodexUsageOverlay-v1.0.1-Windows-x64.zip'
$signature = "$archive.sig"
$cfg = Get-Content -LiteralPath 'src-tauri/tauri.conf.json' -Raw | ConvertFrom-Json
$keyText = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($cfg.plugins.updater.pubkey))
$keyBytes = [Convert]::FromBase64String(($keyText -split "`n")[1].Trim())
$keyHash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($keyBytes)).ToLowerInvariant()
if ($keyHash -cne 'b77f4aba4a91140e55d2ea953f41941b8236b18db882dc1d7613dd1ff8b33c81') { throw 'Unexpected updater public key.' }
& cargo run --quiet --manifest-path src-tauri/Cargo.toml --locked -p release-verifier -- --sample 'src-tauri/tauri.conf.json' $archive $signature '1.0.1'
if ($LASTEXITCODE -ne 0) { throw 'Historical updater package signature verification failed.' }
$zipHash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
$extract = Join-Path $root 'extracted'
Expand-Archive -LiteralPath $archive -DestinationPath $extract
$helper = Join-Path $extract 'CodexUsageUpdater.exe'
if (-not (Test-Path -LiteralPath $helper -PathType Leaf)) { throw 'Historical updater helper is absent.' }
$fixture = Join-Path $root 'fixture'
New-Item -ItemType Directory -Path $fixture | Out-Null
$current = Join-Path $fixture 'synthetic-current.exe'
$staged = Join-Path $fixture 'synthetic-staged.exe'
[IO.File]::WriteAllText($current, 'old synthetic content')
Copy-Item -LiteralPath (Join-Path $env:SystemRoot 'System32/cmd.exe') -Destination $staged
$expected = (Get-FileHash -LiteralPath $staged -Algorithm SHA256).Hash
$sleeper = Start-Process -FilePath (Join-Path $env:SystemRoot 'System32/WindowsPowerShell/v1.0/powershell.exe') `
    -ArgumentList @('-NoProfile', '-NonInteractive', '-Command', 'Start-Sleep -Seconds 6') -WindowStyle Hidden -PassThru
$arguments = @($sleeper.Id.ToString(), ('"' + $current + '"'), ('"' + $staged + '"'), '/D', '/C', 'exit', '0')
$updater = Start-Process -FilePath $helper -ArgumentList $arguments -WindowStyle Hidden -Wait -PassThru
if ($updater.ExitCode -ne 0) { throw "Historical updater failed with exit code $($updater.ExitCode)." }
if ((Get-FileHash -LiteralPath $current -Algorithm SHA256).Hash -cne $expected) { throw 'Historical updater did not install the synthetic executable.' }
if (Test-Path -LiteralPath ($current -replace '\.exe$', '.exe.previous')) { throw 'Historical updater left its success backup.' }
Write-Output "PASS: signed v1.0.1 x64 helper accepted original three-argument protocol with synthetic restart; ZIP SHA-256 $zipHash"
