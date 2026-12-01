param([string]$MsiPath)

$ErrorActionPreference = 'Stop'
$configPath = Join-Path $PSScriptRoot '..\src-tauri\tauri.conf.json'
$config = Get-Content -LiteralPath $configPath -Raw | ConvertFrom-Json
$actual = [guid]::Empty
if (-not [guid]::TryParse([string]$config.bundle.windows.wix.upgradeCode, [ref]$actual) -or
    $actual -ne [guid]'11409595-8169-536d-b99d-59b7831a5755') {
    throw 'The explicit MSI UpgradeCode must match the published legacy MSI identity.'
}
Write-Output 'PASS: explicit MSI UpgradeCode matches published legacy identity'
if ($MsiPath) {
    if (-not (Test-Path -LiteralPath $MsiPath -PathType Leaf)) { throw 'MSI to inspect does not exist.' }
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $database = $installer.OpenDatabase((Resolve-Path -LiteralPath $MsiPath).Path, 0)
    $view = $database.OpenView('SELECT * FROM `Property`')
    $view.Execute()
    $found = @()
    try {
        while ($row = $view.Fetch()) {
            if ($row.StringData(1) -ceq 'UpgradeCode') { $found += $row.StringData(2) }
        }
    } finally { $view.Close() }
    $parsed = [guid]::Empty
    if ($found.Count -ne 1 -or -not [guid]::TryParse([string]$found[0], [ref]$parsed) -or $parsed -ne $actual) {
        throw 'The generated MSI UpgradeCode does not match the explicit legacy identity.'
    }
    Write-Output 'PASS: generated MSI UpgradeCode matches configured legacy identity'
}
