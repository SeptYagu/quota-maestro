param([switch]$CheckHarness)

$ErrorActionPreference = 'Stop'
$runner = Join-Path $PSScriptRoot 'Invoke-ExactNativeTest.ps1'
function Assert-NativeTestRejected([string]$Name, [string]$Reason) {
    try { & $runner -TestName $Name | Out-Null }
    catch {
        if ($_.Exception.Message.Contains($Reason)) { return }
        throw
    }
    throw "Native test check accepted $Name ($Reason)"
}

# Run a deliberate miss against the real Rust test harness on both CI architectures.
if ($CheckHarness) {
    Assert-NativeTestRejected 'notify::tests::deliberately_missing_native_replay' 'Expected exactly one ignored test'
}

# The remaining cases need no compiler, application window or notification plugin.
$target = 'example::tests::native_case'
function cargo {
    $global:LASTEXITCODE = 0
    foreach ($argument in '--locked', '--lib', '--ignored', '--exact', $target) {
        if ($args -cnotcontains $argument) { throw "Missing cargo test argument $argument" }
    }
    if ($args -ccontains '--list') {
        if ($case -eq 'missing') { return }
        if ($case -eq 'wrong') { return 'example::tests::native_case_extra: test' }
        "${target}: test"
        if ($case -eq 'duplicate') { "${target}: test" }
        if ($case -eq 'listError') { $global:LASTEXITCODE = 1 }
        return
    }
    if ($case -eq 'runError') { $global:LASTEXITCODE = 1 }
    $passed = switch ($case) { 'zero' { 0 } 'multiple' { 2 } default { 1 } }
    "test $target ... ok"
    "test result: ok. $passed passed; 0 failed; 0 ignored; 0 measured; 12 filtered out; finished in 0.01s"
}
foreach ($case in 'missing', 'wrong', 'duplicate') {
    Assert-NativeTestRejected $target 'Expected exactly one ignored test'
}
foreach ($case in 'zero', 'multiple') {
    Assert-NativeTestRejected $target 'Expected exactly one passing test'
}
$case = 'listError'
Assert-NativeTestRejected $target 'Could not enumerate'
$case = 'runError'
Assert-NativeTestRejected $target 'Native test failed'
$case = 'success'
& $runner -TestName $target | Out-Null
Write-Output 'PASS: exact native test enumeration and execution checks'
