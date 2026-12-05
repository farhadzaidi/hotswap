# Finishes the Windows test VM that create.sh builds. Runs once, from the seed ISO, at the admin's first
# logon: installs the drivers on a virtio-win disc if one is attached, turns on the OpenSSH server with
# PowerShell as its shell and this VM's key for admin, adds the hotswap user (setup-user.ps1), which logs
# on to the console from the next boot, and powers off. On a failure the VM stays on, and the log is in
# C:\hotswap-setup.log.
$ErrorActionPreference = 'Stop'
Start-Transcript -Path 'C:\hotswap-setup.log' | Out-Null

$publicKey = (Get-Content -Raw (Join-Path $PSScriptRoot 'id_ed25519.pub')).Trim()

# Windows on ARM has no driver for any network card QEMU offers; the virtio-win disc has them, in a folder
# per driver, Windows version, and architecture.
$arch = @{ AMD64 = 'amd64'; ARM64 = 'ARM64' }[$env:PROCESSOR_ARCHITECTURE]
foreach ($drive in Get-PSDrive -PSProvider FileSystem) {
    if (-not (Test-Path (Join-Path $drive.Root 'NetKVM'))) { continue }
    foreach ($driver in Get-ChildItem -Directory $drive.Root) {
        $folder = Join-Path $driver.FullName "w11\$arch"
        if (Test-Path $folder) { pnputil.exe /add-driver "$folder\*.inf" /install | Out-Null }
    }
}

# The OpenSSH server is a Feature on Demand that Windows Update serves, so it may wait for the network.
$capability = Get-WindowsCapability -Online -Name 'OpenSSH.Server*' | Select-Object -First 1
if ($capability.State -ne 'Installed') {
    for ($try = 1; ; $try++) {
        try {
            Add-WindowsCapability -Online -Name $capability.Name | Out-Null
            break
        }
        catch {
            if ($try -ge 20) { throw }
            Start-Sleep -Seconds 30
        }
    }
}
Set-Service -Name sshd -StartupType Automatic
# The first start writes sshd_config and the host keys, which setup-user.ps1 then changes.
Start-Service sshd

$openssh = 'HKLM:\SOFTWARE\OpenSSH'
New-Item -Force -Path $openssh | Out-Null
New-ItemProperty -Force -Path $openssh -Name DefaultShell -PropertyType String `
    -Value "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" | Out-Null

$rule = 'OpenSSH-Server-In-TCP'
if (Get-NetFirewallRule -Name $rule -ErrorAction SilentlyContinue) {
    Set-NetFirewallRule -Name $rule -Enabled True -Profile Any
}
else {
    New-NetFirewallRule -Name $rule -DisplayName 'OpenSSH Server (sshd)' -Direction Inbound -Protocol TCP `
        -LocalPort 22 -Action Allow -Profile Any | Out-Null
}

# Administrators' keys live in one file, which only SYSTEM and Administrators may read.
$adminKeys = 'C:\ProgramData\ssh\administrators_authorized_keys'
Set-Content -Path $adminKeys -Value $publicKey -Encoding ascii
icacls.exe $adminKeys /inheritance:r /grant '*S-1-5-18:F' /grant '*S-1-5-32-544:F' | Out-Null

& (Join-Path $PSScriptRoot 'setup-user.ps1') -PublicKey $publicKey

# The answer file's single admin logon set a count that, once used up, would turn automatic logon off
# again; hotswap's logon has no count.
Remove-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon' -Name AutoLogonCount `
    -ErrorAction SilentlyContinue

# Nothing may cover the console session's desktop or put the VM to sleep: no privacy questions or
# first-logon animation for hotswap, no sleep, and no hibernation, which a shutdown would otherwise use.
$oobe = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\OOBE'
New-Item -Force -Path $oobe | Out-Null
New-ItemProperty -Force -Path $oobe -Name DisablePrivacyExperience -PropertyType DWord -Value 1 | Out-Null
New-ItemProperty -Force -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' `
    -Name EnableFirstLogonAnimation -PropertyType DWord -Value 0 | Out-Null
powercfg.exe /change standby-timeout-ac 0
powercfg.exe /change monitor-timeout-ac 0
powercfg.exe /hibernate off

Stop-Transcript | Out-Null
shutdown.exe /s /t 0
