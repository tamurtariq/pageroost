# Trusted Linux paths. Reserve the eight PageRoost slots before starting.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Cli,
    [Parameter(Mandatory)][string] $M7Cli,
    [Parameter(Mandatory)][string] $Cache,
    [Parameter(Mandatory)][string] $OutputDirectory,
    [string] $Distribution = 'Ubuntu',
    [ValidateSet(4,6,8)][int[]] $Levels = @(8,4,6),
    [switch] $Reverse,
    [switch] $SiblingCheck,
    [ValidateSet(5,17)][int] $Seed = 5
)
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath (Join-Path $PSScriptRoot '..')
try {
    foreach ($size in $Levels) {
        $order = switch ($size) {
            8 { 'm8', 'm7', 'native' }
            4 { 'm7', 'native', 'm8' }
            6 { 'native', 'm8', 'm7' }
        }
        if ($Reverse) { [array]::Reverse($order) }
        $environment = @()
        if ($SiblingCheck) {
            $order = @('m8')
            $environment = @('--setenv=PAGEROOST_ALLOW_SIBLINGS=true')
        }
        $deadline = (Get-Date).AddSeconds(250)
        do {
            $os = Get-CimInstance Win32_OperatingSystem
            if ($os.FreeVirtualMemory -ge 10485760 -and $os.FreePhysicalMemory -ge 10485760) { break }
            if ((Get-Date) -ge $deadline) { throw 'Insufficient Windows memory for the fleet and reserve' }
            Start-Sleep -Seconds 5
        } while ($true)
        $power = Get-CimInstance Win32_Battery
        if ($power -and $power.BatteryStatus -eq 1 -and $power.EstimatedChargeRemaining -lt 22) {
            throw 'Low battery. Connect AC power before continuing.'
        }
        Write-Output "Launching $size guests in order $order with $([int]($os.FreeVirtualMemory/1024)) MiB free commit"
        wsl.exe -d $Distribution -u root --exec systemd-run --quiet --wait --pipe --collect --same-dir `
            -p Delegate=yes -p DelegateSubgroup=observer @environment /usr/bin/python3 -I bench/m8/run.py `
            $Cli $M7Cli $Cache $OutputDirectory $size @order --seed $Seed
        if ($LASTEXITCODE -ne 0) { throw "Stopped at $size guests. Keep all evidence, including failures." }
    }
} finally {
    Pop-Location
}
