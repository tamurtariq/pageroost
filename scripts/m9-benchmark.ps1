# Trusted Linux paths. Reserve the eight PageRoost slots before starting.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Cli,
    [Parameter(Mandatory)][string] $M8Cli,
    [Parameter(Mandatory)][string] $NativeCli,
    [Parameter(Mandatory)][string] $Cache,
    [Parameter(Mandatory)][string] $OutputDirectory,
    [string] $Distribution = 'Ubuntu',
    [ValidateSet(4,6,8)][int[]] $Levels = @(8,4,6),
    [ValidateSet(1,2,3)][int] $FirstRound = 1,
    [ValidateSet(5,17)][int] $Seed = 5
)
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath (Join-Path $PSScriptRoot '..')
try {
    foreach ($size in $Levels) {
        foreach ($number in $FirstRound..3) {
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
            Write-Output "Launching round $number with $size guests with $([int]($os.FreeVirtualMemory/1024)) MiB free commit"
            wsl.exe -d $Distribution -u root --exec systemd-run --quiet --wait --pipe --collect --same-dir `
                -p Delegate=yes -p DelegateSubgroup=observer /usr/bin/python3 -I bench/m9/run.py `
                $Cli $M8Cli $NativeCli $Cache $OutputDirectory $size $number --seed $Seed
            if ($LASTEXITCODE -ne 0) { throw "Stopped at $size guests. Keep all evidence, including failures." }
        }
        $FirstRound = 1
    }
} finally {
    Pop-Location
}
