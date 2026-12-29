# Run from Windows against trusted, already-built artifacts in WSL.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Cli,
    [Parameter(Mandatory)][string] $Cache,
    [Parameter(Mandatory)][string] $OutputDirectory,
    [string] $Distribution = 'Ubuntu',
    [ValidateSet('P','Q')][string] $Candidate = 'Q',
    [switch] $Extended,
    [ValidateSet(5,17)][int] $Seed = 5
)
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath (Join-Path $PSScriptRoot '..')
try {
    $levels = if ($Extended) { 8 } else { 8,4,6 }
    $cycles = if ($Extended) { 8 } else { 2 }
    foreach ($size in $levels) {
        $order = if ($size -eq 4) { @($Candidate, 'B') } else { @('B', $Candidate) }
        if ($Seed -eq 17) { [array]::Reverse($order) }
        foreach ($arm in $order) {
            # WSL may need time to release commit from the previous fleet.
            $deadline = (Get-Date).AddMinutes(3)
            do {
                $os = Get-CimInstance Win32_OperatingSystem
                $ready = $os.FreeVirtualMemory -ge 10485760 -and $os.FreePhysicalMemory -ge 10485760
                if ($ready) { break }
                if ((Get-Date) -ge $deadline) { throw 'Insufficient Windows memory for the fleet and reserve' }
                Start-Sleep -Seconds 5
            } while ($true)
            Write-Output "Launching $size guests, arm $arm, Windows free commit $([int]($os.FreeVirtualMemory/1024)) MiB"
            wsl.exe -d $Distribution -u root --exec systemd-run --quiet --wait --pipe --collect --same-dir `
                -p Delegate=yes -p DelegateSubgroup=observer /usr/bin/python3 -I bench/m6/run.py `
                $Cli $Cache $OutputDirectory $size $arm --seed $Seed --cycles $cycles
            if ($LASTEXITCODE -ne 0) { throw "Trial failed at $size guests, arm $arm" }
        }
    }
} finally {
    Pop-Location
}
