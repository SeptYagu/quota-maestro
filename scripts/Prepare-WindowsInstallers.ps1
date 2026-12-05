param([string]$SourceDirectory)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$output = Join-Path $root 'src-tauri/target/windows-installers'
$upstream = 'https://raw.githubusercontent.com/tauri-apps/tauri/tauri-cli-v2.12.0/crates/tauri-bundler/src/bundle/windows'
New-Item -ItemType Directory -Path $output -Force | Out-Null

function Read-Template([string]$Source, [string]$ExpectedHash) {
    $name = Split-Path -Leaf $Source
    if ($SourceDirectory) {
        $bytes = [IO.File]::ReadAllBytes((Join-Path $SourceDirectory $name))
    } else {
        $bytes = (Invoke-WebRequest -Uri "$upstream/$Source" -TimeoutSec 60).RawContentStream.ToArray()
    }
    $actual = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
    if ($actual -cne $ExpectedHash) {
        throw "Unexpected Tauri template digest for $name."
    }
    return [Text.Encoding]::UTF8.GetString($bytes).Replace("`r`n", "`n")
}

function Replace-ExactlyOnce([string]$Template, [string]$Old, [string]$New) {
    $offset = $Template.IndexOf($Old, [StringComparison]::Ordinal)
    if ($offset -lt 0 -or $offset -ne $Template.LastIndexOf($Old, [StringComparison]::Ordinal)) {
        throw "Expected one occurrence in the pinned Tauri template: $Old"
    }
    return $Template.Remove($offset, $Old.Length).Insert($offset, $New)
}

$nsis = Read-Template 'nsis/installer.nsi' 'DABED59013B1D78B879A1A85BC7F2EED2993B33A9A90CDABE5946DE3D3950597'
# Keep one registration for existing NSIS installations and restore their
# recorded location. Fresh installs use a program folder outside both data roots.
$nsis = Replace-ExactlyOnce $nsis 'Uninstall\${PRODUCTNAME}"' 'Uninstall\codex-usage-overlay"'
$nsis = Replace-ExactlyOnce $nsis '"${MANUKEY}\${PRODUCTNAME}"' '"${MANUKEY}\codex-usage-overlay"'
$nsis = Replace-ExactlyOnce $nsis '"$LOCALAPPDATA\${PRODUCTNAME}"' '"$LOCALAPPDATA\Programs\${PRODUCTNAME}"'

# Keep the old executable entry for existing pins and startup entries. The
# primary app and new shortcuts use QuotaMaestro.exe.
$nsis = Replace-ExactlyOnce $nsis '  File "${MAINBINARYSRCPATH}"' @'
  !insertmacro CheckLegacyQuotaMaestroEntry
  File "${MAINBINARYSRCPATH}"
  File "/oname=codex-usage-overlay.exe" "${MAINBINARYSRCPATH}"
'@
$nsis = Replace-ExactlyOnce $nsis '  ${AndIf} $OldMainBinaryName != "${MAINBINARYNAME}.exe"' @'
  ${AndIf} $OldMainBinaryName != "${MAINBINARYNAME}.exe"
  ${AndIf} $OldMainBinaryName != "codex-usage-overlay.exe"
'@
$nsis = Replace-ExactlyOnce $nsis '  Delete "$INSTDIR\${MAINBINARYNAME}.exe"' @'
  !insertmacro CheckLegacyQuotaMaestroEntry
  Delete "$INSTDIR\${MAINBINARYNAME}.exe"
  Delete "$INSTDIR\codex-usage-overlay.exe"
'@

# Check the compatibility executable without forcing a running app to close.
$nsis = Replace-ExactlyOnce $nsis ('Section Install' + [char]10 + '  SetOutPath $INSTDIR') @'
!macro CheckLegacyQuotaMaestroEntry
  ${If} ${FileExists} "$INSTDIR\codex-usage-overlay.exe"
    System::Call 'kernel32::CreateFileW(w "$INSTDIR\codex-usage-overlay.exe", i 0x40000000, i 1, p 0, i 3, i 0, p 0) p .r0'
    ${If} $0 == -1
      Abort "Close QuotaMaestro before continuing. / 请关闭额度指挥家后再继续。"
    ${EndIf}
    System::Call 'kernel32::CloseHandle(p r0)'
  ${EndIf}
!macroend

Section Install
  SetOutPath $INSTDIR
'@

$shortcutMacro = @'
!macro AdoptQuotaMaestroLink old new
  ${IfNot} ${FileExists} "${new}"
    !insertmacro IsShortcutTarget "${old}" "$INSTDIR\codex-usage-overlay.exe"
    Pop $0
    ${If} $0 = 1
      Rename "${old}" "${new}"
    ${EndIf}
  ${EndIf}
!macroend

Function CreateOrUpdateStartMenuShortcut
  !insertmacro AdoptQuotaMaestroLink "$SMPROGRAMS\$AppStartMenuFolder\codex-usage-overlay.lnk" "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
  !insertmacro AdoptQuotaMaestroLink "$SMPROGRAMS\codex-usage-overlay.lnk" "$SMPROGRAMS\${PRODUCTNAME}.lnk"
'@
$nsis = Replace-ExactlyOnce $nsis 'Function CreateOrUpdateStartMenuShortcut' $shortcutMacro
$nsis = Replace-ExactlyOnce $nsis 'Function CreateOrUpdateDesktopShortcut' @'
Function CreateOrUpdateDesktopShortcut
  !insertmacro AdoptQuotaMaestroLink "$DESKTOP\codex-usage-overlay.lnk" "$DESKTOP\${PRODUCTNAME}.lnk"
'@

$wix = Read-Template 'msi/main.wxs' 'E371A01628A06730828F9BD24111FEACB8BEC53C250CCEC4B46DF756FE0A0198'
# The subsequent searches can override the legacy fallback on newer installs.
$wix = Replace-ExactlyOnce $wix '<Property Id="INSTALLDIR">' @'
<Property Id="INSTALLDIR">
          <RegistrySearch Id="LegacyMsiDirectory" Root="HKCU" Key="Software\codex\codex-usage-overlay" Name="InstallDir" Type="raw" />
'@
$wix = Replace-ExactlyOnce $wix '<File Id="Path" Source="{{main_binary_path}}" KeyPath="yes" Checksum="yes"/>' @'
<File Id="Path" Source="{{main_binary_path}}" KeyPath="yes" Checksum="yes">
                    <CopyFile Id="LegacyApplicationEntry" DestinationDirectory="INSTALLDIR" DestinationName="codex-usage-overlay.exe" />
                </File>
'@

[IO.File]::WriteAllText((Join-Path $output 'installer.nsi'), $nsis)
[IO.File]::WriteAllText((Join-Path $output 'main.wxs'), $wix)
Write-Output 'Prepared QuotaMaestro Windows installer templates.'
