[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Prepare', 'Complete', 'Restore', 'Recover')]
    [string]$Action,
    [Parameter(Mandatory)][string]$DataDir,
    [int]$OwnerPid,
    [string]$ProxyTarget,
    [string]$PacTarget
)

$ErrorActionPreference = 'Stop'
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$taskName = "CVR Proxy Recovery ($sid) $(Split-Path -Leaf $DataDir)"
$key = 'Software\Microsoft\Windows\CurrentVersion\Internet Settings'
$recordPath = Join-Path $DataDir 'proxy-recovery.json'
$readyPath = Join-Path $DataDir 'proxy-recovery-monitor.json'
$locations = [ordered]@{
    ProxyEnable              = $key
    ProxyServer              = $key
    ProxyOverride            = $key
    AutoConfigURL            = $key
    DefaultConnectionSettings = "$key\Connections"
    SavedLegacySettings       = "$key\Connections"
}
$mutex = [Threading.Mutex]::new($false, "Local\$taskName")

function Read-Json([string]$Path) {
    if ([IO.File]::Exists($Path)) {
        Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    }
}

function Write-Json([string]$Path, $Value) {
    $temporary = "$Path.$PID.tmp"
    [IO.File]::WriteAllText($temporary, ($Value | ConvertTo-Json -Depth 7 -Compress))
    if ([IO.File]::Exists($Path)) {
        [IO.File]::Replace($temporary, $Path, [NullString]::Value)
    } else {
        [IO.File]::Move($temporary, $Path)
    }
}

function Invoke-Locked([scriptblock]$Operation) {
    try {
        $locked = $mutex.WaitOne(5000)
    } catch [Threading.AbandonedMutexException] {
        $locked = $true
    }
    if (-not $locked) { throw 'Timed out waiting for the proxy recovery lock.' }
    try { & $Operation } finally { $mutex.ReleaseMutex() }
}

function Get-ProxySnapshot {
    $snapshot = [ordered]@{}
    foreach ($name in $locations.Keys) {
        $registryKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($locations[$name])
        if ($null -eq $registryKey) {
            $snapshot[$name] = $null
            continue
        }
        try {
            $value = $registryKey.GetValue($name, $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            if ($null -eq $value) {
                $snapshot[$name] = $null
                continue
            }
            $kind = $registryKey.GetValueKind($name).ToString()
            if ($kind -eq 'Binary') { $value = [Convert]::ToBase64String($value) }
            $snapshot[$name] = @{ kind = $kind; value = $value }
        } finally { $registryKey.Dispose() }
    }
    $snapshot.connections = @()
    $registryKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("$key\Connections")
    if ($null -ne $registryKey) {
        try {
            $snapshot.connections = @(
                foreach ($name in $registryKey.GetValueNames()) {
                    if ($name -notin 'DefaultConnectionSettings', 'SavedLegacySettings' -and
                        $registryKey.GetValueKind($name) -eq [Microsoft.Win32.RegistryValueKind]::Binary) {
                        @{ name = $name; value = [Convert]::ToBase64String($registryKey.GetValue($name)) }
                    }
                }
            )
        } finally { $registryKey.Dispose() }
    }
    [pscustomobject]$snapshot
}

function Set-ProxySnapshot($Snapshot, $Current, $Record) {
    foreach ($name in $locations.Keys) {
        $registryKey = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($locations[$name])
        try {
            $entry = $Snapshot.$name
            if ($null -eq $entry) {
                $registryKey.DeleteValue($name, $false)
                continue
            }
            $value = switch ($entry.kind) {
                'Binary' { ,([Convert]::FromBase64String($entry.value)) }
                'DWord' { [int]$entry.value }
                'QWord' { [long]$entry.value }
                'MultiString' { ,([string[]]$entry.value) }
                default { [string]$entry.value }
            }
            $registryKey.SetValue($name, $value, [Microsoft.Win32.RegistryValueKind]$entry.kind)
        } finally { $registryKey.Dispose() }
    }
    if ($Current.connections.Count -gt 0) {
        $registryKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("$key\Connections", $true)
        try {
            foreach ($connection in $Current.connections) {
                $applied = $Record.applied.connections | Where-Object name -EQ $connection.name | Select-Object -First 1
                if ($Record.applied) {
                    if (-not $applied -or $applied.value -cne $connection.value) { continue }
                } else {
                    $bytes = [Convert]::FromBase64String($connection.value)
                    $target = if ($Record.pac) { $Record.pac } else { $Record.proxy }
                    if (-not $target -or -not [Text.Encoding]::UTF8.GetString($bytes).Contains($target)) { continue }
                }
                $original = $Snapshot.connections | Where-Object name -EQ $connection.name | Select-Object -First 1
                if ($original) {
                    $registryKey.SetValue($connection.name, [Convert]::FromBase64String($original.value), [Microsoft.Win32.RegistryValueKind]::Binary)
                } else {
                    $registryKey.DeleteValue($connection.name, $false)
                }
            }
        } finally { $registryKey.Dispose() }
    }
    if (-not ('CvrWinInet' -as [type])) {
        Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class CvrWinInet {
    [DllImport("wininet.dll", SetLastError=true)]
    public static extern bool InternetSetOption(IntPtr h, int option, IntPtr buffer, int length);
}
"@
    }
    foreach ($option in 95, 37) {
        if (-not [CvrWinInet]::InternetSetOption([IntPtr]::Zero, $option, [IntPtr]::Zero, 0)) {
            throw "WinINet refresh failed ($option)."
        }
    }
}

function Test-SameEntry($First, $Second) {
    $First.kind -ceq $Second.kind -and [string]$First.value -ceq [string]$Second.value
}

function Test-SameProxy($First, $Second) {
    foreach ($name in 'ProxyEnable', 'ProxyServer', 'ProxyOverride', 'AutoConfigURL', 'DefaultConnectionSettings') {
        if (-not (Test-SameEntry $First.$name $Second.$name)) { return $false }
    }
    return $true
}

function Test-OwnsProxy($Record, $Current) {
    if ($null -ne $Record.applied) {
        if (-not $Record.restoring) { return Test-SameProxy $Record.applied $Current }
        foreach ($name in 'ProxyEnable', 'ProxyServer', 'ProxyOverride', 'AutoConfigURL', 'DefaultConnectionSettings') {
            if (-not (Test-SameEntry $Current.$name $Record.applied.$name) -and
                -not (Test-SameEntry $Current.$name $Record.original.$name)) { return $false }
        }
        return $true
    }
    $manual = [int]$Current.ProxyEnable.value -eq 1
    $pac = [bool]$Current.AutoConfigURL.value
    if ($Current.DefaultConnectionSettings.value) {
        $connection = [Convert]::FromBase64String($Current.DefaultConnectionSettings.value)
        if ($connection.Length -ge 12) {
            $flags = [BitConverter]::ToUInt32($connection, 8)
            $manual = ($flags -band 2) -ne 0
            $pac = ($flags -band 4) -ne 0
        }
    }
    if ($Record.pac) {
        return $pac -and [string]$Current.AutoConfigURL.value -ceq $Record.pac -and -not $manual
    }
    return $manual -and [string]$Current.ProxyServer.value -ceq $Record.proxy -and -not $pac
}

function Get-Owner($Record) {
    if ($null -eq $Record) { return }
    $owner = Get-Process -Id $Record.pid -ErrorAction SilentlyContinue
    if ($null -ne $owner -and $owner.StartTime.ToUniversalTime().Ticks.ToString() -eq $Record.started) {
        $owner
    }
}

function Get-CurrentOwner {
    $owner = Get-Process -Id $OwnerPid
    @{ pid = $owner.Id; started = $owner.StartTime.ToUniversalTime().Ticks.ToString() }
}

function Restore-OwnedProxy([switch]$OnlyStale) {
    Invoke-Locked {
        $record = Read-Json $recordPath
        if ($null -eq $record -or ($OnlyStale -and (Get-Owner $record))) { return }
        $current = Get-ProxySnapshot
        if (Test-OwnsProxy $record $current) {
            if (-not $record.applied) { $record.applied = $current }
            if (-not $record.restoring) {
                $record | Add-Member -NotePropertyName restoring -NotePropertyValue $true -Force
                Write-Json $recordPath $record
            }
            Set-ProxySnapshot $record.original $current $record
        }
        [IO.File]::Delete($recordPath)
    }
}

function Remove-LegacyRecoveryTask {
    $task = Get-ScheduledTask -TaskName $taskName -TaskPath '\' -ErrorAction SilentlyContinue
    if ($task -and $task.Actions.Count -eq 1 -and
        $task.Actions[0].Arguments -like '--proxy-recovery-watch *') {
        Stop-ScheduledTask -InputObject $task -ErrorAction SilentlyContinue
        Unregister-ScheduledTask -InputObject $task -Confirm:$false
    }
    Invoke-Locked { [IO.File]::Delete($readyPath) }
}

try {
    switch ($Action) {
        'Prepare' {
            $owner = Get-CurrentOwner
            Invoke-Locked {
                $current = Get-ProxySnapshot
                $previous = Read-Json $recordPath
                $original = $current
                if ($previous -and (Test-OwnsProxy $previous $current)) { $original = $previous.original }
                Write-Json $recordPath @{
                    pid = $owner.pid; started = $owner.started; original = $original
                    proxy = $ProxyTarget; pac = $PacTarget; applied = $null
                }
            }
        }
        'Complete' {
            Invoke-Locked {
                $record = Read-Json $recordPath
                if ($record -and (Test-OwnsProxy $record (Get-ProxySnapshot))) {
                    $record.applied = Get-ProxySnapshot
                    Write-Json $recordPath $record
                }
            }
        }
        'Restore' { Restore-OwnedProxy }
        'Recover' {
            try { Remove-LegacyRecoveryTask }
            finally { Restore-OwnedProxy -OnlyStale }
        }
    }
} finally { $mutex.Dispose() }
