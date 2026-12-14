# Runs a cmd.exe command in the logged-on user's console session, from a session that has none (SSH),
# waits until it ends, prints what it wrote, and exits with its exit code. A one-time scheduled task
# carries the command into the console session. It goes through the Task Scheduler's COM interface,
# because a standard user's SSH session can't reach the ScheduledTasks cmdlets' CIM server.
#
#   .\console.ps1 -Command 'cmdkey /list' -Minutes 10
param(
    [Parameter(Mandatory)][string]$Command,
    [int]$Minutes = 10
)
$ErrorActionPreference = 'Stop'

$taskAction = 0                # TASK_ACTION_EXEC
$interactiveToken = 3          # TASK_LOGON_INTERACTIVE_TOKEN: the user's console session
$createOrUpdate = 6
$notYetRun = 0x41303           # SCHED_S_TASK_HAS_NOT_RUN
$running = 4                   # TASK_STATE_RUNNING

# An SSH session's TEMP can be a short 8.3 path (a profile folder with a space), which Windows
# PowerShell's Remove-Item refuses; GetTempPath gives the long one.
$log = Join-Path ([IO.Path]::GetTempPath()) "hotswap-console-$([guid]::NewGuid()).log"
$scheduler = New-Object -ComObject Schedule.Service
$scheduler.Connect()
$folder = $scheduler.GetFolder('\')
$definition = $scheduler.NewTask(0)
$definition.Principal.LogonType = $interactiveToken
$definition.Settings.ExecutionTimeLimit = "PT$($Minutes)M"
$action = $definition.Actions.Create($taskAction)
$action.Path = "$env:SystemRoot\System32\cmd.exe"
# `/s /c "…"` runs what is between the outer quotes as it is.
$action.Arguments = "/s /c `"$Command > `"$log`" 2>&1`""
$action.WorkingDirectory = $env:USERPROFILE

$name = "hotswap-console-$([guid]::NewGuid())"
$task = $folder.RegisterTaskDefinition($name, $definition, $createOrUpdate, $null, $null, $interactiveToken)
try {
    $task.Run($null) | Out-Null
    $deadline = (Get-Date).AddMinutes($Minutes + 1)
    while ($folder.GetTask($name).LastTaskResult -eq $notYetRun -or $folder.GetTask($name).State -eq $running) {
        if ((Get-Date) -gt $deadline) { throw "The command didn't end within $Minutes minutes." }
        Start-Sleep -Milliseconds 500
    }
    $result = $folder.GetTask($name).LastTaskResult
}
finally {
    $folder.DeleteTask($name, 0)
}
if (Test-Path $log) {
    Get-Content -Encoding UTF8 $log
    # After `hotswap uninstall`, the PowerShell that removes the install folder can hold the log a while.
    Remove-Item $log -ErrorAction SilentlyContinue
}
exit $result
