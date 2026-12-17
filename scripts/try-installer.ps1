<#
Installs FlashRail for real with a setup program, installs it again over the running copy, then
removes it, and fails if any of it is not as it should be.

It runs against this account's own FlashRail: one that is running is closed, and its settings are
kept unless -DeleteMyData is given, which also checks the uninstaller deletes them. -KeepInstalled
stops after the second install.
#>
param(
  [Parameter(Mandatory)][string]$Setup,
  [switch]$KeepInstalled,
  [switch]$DeleteMyData
)
$ErrorActionPreference = 'Stop'

$folder = Join-Path $env:LOCALAPPDATA 'Programs\FlashRail'
$data = Join-Path $env:APPDATA 'app.winters.flashrail'
$shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\FlashRail.lnk'
$entry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FlashRail'
$recordings = Join-Path $env:LOCALAPPDATA 'FlashRail'

function Assert([bool]$Holds, [string]$What) {
  if (-not $Holds) { throw "FAILED: $What" }
  Write-Host "  ok: $What"
}

function Running {
  @(Get-Process flashrail, flashrail-app, flashrail-dictation -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$folder\*" })
}

function Wait-Until([scriptblock]$Happens, [int]$Seconds = 60) {
  $clock = [Diagnostics.Stopwatch]::StartNew()
  while ($clock.Elapsed.TotalSeconds -lt $Seconds) {
    if (& $Happens) { return $true }
    Start-Sleep -Milliseconds 200
  }
  return $false
}

function Install([string]$Name) {
  Write-Host $Name
  $clock = [Diagnostics.Stopwatch]::StartNew()
  $setup = Start-Process $Setup '/S' -PassThru
  $null = $setup.Handle
  Assert $setup.WaitForExit(300000) 'setup ended by itself'
  Assert ($setup.ExitCode -eq 0) "setup ended well ($([math]::Round($clock.Elapsed.TotalSeconds, 1)) s)"
  foreach ($file in 'flashrail.exe', 'flashrail-app.exe', 'flashrail-dictation.exe', 'vcruntime140.dll', 'msvcp140.dll', 'node\node.exe', 'host\host.js', 'uninstall.exe', 'NOTICE') {
    if (-not (Test-Path (Join-Path $folder $file))) { throw "FAILED: $file was not installed" }
  }
  Assert (Test-Path $shortcut) 'it is in the Start menu'
  Assert ((Get-ItemProperty $entry).InstallLocation -eq $folder) 'Windows lists it under installed apps'
}

Install 'A first install'
if (-not (Running)) { Start-Process (Join-Path $folder 'flashrail.exe') }
Assert (Wait-Until { (Running).Count -ge 2 }) 'FlashRail runs from where it was installed'
Assert (Wait-Until { Test-Path (Join-Path $data 'supervisor.log') }) 'it made its data folder'
Start-Sleep -Seconds 5
Assert ((Running).Count -ge 2) 'it is still running five seconds later'

# An AI tool's connection to FlashRail keeps its program open after FlashRail has quit.
$held = [IO.File]::Open((Join-Path $folder 'node\node.exe'), 'Open', 'Read', 'Read, Delete')
$before = (Running).Id
try { Install 'An install over the running copy, one of its files held open' } finally { $held.Dispose() }
Assert (Wait-Until { $now = (Running).Id; $now.Count -ge 2 -and -not ($now | Where-Object { $_ -in $before }) }) 'the new copy took over'
if ($KeepInstalled) { return }

Write-Host 'Removing it'
Set-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' 'Flashrail' "`"$folder\flashrail.exe`""
$action = New-ScheduledTaskAction -Execute "$folder\flashrail.exe"
$null = Register-ScheduledTask -TaskPath '\Flashrail\' -TaskName 'try-installer' -Action $action
$null = New-Item -ItemType Directory -Force $recordings

if ($DeleteMyData) {
  Add-Type -Namespace Win32 -Name Window -MemberDefinition @"
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string cls, string text);
    [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr window, uint message, IntPtr w, IntPtr l);
"@
  $none = [IntPtr]::Zero
  $button = {
    param([string]$Text)
    $window = $none
    while (($window = [Win32.Window]::FindWindowExW($none, $window, '#32770', 'Remove FlashRail')) -ne $none) {
      $page = $none
      while (($page = [Win32.Window]::FindWindowExW($window, $page, '#32770', [NullString]::Value)) -ne $none) {
        $found = [Win32.Window]::FindWindowExW($page, $none, 'Button', $Text)
        if ($found -ne $none) { return $found }
      }
    }
    return $none
  }
  $click = 0xF5
  $isTicked = 0xF0
  Start-Process (Join-Path $folder 'uninstall.exe')
  Assert (Wait-Until { (& $button 'Remove') -ne $none }) 'it asks what to do with the settings'
  $box = & $button 'Delete my settings and history too'
  $null = [Win32.Window]::SendMessageW($box, $click, $none, $none)
  Assert ([Win32.Window]::SendMessageW($box, $isTicked, $none, $none) -eq 1) 'its box to delete them can be ticked'
  $null = [Win32.Window]::SendMessageW((& $button 'Remove'), $click, $none, $none)
} else {
  Start-Process (Join-Path $folder 'uninstall.exe') '/S'
}
Assert (Wait-Until { -not (Test-Path $folder) }) 'its folder is gone'
Assert (-not (Running)) 'it is not running'
Assert (-not (Test-Path $shortcut)) 'its Start menu entry is gone'
Assert (-not (Test-Path $entry)) 'Windows no longer lists it'
Assert (-not (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run').PSObject.Properties['Flashrail']) 'nothing starts it at sign-in'
Assert (-not (Get-ScheduledTask -TaskPath '\Flashrail\*' -ErrorAction SilentlyContinue)) 'its scheduled tasks are gone'
Assert ((Test-Path $data) -ne [bool]$DeleteMyData) "the settings were $(if ($DeleteMyData) { 'deleted' } else { 'kept' }), as asked"
Assert ((Test-Path $recordings) -ne [bool]$DeleteMyData) "unfinished recordings were $(if ($DeleteMyData) { 'deleted' } else { 'kept' }), as asked"
Write-Host 'The installer does what it says.'
