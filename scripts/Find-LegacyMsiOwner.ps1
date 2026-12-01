# Read-only feasibility prototype for legacy MSI ownership. A negative result is
# deliberately UNKNOWN, not proof that an executable is portable.
function Find-LegacyMsiOwner {
    param([Parameter(Mandatory)][string]$Executable)
    $resolved = (Resolve-Path -LiteralPath $Executable -ErrorAction Stop).ProviderPath
    if (-not (Test-Path -LiteralPath $resolved -PathType Leaf)) { throw 'Executable is not a file.' }
    $target = [IO.Path]::GetFullPath($resolved)
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $upgradeCode = '{11409595-8169-536D-B99D-59B7831A5755}'
    $matches = @()
    foreach ($productCode in $installer.RelatedProducts($upgradeCode)) {
        # Any unreadable candidate is ambiguous: do not silently call it portable.
        $cachedMsi = $installer.ProductInfo($productCode, 'LocalPackage')
        if (-not $cachedMsi -or -not (Test-Path -LiteralPath $cachedMsi -PathType Leaf)) {
            throw 'An installed MSI candidate has no readable cached package.'
        }
        $db = $installer.OpenDatabase($cachedMsi, 0)
        $componentNames = @()
        $fileView = $db.OpenView('SELECT * FROM `File`')
        $fileView.Execute()
        try {
            while ($row = $fileView.Fetch()) {
                $name = ($row.StringData(3) -split '\|')[-1]
                if ($name -ieq 'codex-usage-overlay.exe') { $componentNames += $row.StringData(2) }
            }
        } finally { $fileView.Close() }
        if ($componentNames.Count -eq 0) { throw 'An installed MSI candidate has no recognizable legacy executable component.' }
        $seen = 0
        $componentView = $db.OpenView('SELECT * FROM `Component`')
        $componentView.Execute()
        try {
            while ($row = $componentView.Fetch()) {
                if ($componentNames -ccontains $row.StringData(1)) {
                    $seen++
                    $guid = $row.StringData(2)
                    if (-not $guid) { throw 'An MSI executable component has no GUID.' }
                    $path = $installer.ComponentPath($productCode, $guid)
                    if (-not $path) { throw 'An MSI executable component path could not be resolved.' }
                    if ([IO.Path]::GetFullPath($path) -ieq $target) { $matches += $productCode }
                }
            }
        } finally { $componentView.Close() }
        if ($seen -ne $componentNames.Count) { throw 'An MSI executable component could not be inspected.' }
    }
    if ($matches.Count -gt 1) { throw 'More than one MSI product claims this executable.' }
    if ($matches.Count -eq 1) { return [pscustomobject]@{ State = 'Msi'; ProductCode = $matches[0] } }
    return [pscustomobject]@{ State = 'Unknown'; ProductCode = $null }
}
