# Windows PowerShell x64. Supply the folder containing both WebView2 .NET DLLs
# and the x64 WebView2Loader. Run build-webview.mjs from the repo root first.
param([Parameter(Mandatory)][string]$WebViewFolder, [ValidateRange(0,100)][int]$Cycles = 0)
$ErrorActionPreference='Stop'
if (![Environment]::Is64BitProcess) { throw 'Use 64-bit Windows PowerShell' }
$folder = (Resolve-Path -LiteralPath $WebViewFolder).Path
$outputRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../output/renderer-probe')).Path
$env:Path="$folder;$env:Path"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -Path "$folder\Microsoft.Web.WebView2.Core.dll"
Add-Type -Path "$folder\Microsoft.Web.WebView2.WinForms.dll"
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class Mem {
 [DllImport("psapi.dll",SetLastError=true)]
 static extern bool GetProcessMemoryInfo(IntPtr handle, [Out] byte[] data, int size);
 public static long[] Read(IntPtr handle) {
   byte[] data = new byte[96];
   if(!GetProcessMemoryInfo(handle,data,96)) throw new Exception("psapi");
   return new long[]{BitConverter.ToInt64(data,72),BitConverter.ToInt64(data,80)};
 }
}
"@
function Wait-ViewTask($task) {
 $clock=[Diagnostics.Stopwatch]::StartNew()
 while(!$task.IsCompleted){ [Windows.Forms.Application]::DoEvents();Start-Sleep -Milliseconds 10; if($clock.Elapsed.TotalSeconds -gt 20){throw "timeout"} }
 $task.GetAwaiter().GetResult()
}
function Wait-Paint([int]$ms) {
 $clock=[Diagnostics.Stopwatch]::StartNew()
 while($clock.ElapsedMilliseconds -lt $ms){[Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 15}
}
Add-Type -ReferencedAssemblies System.Windows.Forms -TypeDefinition @"
public class PassiveForm : System.Windows.Forms.Form {
 protected override bool ShowWithoutActivation { get { return true; } }
}
"@
$profilePath=Join-Path $outputRoot 'bench-profile'
$webEnv=Wait-ViewTask ([Microsoft.Web.WebView2.Core.CoreWebView2Environment]::CreateAsync($null,$profilePath,$null))
$forms=@{}
function New-Panel([string]$label,[int]$width,[int]$height){
 $form=New-Object PassiveForm
 $forms[$label]=$form
 $form.ShowInTaskbar=$false
 $form.Opacity=0
 $form.StartPosition='Manual'
 $form.Location=New-Object Drawing.Point(-20000,-20000)
 $form.ClientSize=New-Object Drawing.Size($width,$height)
 $view=New-Object Microsoft.Web.WebView2.WinForms.WebView2
 $view.Dock='Fill'
 $form.Controls.Add($view)
 $form.Show()
 if ($label -eq 'settings') { $form.Hide() }
 $null=Wait-ViewTask ($view.EnsureCoreWebView2Async($webEnv))
 $core=$view.CoreWebView2
 $core.SetVirtualHostNameToFolderMapping("probe.example", (Join-Path $outputRoot 'dist'), [Microsoft.Web.WebView2.Core.CoreWebView2HostResourceAccessKind]::DenyCors)
 $core.Navigate("https://probe.example/index.html#$label")
 Wait-Paint 750
 if($label -eq 'main'){
  foreach($pair in @('54,2','69,3')){
   $null=Wait-ViewTask ($core.ExecuteScriptAsync("window.change($pair)"))
   Wait-Paint 100
   $value=Wait-ViewTask ($core.ExecuteScriptAsync("document.querySelector('.overlay-value')?.textContent"))
   if($value -notlike ("*"+$pair.Substring(0,2)+"%*")){throw "bad reading $value"}
  }
 }
 $check=Wait-ViewTask ($core.ExecuteScriptAsync("[document.querySelectorAll('#root *').length,window.qaInvocations?.includes('webview_ready'), document.hidden]"))
 Write-Output "check $label $check"
 if (($check | ConvertFrom-Json)[0] -lt 6 -or $check -notlike '*,true,*'){throw "no content $label $check"}
 if ($label -eq 'tray-menu') { $form.Hide() }
}
function Measure-Panels([string]$stage){
 Wait-Paint 1900
 foreach ($n in 1..3) {
  Wait-Paint 250
  $private=0L;$ws=0L;$count=0
  foreach($p in $webEnv.GetProcessInfos()){
   $proc=Get-Process -Id $p.ProcessId
   $m=[Mem]::Read($proc.Handle)
   $private+=$m[0];$ws+=$m[1];$count++
   $proc.Dispose()
  }
  "$i $stage $n $count $private $ws"
 }
}

try{
 $i=0
 $webEnv.BrowserVersionString
 New-Panel 'main' 452 80
 Wait-Paint 500
 Measure-Panels 'main'
 if ($cycles -gt 0) {
   New-Panel 'settings' 1616 1040
   Measure-Panels 'settings'
   for($i=1;$i -le $cycles;$i++){
     New-Panel 'tray-menu' 516 888
     $core=$forms['tray-menu'].Controls[0].CoreWebView2
     $layout=Wait-ViewTask ($core.ExecuteScriptAsync("window.qaInvocations.filter(x=>x==='layout_tray_menu').length"))
     if([int]$layout -lt 1){throw 'no layout'}
     if ($i -eq 1) {
       $null=Wait-ViewTask ($core.ExecuteScriptAsync("window.hidePanel()"))
       Wait-Paint 63500
       $released=Wait-ViewTask ($core.ExecuteScriptAsync("window.qaInvocations.filter(x=>x==='release_idle_tray').length"))
       if ($released -ne '1') {throw "release count $released"}
       "release-confirmed $released"
     }
     if($i -eq 1 -or ($i%5) -eq 0){Measure-Panels 'tray'}
     $forms['tray-menu'].Dispose()
     $forms.Remove('tray-menu')
     Wait-Paint 300
     if($i -eq 1 -or ($i%5) -eq 0){Measure-Panels 'released'}
   }
 }
}finally{foreach($f in $forms.Values){$f.Dispose()}}
