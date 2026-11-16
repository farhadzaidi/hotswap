# Prepares a Windows 11 test VM for hotswap, once, in an elevated PowerShell. The VM needs the OpenSSH
# server already. Adds `hotswap`, a standard (not administrator) user, so tests run with the rights a real
# user has; lets it in over SSH with the given public key; and logs it on to the console at boot, so its
# interactive session (Credential Manager, the logon task) exists.
#
#   .\setup-user.ps1 -PublicKey 'ssh-ed25519 AAAA... hotswap-windows-vm'
param([Parameter(Mandatory)][string]$PublicKey)
$ErrorActionPreference = 'Stop'

$user = 'hotswap'
$password = 'hotswap'

if (-not (Get-LocalUser -Name $user -ErrorAction SilentlyContinue)) {
    $secure = ConvertTo-SecureString $password -AsPlainText -Force
    New-LocalUser -Name $user -Password $secure -PasswordNeverExpires -AccountNeverExpires | Out-Null
    Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $user
}

# The user's profile doesn't exist until it first logs on, so its key lives beside sshd's own files.
$keys = 'C:\ProgramData\ssh\hotswap_authorized_keys'
Set-Content -Path $keys -Value $PublicKey -Encoding ascii
icacls.exe $keys /inheritance:r /grant '*S-1-5-18:F' /grant '*S-1-5-32-544:F' /grant "${user}:R" | Out-Null

$config = 'C:\ProgramData\ssh\sshd_config'
if (-not (Select-String -Path $config -Pattern "^Match User $user$" -Quiet)) {
    Add-Content -Path $config -Value "`nMatch User $user`n       AuthorizedKeysFile __PROGRAMDATA__/ssh/hotswap_authorized_keys"
}
Restart-Service sshd

$winlogon = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
Set-ItemProperty -Path $winlogon -Name AutoAdminLogon -Value '1'
Set-ItemProperty -Path $winlogon -Name DefaultUserName -Value $user
Set-ItemProperty -Path $winlogon -Name DefaultPassword -Value $password
Set-ItemProperty -Path $winlogon -Name DefaultDomainName -Value '.'

if ($env:COMPUTERNAME -ne 'HOTSWAP-WIN') {
    Rename-Computer -NewName 'HOTSWAP-WIN' -Force
}
Write-Output 'Done. Restart the VM to log hotswap on.'
