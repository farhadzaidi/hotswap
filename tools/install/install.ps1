# Installs hotswap on a Windows PC, or updates it to the latest release, and sets it up. Published
# with each release, so people can run, in PowerShell:
#
#   irm https://github.com/farhadzaidi/hotswap/releases/latest/download/install.ps1 | iex
#
# With options:
#
#   & ([scriptblock]::Create((irm https://github.com/farhadzaidi/hotswap/releases/latest/download/install.ps1))) -NoSetup
#
#   -NoSetup        only put hotswap in place; leave `hotswap install` to you
#   -NoModifyPath   don't add the install folder to your Path; say what to add instead
#
# It downloads the latest release's .zip for this PC into a temporary folder, checks it against
# the release's SHA256SUMS, and unpacks it into %LOCALAPPDATA%\Programs\hotswap, then puts that folder
# on the user's Path (no administrator needed); `hotswap uninstall` takes it off. Then it runs
# `hotswap install` from there, which points the hooks and the logon task at that path and starts the
# daemon through the logon task, or after an update restarts it with the new version.
# Run again, it updates the same way, or says it's up to date.
#
# Written for Windows PowerShell 5.1 and PowerShell 7. Everything runs inside one script
# block, so piped to iex it leaves nothing behind in the session, and it never calls exit,
# which would close the window.
& {
    [CmdletBinding()]
    param(
        [switch] $NoSetup,
        [switch] $NoModifyPath
    )
    $ErrorActionPreference = 'Stop'
    # Windows PowerShell's progress bar slows downloads down many times over.
    $ProgressPreference = 'SilentlyContinue'

    # ==== Configuration ==========================================================
    # File names may hold {version} and {arch} (x64 or arm64).
    $AppName = 'hotswap'
    $ReleasesDefault = 'https://github.com/farhadzaidi/hotswap/releases'
    # What comes before the version in a release tag.
    $TagPrefix = 'v'
    # An environment variable that points the script at a local copy of the releases, for tests.
    $ReleasesOverrideVar = 'HOTSWAP_RELEASES_URL'
    # A file every release holds, whose name carries the version.
    $VersionAnchor = 'hotswap-{version}-macos-universal.tar.gz'
    # ship's archive: one top folder holding the program.
    $ZipFile = 'hotswap-{version}-windows-{arch}.zip'
    $ProgramName = 'hotswap.exe'
    # Where hotswap goes. `hotswap install`, run from here, points the hooks and the logon task here,
    # so an update in place keeps them.
    $InstallFolder = Join-Path $env:LOCALAPPDATA 'Programs\hotswap'
    # Architectures with builds.
    $Architectures = @('x64', 'arm64')
    # Windows 10's first build; 0 for no check.
    $MinimumBuild = 10240
    # Whether to run `hotswap install` once hotswap is in place, so this one command sets
    # everything up and an update restarts the daemon. $false leaves it to the person; -NoSetup
    # does that for one run.
    $RunSetup = $true
    # ==== End of configuration ===================================================

    function Write-Line([string] $Text) { Write-Host $Text }

    function Format-Name([string] $Template, [string] $Version, [string] $Arch) {
        $Template.Replace('{version}', $Version).Replace('{arch}', $Arch)
    }

    # The installed copy's version from its `hotswap <version>` line, or '' for a copy too old to
    # have --version.
    function Get-InstalledVersion([string] $Program) {
        $said = & $Program --version 2>$null | Select-Object -First 1
        if ("$said".Trim() -match '^hotswap (\d+(\.\d+)*)$') { return $Matches[1] }
        return ''
    }

    # Unpacks the .zip's top folder into InstallFolder. A running program can be renamed but not
    # replaced, so old files are moved aside first and deleted on the next run. Returns $false
    # when the installed program is already this build.
    function Install-Zip([string] $Zip) {
        $unpacked = Join-Path $work 'unpacked'
        Expand-Archive -LiteralPath $Zip -DestinationPath $unpacked
        $top = @(Get-ChildItem -LiteralPath $unpacked)
        $source = if ($top.Count -eq 1 -and $top[0].PSIsContainer) { $top[0].FullName } else { $unpacked }
        $new = Join-Path $source $ProgramName
        if (-not (Test-Path -LiteralPath $new)) {
            throw "The download doesn't hold $ProgramName where expected."
        }
        $current = Join-Path $InstallFolder $ProgramName
        if ((Test-Path -LiteralPath $current) -and
            (Get-FileHash -LiteralPath $current).Hash -eq (Get-FileHash -LiteralPath $new).Hash) {
            return $false
        }
        $null = New-Item -ItemType Directory -Force -Path $InstallFolder
        Get-ChildItem -LiteralPath $InstallFolder -Filter '*.old' -Recurse -ErrorAction SilentlyContinue |
            Remove-Item -Force -ErrorAction SilentlyContinue
        foreach ($file in (Get-ChildItem -LiteralPath $source -Recurse -File)) {
            $target = Join-Path $InstallFolder $file.FullName.Substring($source.Length).TrimStart('\', '/')
            $null = New-Item -ItemType Directory -Force -Path (Split-Path $target)
            if (Test-Path -LiteralPath $target) { Move-Item -LiteralPath $target -Destination "$target.old" -Force }
            Copy-Item -LiteralPath $file.FullName -Destination $target
        }
        return $true
    }

    # Tells running programs that the environment changed, so terminals opened from now on
    # see the new Path.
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

    # Adds $Folder to the user's Path, once. The value is read and written unexpanded, so
    # entries like %USERPROFILE%\bin stay as they were. Returns whether it changed anything.
    function Add-ToUserPath([string] $Folder) {
        $key = Get-Item -LiteralPath 'HKCU:\Environment'
        $current = [string] $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        $entries = @($current -split ';' | Where-Object { $_ })
        $expanded = $entries | ForEach-Object { [Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') }
        if ($expanded -contains $Folder.TrimEnd('\')) { return $false }
        $kind = if ($current) { $key.GetValueKind('Path') } else { [Microsoft.Win32.RegistryValueKind]::ExpandString }
        Set-ItemProperty -LiteralPath 'HKCU:\Environment' -Name Path -Value (($entries + $Folder) -join ';') -Type $kind
        Send-EnvironmentChange
        return $true
    }

    $work = $null
    try {
        if ([Environment]::OSVersion.Version.Build -lt $MinimumBuild) {
            throw "$AppName needs a newer version of Windows."
        }
        $Releases = [Environment]::GetEnvironmentVariable($ReleasesOverrideVar)
        if (-not $Releases) { $Releases = $ReleasesDefault }

        # The PC's own architecture, which an emulated PowerShell doesn't report.
        $native = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment').PROCESSOR_ARCHITECTURE
        $arch = switch ($native) {
            'AMD64' { 'x64' }
            'ARM64' { 'arm64' }
            default { $native }
        }
        if ($Architectures -notcontains $arch) {
            throw "$AppName runs on $($Architectures -join ' and ') PCs, and this one is $native."
        }

        $work = Join-Path ([IO.Path]::GetTempPath()) ('install-' + [Guid]::NewGuid().ToString('N'))
        $null = New-Item -ItemType Directory -Path $work

        Write-Line 'Finding the latest release...'
        $sums = Join-Path $work 'SHA256SUMS'
        try {
            Invoke-WebRequest -UseBasicParsing -Uri "$Releases/latest/download/SHA256SUMS" -OutFile $sums
        } catch {
            throw "Couldn't reach GitHub to find the latest release. Check your connection and try again."
        }
        $anchor = '^[0-9a-fA-F]{64} [ *]' + [regex]::Escape($VersionAnchor).Replace('\{version}', '([0-9][0-9.]*)') + '$'
        $version = Get-Content -LiteralPath $sums |
            ForEach-Object { if ($_ -match $anchor) { $Matches[1] } } |
            Select-Object -First 1
        if (-not $version) { throw "The latest release doesn't list $AppName's files. Try again later." }
        Write-Line "The latest release is $AppName $version."

        $program = Join-Path $InstallFolder $ProgramName
        $existed = Test-Path -LiteralPath $program
        $installed = if ($existed) { Get-InstalledVersion $program } else { '' }
        if ($installed) {
            if ($installed -eq $version) {
                Write-Line "$AppName $version is already up to date."
                return
            }
            if ([version] $installed -gt [version] $version) {
                Write-Line "$AppName $installed is installed, which is newer than the latest release, $version."
                return
            }
        }

        $file = Format-Name $ZipFile $version $arch
        $path = Join-Path $work $file
        Write-Line "Downloading $file..."
        try {
            Invoke-WebRequest -UseBasicParsing -Uri "$Releases/download/$TagPrefix$version/$file" -OutFile $path
        } catch {
            throw "Couldn't download $file. Check your connection and try again."
        }
        $expected = Get-Content -LiteralPath $sums |
            ForEach-Object { $fields = $_ -split '\s+', 2; if ($fields.Count -eq 2 -and $fields[1].TrimStart('*') -eq $file) { $fields[0] } } |
            Select-Object -First 1
        $actual = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
        if (-not $expected -or $expected -ne $actual) {
            throw "$file doesn't match the release's SHA256SUMS, so it wasn't installed. Try again later."
        }

        Write-Line "Installing $AppName..."
        if (-not (Install-Zip $path)) {
            Write-Line "$AppName $version is already up to date."
            return
        }
        if (-not (Test-Path -LiteralPath $program)) { throw "$AppName wasn't installed. Its program isn't in $InstallFolder." }
        if ($installed) {
            # The arrow is written by its code, since this file stays ASCII for Windows PowerShell.
            Write-Line "Updated $AppName $installed $([char] 0x2192) $version."
        } elseif ($existed) {
            Write-Line "Updated $AppName to $version."
        } else {
            Write-Line "Installed $AppName $version at $program."
        }

        $onPath = @($env:Path -split ';' | ForEach-Object { $_.TrimEnd('\') }) -contains $InstallFolder.TrimEnd('\')
        if ($NoModifyPath) {
            if (-not $onPath) { Write-Line "To run $AppName from a terminal, add $InstallFolder to your Path." }
        } elseif (Add-ToUserPath $InstallFolder) {
            Write-Line "Added $InstallFolder to your Path. Open a new terminal to run $AppName there."
        }
        # So `hotswap install` sees it there and doesn't ask for it again.
        if (-not $NoModifyPath -and -not $onPath) { $env:Path = "$env:Path;$InstallFolder" }

        if (-not $RunSetup -or $NoSetup) {
            Write-Line "To set $AppName up (the hooks and the background service), run: $AppName install"
        } else {
            Write-Line "Setting $AppName up with $AppName install..."
            & $program install
            if ($LASTEXITCODE -ne 0) {
                throw "$AppName is in place, but $AppName install didn't finish. Run $AppName install again once you've fixed what it said."
            }
        }
    } catch {
        Write-Line $_.Exception.Message
    } finally {
        if ($work -and (Test-Path -LiteralPath $work)) {
            Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
} @args
