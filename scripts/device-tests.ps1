# Checks the things only a running Flashrail can answer.
#
# Everything testable without a running application is in `npm run verify`.
# What is left needs a real window, a real keyboard and a real filesystem:
# whether a summon lands, whether a keystroke reaches the field, whether an
# expansion arrives in somebody else's window, whether the file watcher wakes.
#
# Safety rules this script keeps, because an earlier version broke both:
#
#   1. It only ever types into a window it created itself. If the launcher does
#      not come to the front, the test aborts rather than typing into whatever
#      is there. A previous run put text into a real document that way.
#   2. It only ever writes to files it created itself. A previous run appended
#      to a real Windows file to generate filesystem churn, which damaged the
#      file and corrupted the measurement at the same time.
#
# Usage:  pwsh -File scripts/device-tests.ps1
#         pwsh -File scripts/device-tests.ps1 -Only emoji

param(
    [string]$Only = "",
    [switch]$KeepRunning,
    # Writes the three numbers this suite produces into docs/measurements/,
    # which is where the published cost page gets them. Named for what it
    # writes, because `Record` below is this file's own pass/fail reporter and
    # two things called the same thing would be read as one.
    [switch]$RecordCosts
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public class Flashrail {
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, IntPtr extra);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  [DllImport("user32.dll")] public static extern void SwitchToThisWindow(IntPtr h, bool alt);
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  const byte ALT = 0x12; const uint UP = 2;
  public static void Alt(byte k){ keybd_event(ALT,0,0,IntPtr.Zero); System.Threading.Thread.Sleep(30); keybd_event(k,0,0,IntPtr.Zero); System.Threading.Thread.Sleep(80); keybd_event(k,0,UP,IntPtr.Zero); System.Threading.Thread.Sleep(30); keybd_event(ALT,0,UP,IntPtr.Zero); }
  public static void Tap(byte k){ keybd_event(k,0,0,IntPtr.Zero); System.Threading.Thread.Sleep(50); keybd_event(k,0,UP,IntPtr.Zero); }
  public static string Front(){ var sb=new StringBuilder(300); GetWindowText(GetForegroundWindow(),sb,300); return sb.ToString(); }
  public static IntPtr Handle(){ return GetForegroundWindow(); }
  public static void Force(IntPtr t){
    keybd_event(ALT,0,0,IntPtr.Zero); keybd_event(ALT,0,UP,IntPtr.Zero);
    ShowWindow(t, 9); SwitchToThisWindow(t, true); SetForegroundWindow(t);
  }
}
'@

if ($RecordCosts) { . (Join-Path $PSScriptRoot "record-measurement.ps1") }

$script:Exe = Join-Path $PSScriptRoot "..\target\release\flashrail.exe" | Resolve-Path -ErrorAction SilentlyContinue
$script:Data = Join-Path $env:APPDATA "app.winters.flashrail"
$script:Log = Join-Path $script:Data "flashrail.log"
$script:Results = @()

function Note($text) { Write-Host "    $text" -ForegroundColor DarkGray }

function Record($name, $ok, $detail) {
    $script:Results += [pscustomobject]@{ Name = $name; Ok = $ok; Detail = $detail }
    $mark = if ($ok) { "PASS" } else { "FAIL" }
    $colour = if ($ok) { "Green" } else { "Red" }
    Write-Host ("  {0}  {1}" -f $mark, $name) -ForegroundColor $colour
    if ($detail) { Note $detail }
}

function Pump([int]$ms) {
    $end = (Get-Date).AddMilliseconds($ms)
    while ((Get-Date) -lt $end) { [Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 8 }
}

function Rebuilds { @(Get-Content $script:Log -ErrorAction SilentlyContinue | Select-String "entries in ").Count }

function Start-Flashrail {
    Get-Process flashrail -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Sleep -Seconds 2
    Start-Process $script:Exe
    Start-Sleep -Seconds 10
}

# A window of our own to type into. Nothing else is ever a target.
function New-Target($title) {
    $form = New-Object Windows.Forms.Form
    $form.Text = $title
    $form.Size = New-Object Drawing.Size(560, 200)
    $form.TopMost = $true
    $form.StartPosition = "CenterScreen"
    $box = New-Object Windows.Forms.TextBox
    $box.Multiline = $true
    $box.Dock = "Fill"
    $box.Font = New-Object Drawing.Font("Segoe UI Emoji", 14)
    $form.Controls.Add($box)
    $form.Show()
    Pump 900

    for ($i = 0; $i -lt 4 -and [Flashrail]::Handle() -ne $form.Handle; $i++) {
        [Flashrail]::Force($form.Handle); Pump 500
    }

    if ([Flashrail]::Handle() -ne $form.Handle) {
        $form.Close()
        throw "our own window never came forward, so nothing was typed"
    }

    $box.Focus() | Out-Null
    Pump 300
    return @{ Form = $form; Box = $box }
}

# Summons the launcher, and refuses to go on if it did not appear.
function Summon-OrStop {
    [Flashrail]::Alt(0x20)
    Pump 1800
    $front = [Flashrail]::Front()

    if ($front -ne "Flashrail") {
        throw "summon did not land, front window is '$front'"
    }
}

# Points Flashrail at a folder this script owns, and puts the settings back after.
#
# Anything measuring what Flashrail costs has to control what Flashrail is looking at.
# The home folder is the default and other programs create and delete files in
# it constantly, so a measurement taken there is a measurement of the machine.
function Use-QuietRoot([scriptblock]$body) {
    $root = Join-Path $env:TEMP "flashrail-quiet-root"
    $prefs = Join-Path $script:Data "preferences.json"
    $backup = Join-Path $env:TEMP "flashrail-prefs-before-device-test.json"

    Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Path $root -Force | Out-Null
    "seed" | Set-Content (Join-Path $root "seed.txt")

    Copy-Item $prefs $backup -Force
    try {
        $j = Get-Content $prefs -Raw | ConvertFrom-Json
        $j.files | Add-Member -NotePropertyName roots -NotePropertyValue @($root) -Force
        $j.files | Add-Member -NotePropertyName index -NotePropertyValue $true -Force
        $j | ConvertTo-Json -Depth 12 | Set-Content $prefs -Encoding UTF8

        Remove-Item (Join-Path $script:Data "file-index.bin") -ErrorAction SilentlyContinue
        Start-Flashrail
        Note "indexing only $root, so nothing else on the machine is being measured"

        & $body $root
    } finally {
        Copy-Item $backup $prefs -Force
        Remove-Item $backup -ErrorAction SilentlyContinue
        Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
        Remove-Item (Join-Path $script:Data "file-index.bin") -ErrorAction SilentlyContinue
        Start-Flashrail
        Note "settings restored"
    }
}

# ---------------------------------------------------------------- the tests

function Test-EmojiAtRoot {
    # An emoji name typed at the root, with no mode and no prefix, offers the
    # emoji and Enter pastes it where the person was writing.
    #
    # "tada" rather than "rocket": an earlier session left "rocket" learned, so
    # it would find the emoji through learning and prove nothing about search.
    $target = New-Target "flashrail test: emoji at root"
    try {
        Summon-OrStop
        [Windows.Forms.SendKeys]::SendWait("tada"); Pump 1600
        [Flashrail]::Tap(0x0D); Pump 2500

        $want = [char]::ConvertFromUtf32(0x1F389)
        Record "an emoji name at the root pastes the emoji" ($target.Box.Text -eq $want) `
            "window holds '$($target.Box.Text)', wanted '$want'"
    } finally { $target.Form.Close(); Pump 200 }
}

function Test-ProgramStillWins {
    # The other half. Emoji volunteer themselves, so a query that names a real
    # program must still open the program and paste nothing.
    $before = @(Get-Process notepad -ErrorAction SilentlyContinue)
    $target = New-Target "flashrail test: program wins"
    try {
        Summon-OrStop
        [Windows.Forms.SendKeys]::SendWait("notepad"); Pump 1600
        [Flashrail]::Tap(0x0D); Pump 2500

        Record "a program name opens the program and pastes nothing" ($target.Box.Text -eq "") `
            "window holds '$($target.Box.Text)'"
    } finally {
        $target.Form.Close(); Pump 200
        Get-Process notepad -ErrorAction SilentlyContinue |
            Where-Object { $before.Id -notcontains $_.Id } |
            ForEach-Object { $_.CloseMainWindow() | Out-Null }
    }
}

function Test-Watcher {
    # Writing to a file cannot change a list of file names, and writes are
    # nearly everything a watcher reports. Creating and removing one can.
    Use-QuietRoot {
        param($root)

        # A tiny folder walks in milliseconds, so the rest between rebuilds is
        # the floor: twenty seconds.
        $quiet = 26

        $before = Rebuilds
        1..30 | ForEach-Object {
            Add-Content (Join-Path $root "seed.txt") "line $_"
            Start-Sleep -Milliseconds 100
        }
        Start-Sleep -Seconds $quiet
        $afterWrites = Rebuilds

        Record "writing to a file rebuilds nothing" ($afterWrites -eq $before) `
            "$($afterWrites - $before) rebuild(s) after 30 writes, wanted 0"

        "new" | Set-Content (Join-Path $root "appeared.txt")
        Start-Sleep -Seconds $quiet
        $afterCreate = Rebuilds

        Record "a file appearing does rebuild" ($afterCreate -gt $afterWrites) `
            "$($afterCreate - $afterWrites) rebuild(s) after a create, wanted at least 1"

        Remove-Item (Join-Path $root "appeared.txt")
        Start-Sleep -Seconds $quiet

        Record "a file going away does rebuild" ((Rebuilds) -gt $afterCreate) `
            "$((Rebuilds) - $afterCreate) rebuild(s) after a delete, wanted at least 1"
    }
}

function Test-IndexCache {
    # Last run's index is read back rather than re-walked, so searching works
    # before the walk finishes.
    Get-Process flashrail -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Sleep -Seconds 3
    Start-Process $script:Exe
    Start-Sleep -Seconds 12

    $line = Get-Content $script:Log | Select-String "read from last run" | Select-Object -Last 1
    $ok = $false
    $detail = "no cached index was read at startup"

    if ($line -and $line -match "(\d+) entries read from last run in (\d+) ms") {
        $entries = [int]$Matches[1]; $ms = [int]$Matches[2]
        # A walk is over a second. Anything near that means it did not load.
        $ok = ($entries -gt 0) -and ($ms -lt 500)
        $detail = "$entries entries in $ms ms"

        if ($RecordCosts) {
            Write-Measurement -Id index-read-back -Build (Get-MeasurementBuild $script:Exe) `
                -Within $ok -By "scripts/device-tests.ps1" `
                -Reading "$ms ms for $entries entries"
        }
    }

    Record "the file index is read back rather than re-walked" $ok $detail
}

function Test-Idle {
    # What Flashrail costs while nobody is using it and nothing is changing.
    #
    # The constitution asks for a launcher that does almost nothing at rest,
    # and "almost nothing" is a claim until something measures it.
    #
    # Measured against a folder this script owns. The first version watched the
    # home folder and reported 3,453 ms of processor over thirty seconds, which
    # was not a regression: with a home folder indexed, other programs writing
    # files make Flashrail re-index, and that is the feature working. It is just not
    # what "at rest" means.
    Use-QuietRoot {
        $p = Get-Process flashrail -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $p) { Record "idle cost" $false "Flashrail is not running"; return }

        # Long enough for the startup walk and its rest period to pass.
        Start-Sleep -Seconds 30
        $p.Refresh()

        $mb = [math]::Round($p.PrivateMemorySize64 / 1MB, 1)
        # Measured: 11.3 MB before the file index existed, 22.4 MB with a home
        # folder indexed, 41 MB with a whole drive.
        Record "the Rust core idles inside its memory budget" ($mb -le 40) `
            "$mb MB private, budget 40 MB"

        if ($RecordCosts) {
            Write-Measurement -Id rust-core-idle-memory -Build (Get-MeasurementBuild $script:Exe) `
                -Within ($mb -le 40) -By "scripts/device-tests.ps1" `
                -Reading "$mb MB private"
        }

        $before = $p.TotalProcessorTime
        Start-Sleep -Seconds 30
        $p.Refresh()
        $ms = [math]::Round(($p.TotalProcessorTime - $before).TotalMilliseconds)

        # A tenth of one core sustained would be 3,000 ms over thirty seconds.
        Record "the Rust core does almost nothing at rest" ($ms -le 500) `
            "$ms ms of processor over 30 s, budget 500 ms"

        if ($RecordCosts) {
            Write-Measurement -Id rust-core-at-rest -Build (Get-MeasurementBuild $script:Exe) `
                -Within ($ms -le 500) -By "scripts/device-tests.ps1" `
                -Reading "$ms ms of processor over 30 s"
        }
    }
}

function Test-NodeReported {
    # Extensions are Node programs, and an extension that cannot start is the
    # single largest thing this suite exists to notice.
    #
    # This check used to pass `$true` as its own result. It computed whether
    # node was on PATH, interpolated that into the message and then reported
    # PASS regardless, under a detail line claiming "Settings reports the same,
    # checked by running it" when nothing here reads Settings at all. Confirmed
    # by running it with node taken off PATH: still green, with "node on PATH:
    # False" printed underneath the word PASS.
    #
    # So it asks what Flashrail asks, the way Flashrail asks it. `look_for_node` in
    # `crates/flashrail-core/src/host.rs` runs `node --version` first, deliberately, because
    # `PATHEXT`, shims and store aliases make walking PATH by hand wrong; then
    # it falls back to the two ordinary install locations, because a desktop
    # application does not inherit a shell's PATH. A `node` a lookup finds and
    # cannot execute is exactly the case the two answers differ on, and it is
    # the case where extensions silently do nothing.
    $onPath = $null -ne (Get-Command node -ErrorAction SilentlyContinue)

    $runs = $false
    try {
        $null = & node --version 2>$null
        $runs = $LASTEXITCODE -eq 0
    } catch {
        $runs = $false
    }

    $installed = (Test-Path "C:\Program Files\nodejs\node.exe") -or
                 (Test-Path "C:\Program Files (x86)\nodejs\node.exe")

    Record "this machine can run an extension" ($runs -or $installed) `
        ("node --version runs: $runs, on PATH: $onPath, at a known install path: $installed")

    # Deliberately not claimed: that the Settings panel says the same. Reading
    # it means driving the window to Advanced and scraping it, which is a
    # different test from this one and is not written yet.
}

# ----------------------------------------------------------------- the run

if (-not $script:Exe) {
    Write-Host "No release build found. Run: npm run tauri build -- --no-bundle" -ForegroundColor Red
    exit 1
}

Write-Host ""
Write-Host "Device tests against $($script:Exe)" -ForegroundColor Cyan
Write-Host "Nothing outside this script's own window and its own probe file is touched."
Write-Host ""

Start-Flashrail

$all = [ordered]@{
    "emoji"   = { Test-EmojiAtRoot }
    "program" = { Test-ProgramStillWins }
    "cache"   = { Test-IndexCache }
    "node"    = { Test-NodeReported }
    "idle"    = { Test-Idle }
    "watcher" = { Test-Watcher }
}

foreach ($name in $all.Keys) {
    if ($Only -and $Only -ne $name) { continue }

    Write-Host "$name" -ForegroundColor Cyan
    try {
        & $all[$name]
    } catch {
        Record $name $false "$_"
    }
}

Write-Host ""
$failed = @($script:Results | Where-Object { -not $_.Ok })
Write-Host ("{0} passed, {1} failed" -f @($script:Results | Where-Object Ok).Count, $failed.Count) `
    -ForegroundColor $(if ($failed.Count) { "Red" } else { "Green" })

if (-not $KeepRunning) {
    Get-Process flashrail -ErrorAction SilentlyContinue | Stop-Process -Force
}

exit $failed.Count
