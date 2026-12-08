<#
.SYNOPSIS
Start BeeK on the current user's desktop or report its process status as JSON.
.EXAMPLE
beekctl start
.EXAMPLE
beekctl status -SessionId 2
#>
[CmdletBinding()]
param([Parameter(Position=0)][ValidateSet('start','status')][string]$Command = 'start', [int]$SessionId = 0)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

function Get-BeeKDesktop {
    $here = (Get-Process -Id $PID).SessionId
    if ($here -gt 0 -and ($SessionId -eq 0 -or $SessionId -eq $here)) { return $here }
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $sessions = @(Get-CimInstance Win32_Process -Filter "Name='explorer.exe'" |
        Where-Object { $_.SessionId -gt 0 -and ($SessionId -eq 0 -or $_.SessionId -eq $SessionId) } |
        Where-Object { (Invoke-CimMethod -InputObject $_ -MethodName GetOwnerSid).Sid -eq $sid } |
        Select-Object -ExpandProperty SessionId -Unique)
    if ($sessions.Count -eq 0) { throw 'No logged-in Explorer desktop for the calling account.' }
    if ($sessions.Count -gt 1) { throw 'Multiple desktops for this account. Specify -SessionId.' }
    return $sessions[0]
}

function Get-BeeKInstance([int]$desktop) {
    # Validate the process creation time too. A stale record can point to a reused PID.
    $record = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) "BeeK\instance-$desktop.json"
    if (![IO.File]::Exists($record)) { return }
    try {
        $owner = [IO.File]::ReadAllText($record) | ConvertFrom-Json
        if ($owner.version -ne 1 -or $owner.identity.session -ne $desktop) { return }
        $process = Get-Process -Id $owner.identity.pid -ErrorAction SilentlyContinue
        if ($process -and $process.ProcessName -eq 'beek' -and $process.SessionId -eq $desktop -and
            $process.StartTime.ToFileTimeUtc() -eq $owner.identity.created) { return $process.Id }
    } catch [IO.FileNotFoundException] {
        return
    }
}

function Get-BeeKLaunch {
    $exe = Join-Path $PSScriptRoot 'beek.exe'
    $working = $PSScriptRoot
    if (![IO.File]::Exists($exe)) {
        $link = Join-Path ([Environment]::GetFolderPath('Programs')) 'BeeK.lnk'
        if (![IO.File]::Exists($link)) { throw 'BeeK shortcut missing. Install BeeK or use beekctl beside the portable executable.' }
        $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
        $exe = $shortcut.TargetPath
        $working = $shortcut.WorkingDirectory
        if (!$working) { $working = [IO.Path]::GetDirectoryName($exe) }
    }
    if ([IO.Path]::GetFileName($exe) -ne 'beek.exe' -or ![IO.File]::Exists($exe) -or
        ![IO.File]::Exists((Join-Path ([IO.Path]::GetDirectoryName($exe)) 'beek-selection-host.exe'))) {
        throw 'BeeK executable or its selection helper is missing.'
    }
    return @{ Exe = $exe; Working = $working }
}

function Start-BeeKDesktop([int]$desktop) {
    $launch = Get-BeeKLaunch
    $registered = $false
    try {
        if ((Get-Process -Id $PID).SessionId -eq $desktop) {
            Start-Process -FilePath $launch.Exe -WorkingDirectory $launch.Working
        } else {
            $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
            $principal = New-ScheduledTaskPrincipal -UserId $identity.User.Value -LogonType Interactive -RunLevel Limited
            $action = New-ScheduledTaskAction -Execute $launch.Exe -WorkingDirectory $launch.Working
            $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero)
            $task = 'BeeK-Start-' + [Guid]::NewGuid().ToString('N')
            $null = Register-ScheduledTask -TaskName $task -Principal $principal -Action $action -Settings $settings
            $registered = $true
            $scheduler = New-Object -ComObject 'Schedule.Service'
            $scheduler.Connect()
            $null = $scheduler.GetFolder('\').GetTask($task).RunEx($null, 4, $desktop, $identity.Name)
        }
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            $instance = Get-BeeKInstance $desktop
            if ($instance) { return $instance }
            Start-Sleep -Milliseconds 150
        } while ($timer.Elapsed.TotalSeconds -lt 12)
        throw 'BeeK did not register a desktop process within 12 seconds.'
    } finally {
        if ($registered) { Unregister-ScheduledTask -TaskName $task -Confirm:$false }
    }
}

try {
    $desktop = Get-BeeKDesktop
    $instance = Get-BeeKInstance $desktop
    $started = $false
    if ($Command -eq 'start' -and !$instance) {
        $instance = Start-BeeKDesktop $desktop
        $started = $true
    }
    $state = if ($instance) { 'running' } else { 'stopped' }
    [ordered]@{ state = $state; pid = $instance; sessionId = $desktop; started = $started } | ConvertTo-Json -Compress
    exit 0
} catch {
    [ordered]@{ state = 'error'; message = $_.Exception.Message } | ConvertTo-Json -Compress
    exit 1
}
