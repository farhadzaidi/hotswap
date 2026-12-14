# Removes hotswap from a Windows PC. Published with each release, so people can run, in PowerShell:
#
#   irm https://github.com/farhadzaidi/hotswap/releases/latest/download/uninstall.ps1 | iex
#
# With options:
#
#   & ([scriptblock]::Create((irm https://github.com/farhadzaidi/hotswap/releases/latest/download/uninstall.ps1))) -Purge
#
#   -Purge   also delete the saved accounts, the encryption key, and hotswap's files; they're
#            kept otherwise
#
# `hotswap uninstall` is the one place that knows how to take hotswap's setup down: this finds the
# installed hotswap.exe and runs it, which removes the hooks and the logon task and stops the
# daemon. Then it deletes the folder install.ps1 unpacked it into and takes that folder off the
# user's Path. Each app keeps the login it's using.
# Written for Windows PowerShell 5.1 and PowerShell 7. Everything runs inside one script block, so
# piped to iex it leaves nothing behind in the session, and it never calls exit, which would close
# the window.
& {
    [CmdletBinding()]
    param(
        [switch] $Purge
    )

    # ==== Configuration ==============================================================
    $AppName = 'hotswap'
    $ProgramName = 'hotswap.exe'
    # hotswap's install path, where install.ps1 puts it.
    $InstallFolder = Join-Path $env:LOCALAPPDATA 'Programs\hotswap'
    # Where hotswap keeps its settings and saved accounts, for when the program is already gone.
    $DataFolders = @(
        (Join-Path $env:APPDATA 'hotswap'),
        (Join-Path $env:LOCALAPPDATA 'hotswap')
    )
    # How long the daemon may take to exit and let go of hotswap.exe.
    $RemovalWaitSeconds = 30
    # ==== End of configuration =======================================================

    function Write-Line([string] $Text) { Write-Host $Text }

    # Tells running programs that the environment changed, so new terminals see the new Path.
    function Send-EnvironmentChange {
        if (-not ('Ship.Environment' -as [type])) {
            Add-Type -Namespace Ship -Name Environment -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint msg, UIntPtr wParam, string lParam, uint flags, uint timeout, out UIntPtr result);
'@
        }
        $result = [UIntPtr]::Zero
        # HWND_BROADCAST, WM_SETTINGCHANGE, SMTO_ABORTIFHUNG, five seconds.
        $null = [Ship.Environment]::SendMessageTimeout([IntPtr] 0xffff, 0x1A, [UIntPtr]::Zero, 'Environment', 2, 5000, [ref] $result)
    }

    # Takes $Folder off the user's Path, reading and writing it unexpanded so other entries stay
    # as they were.
    function Remove-FromUserPath([string] $Folder) {
        $key = Get-Item -LiteralPath 'HKCU:\Environment'
        $current = [string] $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        if (-not $current) { return }
        $entries = @($current -split ';' | Where-Object { $_ })
        $kept = @($entries | Where-Object { [Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') -ne $Folder.TrimEnd('\') })
        if ($kept.Count -eq $entries.Count) { return }
        Set-ItemProperty -LiteralPath 'HKCU:\Environment' -Name Path -Value ($kept -join ';') -Type $key.GetValueKind('Path')
        Send-EnvironmentChange
        Write-Line "Took $Folder off your Path."
    }

    # Deletes the install folder, retrying while the daemon that just stopped still holds the program.
    function Remove-InstallFolder {
        $deadline = (Get-Date).AddSeconds($RemovalWaitSeconds)
        while ($true) {
            try {
                Remove-Item -LiteralPath $InstallFolder -Recurse -Force -ErrorAction Stop
                Write-Line "Removed $InstallFolder."
                return $true
            } catch {
                if ((Get-Date) -ge $deadline) {
                    Write-Line "Couldn't remove $InstallFolder. Delete it once nothing is using hotswap.exe."
                    return $false
                }
                Start-Sleep -Milliseconds 500
            }
        }
    }

    function Show-LeftoverFolder {
        $found = @($DataFolders | Where-Object { Test-Path -LiteralPath $_ })
        if ($found.Count -eq 0) { return }
        Write-Line "$AppName's settings and saved accounts are still here:"
        $found | ForEach-Object { Write-Line "  $_" }
        if ($Purge) {
            Write-Line "To delete them with the encryption key, install $AppName again and run: $AppName uninstall --purge"
        }
    }

    $program = Join-Path $InstallFolder $ProgramName
    if (-not (Test-Path -LiteralPath $program)) {
        Write-Line "$AppName isn't installed."
        Remove-FromUserPath $InstallFolder
        Show-LeftoverFolder
        return
    }

    $arguments = @('uninstall')
    if ($Purge) { $arguments += '--purge' }
    & $program @arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Line "$AppName uninstall didn't finish, so $AppName is still installed. Run this again once you've fixed what it said."
        return
    }
    if (Remove-InstallFolder) {
        Remove-FromUserPath $InstallFolder
        Write-Line 'Done.'
    }
} @args
