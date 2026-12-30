# PowerShell 7. Trusted paths only. Use the original console to follow progress.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Cli,
    [Parameter(Mandatory)][string] $M12Cli,
    [Parameter(Mandatory)][string] $M8Cli,
    [Parameter(Mandatory)][string] $NativeCli,
    [Parameter(Mandatory)][string] $Cache,
    [Parameter(Mandatory)][string] $OutputDirectory,
    [string] $Distribution = 'Ubuntu',
    [ValidateSet(4,6,8)][int[]] $Levels = @(4,6,8),
    [ValidateSet(1,2,3,4)][int[]] $Rounds = @(1,2,3,4),
    [ValidateSet(5,17)][int] $Seed = 5
)
$ErrorActionPreference = 'Stop'
if (-not ('PageRoostPower' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class PageRoostPower {
    [DllImport("kernel32.dll")]
    private static extern bool GetSystemPowerStatus([Out] byte[] status);
    public static int AC() {
        var status = new byte[12];
        return GetSystemPowerStatus(status) ? status[0] : -1;
    }
}
'@
}
function Get-HostCounters {
    foreach ($name in '% Processor Performance','Processor Frequency','% Processor Time') {
        $counter = [System.Diagnostics.PerformanceCounter]::new('Processor Information',$name,'_Total',$true)
        $null = $counter.NextValue()
        $counter
    }
}

Push-Location -LiteralPath (Join-Path $PSScriptRoot '..')
try {
    $paths = @($Cli,$M12Cli,$M8Cli,$NativeCli,$Cache,$OutputDirectory)
    foreach ($value in ($paths + $Distribution)) {
        if ($value -notmatch '^[A-Za-z0-9_./-]+$') { throw "Use simple paths without spaces" }
    }
    $out = [IO.Directory]::CreateDirectory((Join-Path $PWD $OutputDirectory)).FullName
    $counters = @(Get-HostCounters)
    foreach ($size in $Levels) {
        foreach ($number in $Rounds) {
            $attempt = 1
            while ($true) {
                $block = Join-Path $out "n$size-r$number-a$attempt"
                if (Test-Path -LiteralPath "$block/complete") { break }
                if (Test-Path -LiteralPath "$block/failed") { $attempt++; continue }
                if ((Test-Path -LiteralPath $block) -or (Test-Path -LiteralPath "$block.csv")) {
                    throw "Ambiguous earlier run at $block"
                }
                break
            }
            if (Test-Path -LiteralPath "$block/complete") { continue }
            # Reserve 2 GiB in addition to the enforced Linux fleet limit.
            $requiredKiB = (@{4=5120;6=7168;8=8192}[$size]+2048)*1024
            $deadline = (Get-Date).AddSeconds(300)
            do {
                if ([PageRoostPower]::AC() -ne 1) { throw "AC power required" }
                $os = Get-CimInstance Win32_OperatingSystem
                if ($os.FreeVirtualMemory -ge $requiredKiB -and $os.FreePhysicalMemory -ge $requiredKiB) { break }
                if ((Get-Date) -ge $deadline) { throw 'Insufficient Windows memory for fleet and reserve' }
                Start-Sleep -Seconds 5
            } while ($true)

            Write-Output "Launching $size guests, round $number, attempt $attempt on AC"
            $arguments = @('-d',$Distribution,'-u','root','--exec','systemd-run','--quiet','--wait',
                '--pipe','--collect','--same-dir','-p','Delegate=yes','-p','DelegateSubgroup=observer',
                '/usr/bin/python3','-I','bench/m13/run.py') + $paths + @($size,$number,$attempt,'--seed',$Seed)
            $log = [IO.StreamWriter]::new("$block.csv",$false)
            $log.AutoFlush = $true
            $log.WriteLine("epoch_ms,ac,performance_pct,frequency_mhz,busy_pct")
            try {
                $process = Start-Process -FilePath wsl.exe -ArgumentList $arguments -PassThru -WindowStyle Hidden -WorkingDirectory $PWD -RedirectStandardOutput "$block.stdout" -RedirectStandardError "$block.stderr"
                $offset = 0
                do {
                    $ac = [PageRoostPower]::AC()
                    if ($ac -ne 1) { [IO.File]::WriteAllText("$block.offline","AC lost") }
                    $values = foreach ($counter in $counters) {
                        $counter.NextValue().ToString('F3',[Globalization.CultureInfo]::InvariantCulture)
                    }
                    $log.WriteLine("$([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()),$ac,$($values -join ',')")
                    $lines = @(Get-Content -LiteralPath "$block.stdout")
                    if ($lines.Count -gt $offset) {
                        $lines | Select-Object -Skip $offset
                        $offset = $lines.Count
                    }
                } while (-not $process.WaitForExit(500))
                $process.WaitForExit()
                $ac = [PageRoostPower]::AC()
                if ($ac -ne 1) { [IO.File]::WriteAllText("$block.offline","AC lost") }
            } finally {
                $log.Dispose()
            }
            if ($process.ExitCode -ne 0 -or !(Test-Path -LiteralPath "$block/finished")) {
                Get-Content -LiteralPath "$block.stderr" -Tail 25
                throw "Stopped at $block. Preserve the evidence."
            }
            if (Test-Path -LiteralPath "$block.offline") {
                Set-Content -LiteralPath "$block/failed" -Value "AC lost"
                throw 'Connect AC power and repeat this block'
            }
            Set-Content -LiteralPath "$block/complete" -Value 'ok'
            Write-Output "Validated AC through $size guests, round $number"
        }
    }
} finally {
    foreach ($counter in $counters) { $counter.Dispose() }
    Pop-Location
}
