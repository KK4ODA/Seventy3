# Smoke test for the Windows builds: starts Seventy3 (in demo mode) and
# Seventy3 Lite for a few seconds each, in screenshot mode, with some of
# their windows open, and fails if either one
#
#   - starts any other program (0.3.0 and 0.3.1 ran reg.exe several times a
#     frame; each one opened a console window and the app froze),
#   - stops responding,
#   - doesn't save its screenshot and quit in time, or quits with an error,
#   - logs a panic.
#
# Watching process starts needs administrator rights; GitHub's Windows
# runners have them. A canary first checks that the watcher sees a program
# starting another, so the test can't pass by seeing nothing.
#
#   tools/ci/windows-smoke.ps1 [-Bin target/release] [-Out smoke]

param(
    [string]$Bin = "target/release",
    [string]$Out = "smoke"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$Bin = (Resolve-Path $Bin).Path
$failures = New-Object System.Collections.Generic.List[string]
$seen = New-Object System.Collections.Generic.List[object]

# Every process start on the machine, with its parent.
Register-CimIndicationEvent -ClassName Win32_ProcessStartTrace -SourceIdentifier S73Start | Out-Null

function Update-Starts {
    foreach ($e in @(Get-Event -SourceIdentifier S73Start -ErrorAction SilentlyContinue)) {
        $n = $e.SourceEventArgs.NewEvent
        $seen.Add([pscustomobject]@{
            Name   = [string]$n.ProcessName
            Id     = [int]$n.ProcessID
            Parent = [int]$n.ParentProcessID
        })
        Remove-Event -EventIdentifier $e.EventIdentifier
    }
}

# The programs a process started, and the ones they started in turn.
function Get-Descendants([int]$Root) {
    Update-Starts
    $ids = New-Object System.Collections.Generic.List[int]
    $ids.Add($Root)
    $found = New-Object System.Collections.Generic.List[object]
    do {
        $new = @($seen | Where-Object { $ids.Contains($_.Parent) -and -not $ids.Contains($_.Id) })
        foreach ($p in $new) {
            $found.Add($p)
            $ids.Add($p.Id)
        }
    } while ($new.Count -gt 0)
    return $found.ToArray()
}

function Quote([string]$a) {
    if ($a -match '\s') { return '"' + $a + '"' } else { return $a }
}

# --- Canary: the watcher must see cmd.exe start reg.exe. -------------------
$canary = Start-Process -FilePath "cmd.exe" -ArgumentList "/c reg query HKCU /ve > nul" -WindowStyle Hidden -PassThru
$canary.WaitForExit()
$deadline = (Get-Date).AddSeconds(20)
do {
    Start-Sleep -Milliseconds 250
    $hits = @(Get-Descendants $canary.Id | Where-Object { $_.Name -eq "reg.exe" })
} while ($hits.Count -eq 0 -and (Get-Date) -lt $deadline)
if ($hits.Count -eq 0) {
    Write-Host "::error::The process watcher didn't see cmd.exe start reg.exe, so it can't be trusted."
    exit 1
}
Write-Host "Process watcher works: it saw cmd.exe start reg.exe."

# --- The apps. ---------------------------------------------------------------
function Test-App([string]$Name, [string]$Exe, [string[]]$AppArgs, [int]$After, [string]$Log) {
    $png = Join-Path $Out "$Name.png"
    Remove-Item $png -ErrorAction SilentlyContinue
    $all = @($AppArgs) + @("--screenshot", $png, "--screenshot-after", "$After")
    $argLine = ($all | ForEach-Object { Quote $_ }) -join " "
    Write-Host "== ${Name}: $Exe $argLine"
    $p = Start-Process -FilePath (Join-Path $Bin $Exe) -ArgumentList $argLine -PassThru
    $null = $p.Handle   # keeps the exit code readable after the process ends
    $limit = (Get-Date).AddSeconds($After + 60)
    $stalls = 0
    while (-not $p.HasExited) {
        if ((Get-Date) -gt $limit) {
            $failures.Add("${Name}: didn't save its screenshot and quit within $($After + 60) s")
            $p.Kill()
            break
        }
        $p.Refresh()
        # Responding waits up to 5 s for the window to answer.
        if ($p.MainWindowHandle -ne [IntPtr]::Zero -and -not $p.Responding) { $stalls++ } else { $stalls = 0 }
        if ($stalls -ge 2) {
            $failures.Add("${Name}: stopped responding")
            $p.Kill()
            break
        }
        # Fail fast on a flood of programs.
        $kids = @(Get-Descendants $p.Id)
        if ($kids.Count -ge 20) {
            $p.Kill()
            break
        }
        Start-Sleep -Milliseconds 250
    }
    $p.WaitForExit()
    Start-Sleep -Seconds 3   # the last process-start events arrive late
    $kids = @(Get-Descendants $p.Id)
    if ($kids.Count -gt 0) {
        $what = ($kids | Group-Object Name | ForEach-Object { "$($_.Name) x$($_.Count)" }) -join ", "
        $failures.Add("${Name}: started other programs ($what)")
    }
    if ($p.ExitCode -ne 0) {
        $failures.Add("${Name}: quit with exit code $($p.ExitCode)")
    }
    if (-not (Test-Path $png) -or (Get-Item $png).Length -lt 10000) {
        $failures.Add("${Name}: didn't save a screenshot")
    }
    if (Test-Path $Log) {
        Copy-Item $Log (Join-Path $Out "$Name.log")
        $text = Get-Content $Log -Raw
        if ($text -match "panicked") {
            $failures.Add("${Name}: panicked (see $Name.log)")
        }
        Get-Content $Log | Select-String -Pattern " ERROR | WARN " | ForEach-Object { Write-Host "   $($_.Line)" }
    } else {
        Write-Host "   (no log at $Log)"
    }
}

$seventy3Log = Join-Path $env:LOCALAPPDATA "Seventy3\data\seventy3.log"
$liteLog = Join-Path $env:LOCALAPPDATA "Seventy3 Lite\data\seventy3-lite.log"

Test-App "seventy3-demo" "seventy3.exe" @("--demo") 8 $seventy3Log
Test-App "seventy3-library" "seventy3.exe" @("--demo", "--library") 6 $seventy3Log
Test-App "seventy3-profiles" "seventy3.exe" @("--demo", "--profiles") 6 $seventy3Log
Test-App "seventy3-narrow" "seventy3.exe" @("--demo", "--size", "980x600") 6 $seventy3Log
Test-App "seventy3-laptop-settings" "seventy3.exe" @("--demo", "--size", "1264x624", "--settings", "transmit") 6 $seventy3Log
Test-App "seventy3-qsy" "seventy3.exe" @("--demo", "--zoom", "5", "--demo-qsy", "20000") 8 $seventy3Log
Test-App "lite" "seventy3-lite.exe" @() 6 $liteLog
Test-App "lite-library" "seventy3-lite.exe" @("--library") 6 $liteLog
Test-App "lite-settings" "seventy3-lite.exe" @("--settings") 6 $liteLog
Test-App "lite-radio" "seventy3-lite.exe" @("--radio") 6 $liteLog
Test-App "lite-about" "seventy3-lite.exe" @("--about") 6 $liteLog

Unregister-Event -SourceIdentifier S73Start

if ($failures.Count -gt 0) {
    foreach ($f in $failures) { Write-Host "::error::$f" }
    exit 1
}
Write-Host "Both apps started, drew their windows and quit cleanly, and started no other programs."
