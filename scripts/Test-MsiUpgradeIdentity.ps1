param([string]$MsiPath, [switch]$CheckBrand)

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

    if ($CheckBrand) {
        function Read-MsiValue([string]$Table, [string]$Id, [int]$Column) {
            $rows = $database.OpenView(('SELECT * FROM `' + $Table + '`'))
            [void]$rows.Execute()
            try {
                while ($record = $rows.Fetch()) {
                    if ($record.StringData(1) -ceq $Id) { return [string]$record.StringData($Column) }
                }
            } finally { [void]$rows.Close() }
            throw "Missing MSI row: $Table/$Id"
        }
        if ((Read-MsiValue 'Property' 'ProductName' 2) -cne 'QuotaMaestro' -or
            (Read-MsiValue 'Directory' 'INSTALLDIR' 2) -cne 'ProgramFiles64Folder' -or
            ((Read-MsiValue 'Directory' 'INSTALLDIR' 3) -split '\|')[-1] -cne 'QuotaMaestro' -or
            ((Read-MsiValue 'File' 'Path' 3) -split '\|')[-1] -cne 'QuotaMaestro.exe' -or
            ((Read-MsiValue 'Shortcut' 'ApplicationStartMenuShortcut' 3) -split '\|')[-1] -cne 'QuotaMaestro' -or
            ((Read-MsiValue 'DuplicateFile' 'LegacyApplicationEntry' 4) -split '\|')[-1] -cne 'codex-usage-overlay.exe' -or
            (Read-MsiValue 'RegLocator' 'LegacyMsiDirectory' 3) -cne 'Software\codex\codex-usage-overlay') {
            throw 'Unexpected MSI product, paths, or legacy upgrade compatibility.'
        }
        Write-Output 'PASS: QuotaMaestro MSI branding, executable, default path, shortcut and legacy entry'
    }
} elseif ($CheckBrand) {
    throw '-CheckBrand requires -MsiPath.'
}
