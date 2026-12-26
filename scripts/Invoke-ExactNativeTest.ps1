param([Parameter(Mandatory)][ValidatePattern('^\w+(?:::\w+)+$')][string]$TestName)

$ErrorActionPreference = 'Stop'
$arguments = @(
    'test', '--manifest-path', 'src-tauri/Cargo.toml', '--locked', '--lib', '--',
    '--ignored', '--exact', '--format', 'pretty', '--color', 'never', $TestName
)

# libtest exits successfully when an exact filter no longer matches anything.
$listing = @(& cargo @arguments --list)
if ($LASTEXITCODE -ne 0) { throw "Could not enumerate $TestName" }
$tests = @($listing -cmatch ': test$')
if ($tests.Count -ne 1 -or $tests[0] -cne "${TestName}: test") {
    throw "Expected exactly one ignored test named $TestName"
}

$result = @(& cargo @arguments)
$result | Write-Output
if ($LASTEXITCODE -ne 0) { throw "Native test failed: $TestName" }
if (@($result -cmatch '^test result: ok\. 1 passed; 0 failed; 0 ignored;').Count -ne 1) {
    throw "Expected exactly one passing test for $TestName"
}
