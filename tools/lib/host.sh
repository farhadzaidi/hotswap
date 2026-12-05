#!/usr/bin/env bash
# What the test VMs need to know about the machine they run on, decided in one place: the host's OS and
# architecture, and, for the QEMU VMs, the emulator, accelerator, machine, CPU, display, TPM model, and
# UEFI firmware. Sourced by qemu-vm.sh and the macOS VM's common.sh. Sourcing it only looks at uname, so
# scripts that reach a running VM over SSH work anywhere; qemu_resolve does the rest when a VM starts.
#
#   HOTSWAP_VM_ACCEL=tcg                  Emulates the CPU when no hypervisor is usable. Far too slow
#                                         for tests; it only proves a command line.
#   HOTSWAP_EFI_CODE, HOTSWAP_EFI_VARS    UEFI firmware and its variable-store template, both or neither.
#   HOTSWAP_EFI_SECURE=1|0                Whether HOTSWAP_EFI_CODE is a Secure Boot build, which needs
#                                         SMM. Guessed from its name.

# The variables set here are for the scripts that source this file.
# shellcheck disable=SC2034

case "$(uname -s)" in
    Darwin) host_os=macos ;;
    Linux) host_os=linux ;;
    *) host_os="$(uname -s)" ;;
esac
case "$(uname -m)" in
    arm64 | aarch64) host_arch=aarch64 ;;
    x86_64 | amd64) host_arch=x86_64 ;;
    *) host_arch="$(uname -m)" ;;
esac
# A guest of the host's own architecture runs on the hypervisor at full speed; any other is emulated.
guest_arch="$host_arch"

# Ends the script unless this host is the given OS and architecture.
#   host_require macos aarch64 "The macOS VM needs an Apple Silicon Mac."
host_require() {
    [[ "$host_os" == "$1" && "$host_arch" == "$2" ]] && return 0
    echo "$3 This host is $host_os on $host_arch." >&2
    exit 1
}

# Ends the script when a command is missing, naming the package that has it on this host.
#   host_need <command> <Homebrew package> <dnf package> <apt package>
host_need() {
    command -v "$1" >/dev/null && return 0
    if [[ "$host_os" == macos ]]; then
        echo "$1 is missing. Install it with: brew install $2" >&2
    else
        echo "$1 is missing. Install it with: sudo dnf install $3 (Fedora), or sudo apt install $4 (Debian, Ubuntu)" >&2
    fi
    exit 1
}

# Where Homebrew keeps QEMU's share folder, which holds its bundled firmware.
brew_qemu_share() {
    local prefix
    if prefix="$(brew --prefix qemu 2>/dev/null)"; then
        echo "$prefix/share/qemu"
    elif [[ "$host_arch" == aarch64 ]]; then
        echo /opt/homebrew/share/qemu
    else
        echo /usr/local/share/qemu
    fi
}

# Prints the firmware pairs to try, one per line: Secure Boot (1 or 0), the code, the variables template.
# On x86-64, Windows 11 needs Secure Boot, so only builds that have it are listed; the distributions'
# variables come with Microsoft's keys enrolled.
efi_candidates() {
    local brew=
    [[ "$host_os" == macos ]] && brew="$(brew_qemu_share)"
    case "$guest_arch" in
        aarch64)
            [[ -n "$brew" ]] && echo "0 $brew/edk2-aarch64-code.fd $brew/edk2-arm-vars.fd"
            echo "0 /usr/share/edk2/aarch64/QEMU_EFI-pflash.raw /usr/share/edk2/aarch64/vars-template-pflash.raw"
            echo "0 /usr/share/AAVMF/AAVMF_CODE.fd /usr/share/AAVMF/AAVMF_VARS.fd"
            echo "0 /usr/share/qemu/edk2-aarch64-code.fd /usr/share/qemu/edk2-arm-vars.fd"
            ;;
        x86_64)
            [[ -n "$brew" ]] && echo "1 $brew/edk2-x86_64-secure-code.fd $brew/edk2-i386-vars.fd"
            echo "1 /usr/share/edk2/ovmf/OVMF_CODE.secboot.fd /usr/share/edk2/ovmf/OVMF_VARS.secboot.fd"
            echo "1 /usr/share/OVMF/OVMF_CODE_4M.secboot.fd /usr/share/OVMF/OVMF_VARS_4M.ms.fd"
            echo "1 /usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd /usr/share/edk2/x64/OVMF_VARS.4m.fd"
            echo "1 /usr/share/qemu/edk2-x86_64-secure-code.fd /usr/share/qemu/edk2-i386-vars.fd"
            ;;
    esac
}

# Sets efi_code, efi_vars_template, and efi_secure, from the overrides or the first pair installed.
find_efi() {
    if [[ -n "${HOTSWAP_EFI_CODE:-}${HOTSWAP_EFI_VARS:-}" ]]; then
        efi_code="${HOTSWAP_EFI_CODE:?HOTSWAP_EFI_VARS is set, so HOTSWAP_EFI_CODE must be too}"
        efi_vars_template="${HOTSWAP_EFI_VARS:?HOTSWAP_EFI_CODE is set, so HOTSWAP_EFI_VARS must be too}"
        case "${HOTSWAP_EFI_SECURE:-}" in
            1) efi_secure=true ;;
            0) efi_secure=false ;;
            *) [[ "$efi_code" == *secboot* || "$efi_code" == *secure* ]] && efi_secure=true || efi_secure=false ;;
        esac
        [[ -f "$efi_code" ]] || { echo "No UEFI firmware at $efi_code (HOTSWAP_EFI_CODE)." >&2; exit 1; }
        [[ -f "$efi_vars_template" ]] || { echo "No UEFI variables at $efi_vars_template (HOTSWAP_EFI_VARS)." >&2; exit 1; }
        return 0
    fi
    local secure code vars searched=
    while read -r secure code vars; do
        if [[ -f "$code" && -f "$vars" ]]; then
            efi_code="$code"
            efi_vars_template="$vars"
            [[ "$secure" == 1 ]] && efi_secure=true || efi_secure=false
            return 0
        fi
        searched+="  $code"$'\n'
    done < <(efi_candidates)
    echo "No UEFI firmware for $guest_arch. Looked for:" >&2
    printf '%s' "$searched" >&2
    case "$host_os/$guest_arch" in
        macos/*) echo "Install it with: brew install qemu" >&2 ;;
        */x86_64) echo "Install it with: sudo dnf install edk2-ovmf (Fedora), or sudo apt install ovmf (Debian, Ubuntu)" >&2 ;;
        */aarch64) echo "Install it with: sudo dnf install edk2-aarch64 (Fedora), or sudo apt install qemu-efi-aarch64 (Debian, Ubuntu)" >&2 ;;
    esac
    echo "Or name the firmware with HOTSWAP_EFI_CODE and HOTSWAP_EFI_VARS." >&2
    exit 1
}

# Sets qemu_accel: the host's hypervisor, or emulation when asked for by name.
find_accel() {
    case "${HOTSWAP_VM_ACCEL:-}" in
        '') ;;
        tcg)
            echo "Emulating the CPU (HOTSWAP_VM_ACCEL=tcg): the VM will run very slowly." >&2
            qemu_accel=tcg
            return 0
            ;;
        *)
            echo "HOTSWAP_VM_ACCEL takes only tcg; leave it unset to use the hypervisor." >&2
            exit 1
            ;;
    esac
    case "$host_os" in
        macos)
            if [[ "$(sysctl -n kern.hv_support 2>/dev/null)" != 1 ]]; then
                echo "This Mac doesn't offer the Hypervisor framework, which the VMs run on." >&2
                exit 1
            fi
            qemu_accel=hvf
            ;;
        linux)
            if [[ -r /dev/kvm && -w /dev/kvm ]]; then
                qemu_accel=kvm
            elif [[ -e /dev/kvm ]]; then
                echo "You can't open /dev/kvm. Add yourself to its group (sudo usermod -aG kvm \"\$USER\"), then log in again." >&2
                exit 1
            else
                local setting='hardware virtualization (SVM on AMD, VT-x on Intel)'
                if grep -q AuthenticAMD /proc/cpuinfo 2>/dev/null; then
                    setting='SVM Mode'
                elif grep -q GenuineIntel /proc/cpuinfo 2>/dev/null; then
                    setting='Intel Virtualization Technology (VT-x)'
                fi
                {
                    echo "KVM isn't available: /dev/kvm doesn't exist."
                    echo "Turn on $setting in the firmware (BIOS) settings and reboot. Then"
                    echo "lsmod | grep kvm lists kvm_amd or kvm_intel, and /dev/kvm exists."
                    echo "HOTSWAP_VM_ACCEL=tcg emulates the CPU instead, far too slowly for tests."
                } >&2
                exit 1
            fi
            ;;
        *)
            echo "The QEMU VMs run on macOS and Linux, not $host_os." >&2
            exit 1
            ;;
    esac
}

# Works out how this host runs a QEMU VM, once, and sets:
#   qemu_binary, qemu_accel, qemu_machine, qemu_cpu   for -machine, -accel, and -cpu
#   qemu_display                                      the arguments for the screen
#   qemu_tpm_device                                   the TPM's device model
#   efi_code, efi_vars_template, efi_secure           the UEFI firmware
#   qemu_firmware                                     the arguments for -global the firmware needs
qemu_resolve() {
    [[ -n "${qemu_binary:-}" ]] && return 0
    case "$guest_arch" in
        aarch64) host_need qemu-system-aarch64 qemu qemu-system-aarch64 qemu-system-arm ;;
        x86_64) host_need qemu-system-x86_64 qemu qemu-system-x86 qemu-system-x86 ;;
        *)
            echo "The QEMU VMs run on aarch64 and x86_64 hosts, not $guest_arch." >&2
            exit 1
            ;;
    esac
    find_accel
    find_efi
    # A hypervisor passes the host's CPU through; emulation offers every feature it can.
    [[ "$qemu_accel" == tcg ]] && qemu_cpu=max || qemu_cpu=host
    qemu_firmware=()
    case "$guest_arch" in
        aarch64)
            qemu_machine=virt,highmem=on,gic-version=3
            # virt has no VGA; virtio-gpu is its screen.
            qemu_display=(-device virtio-gpu-pci)
            qemu_tpm_device=tpm-tis-device
            ;;
        x86_64)
            qemu_machine=q35
            # Secure Boot firmware keeps its variables safe only behind SMM.
            if $efi_secure; then
                qemu_machine+=,smm=on
                qemu_firmware=(-global "driver=cfi.pflash01,property=secure,value=on")
            fi
            # Standard VGA has a linear framebuffer, which Windows and Linux drive with no added driver.
            qemu_display=(-vga std)
            qemu_tpm_device=tpm-tis
            ;;
    esac
    qemu_binary="qemu-system-$guest_arch"
}

# Writes an ISO 9660 image with Joliet names, labeled, of a folder's contents.
#   host_make_iso <label> <file.iso> <folder>
host_make_iso() {
    rm -f "$2"
    if [[ "$host_os" == macos ]]; then
        hdiutil makehybrid -quiet -iso -joliet -default-volume-name "$1" -o "$2" "$3"
        return
    fi
    local tool
    for tool in genisoimage mkisofs xorrisofs; do
        if command -v "$tool" >/dev/null; then
            "$tool" -quiet -J -r -V "$1" -o "$2" "$3"
            return
        fi
    done
    host_need genisoimage cdrtools genisoimage genisoimage
}

# Prints a file's SHA-256 digest.
host_sha256() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$1" | awk '{ print $1 }'
    else
        shasum -a 256 "$1" | awk '{ print $1 }'
    fi
}
