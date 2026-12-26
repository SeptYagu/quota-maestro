param(
    [Parameter(Mandatory)][ValidateSet('x64', 'arm64')][string]$Arch,
    [string]$Directory = (Join-Path $PSScriptRoot '..\src-tauri\target\debug')
)

# Read only the COFF headers of this runner's regression binaries. They are
# debug builds, not signed installers. NSIS bootstrapper architecture may differ.
$ErrorActionPreference = 'Stop'
$expected = @{ x64 = 'Amd64'; arm64 = 'Arm64' }[$Arch]
foreach ($name in 'codex-usage-overlay.exe', 'codex-usage-updater.exe', 'claude-usage-bridge.exe', 'antigravity-usage-bridge.exe') {
    $stream = [IO.File]::OpenRead((Join-Path $Directory $name))
    try {
        $reader = [System.Reflection.PortableExecutable.PEReader]::new($stream)
        try {
            $machine = $reader.PEHeaders.CoffHeader.Machine.ToString()
            if ($machine -cne $expected) { throw "Expected $expected for $name, found $machine" }
            Write-Output "PASS: $name $machine"
        } finally { $reader.Dispose() }
    } finally { $stream.Dispose() }
}
