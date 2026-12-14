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
# It finds the installed hotswap.exe and runs `hotswap uninstall`, which removes everything: the
# hooks, the logon task, and the daemon, then the folder install.ps1 unpacked it into, once it has
# exited, and that folder's entry on the user's Path. Each app keeps the login it's using.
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
    # ==== End of configuration =======================================================

    function Write-Line([string] $Text) { Write-Host $Text }

    function Show-LeftoverFolder {
        $found = @($DataFolders | Where-Object { Test-Path -LiteralPath $_ })
        if ($found.Count -eq 0) { return }
        Write-Line "$AppName's settings and saved accounts are still here:"
        $found | ForEach-Object { Write-Line "  $_" }
        if ($Purge) {
            Write-Line "To delete them with the encryption key, install $AppName again and run: $AppName uninstall --purge"
        }
    }

    # The installed hotswap: the one in the install folder, else the one on the Path.
    $program = Join-Path $InstallFolder $ProgramName
    if (-not (Test-Path -LiteralPath $program)) {
        $found = Get-Command $ProgramName -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        $program = if ($found) { $found.Source } else { $null }
    }
    if (-not $program) {
        Write-Line "$AppName isn't installed."
        Show-LeftoverFolder
        return
    }

    $arguments = @('uninstall')
    if ($Purge) { $arguments += '--purge' }
    & $program @arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Line "$AppName uninstall didn't finish. Run this again once you've fixed what it said."
    }
} @args
