$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or -not $env:RUNNER_TEMP) {
    throw 'This diagnostic requires a disposable GitHub-hosted runner.'
}
$root = Join-Path $env:RUNNER_TEMP ('quota-reference-probe-' + [Guid]::NewGuid().ToString('N'))
$child = Join-Path $root 'restricted'
New-Item -ItemType Directory -Path $root | Out-Null
New-Item -ItemType Directory -Path $child | Out-Null
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
$parentAcl = Get-Acl -LiteralPath $root
$parentRule = [Security.AccessControl.FileSystemAccessRule]::new($sid, [Security.AccessControl.FileSystemRights]::DeleteSubdirectoriesAndFiles, [Security.AccessControl.AccessControlType]::Deny)
$parentAcl.AddAccessRule($parentRule)
Set-Acl -LiteralPath $root -AclObject $parentAcl
$childAcl = Get-Acl -LiteralPath $child
$childRule = [Security.AccessControl.FileSystemAccessRule]::new($sid, [Security.AccessControl.FileSystemRights]::Delete, [Security.AccessControl.AccessControlType]::Deny)
$childAcl.AddAccessRule($childRule)
Set-Acl -LiteralPath $child -AclObject $childAcl
& cargo run --quiet --manifest-path src-tauri/Cargo.toml --locked -p migration-policy --bin migration-reference-probe -- $root
if ($LASTEXITCODE -ne 0) { throw 'Read-only ancestor ACL diagnostic failed.' }
# The runner is disposable. Never remove or alter a user's directories.
