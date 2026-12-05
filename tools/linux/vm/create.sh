#!/usr/bin/env bash
# Builds the Ubuntu desktop test VM, once: downloads the Ubuntu cloud image for this host's architecture
# and checks its checksum, makes a 40 GB disk from it, and boots it with a cloud-init seed (user-data.yaml)
# that installs the GNOME desktop, then powers off. Takes about half an hour, most of it downloads.
#
#   tools/linux/vm/create.sh            # Ubuntu 26.04
#   UBUNTU_RELEASE=24.04 tools/linux/vm/create.sh

# guest_arch and the firmware come from host.sh, two sources down, deeper than shellcheck follows.
# shellcheck disable=SC2154

set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=common.sh
source "$here/common.sh"

case "$guest_arch" in
    aarch64) ubuntu_arch=arm64 ;;
    x86_64) ubuntu_arch=amd64 ;;
    *) echo "Ubuntu's cloud images don't cover $guest_arch." >&2; exit 1 ;;
esac
release="${UBUNTU_RELEASE:-26.04}"
image_name="ubuntu-$release-server-cloudimg-$ubuntu_arch.img"
image_url="https://cloud-images.ubuntu.com/releases/$release/release"
download="$vm_dir/download"

[[ -f "$disk" ]] && { echo "The VM already exists at $vm_dir." >&2; exit 1; }
# Fails here, before the download, when this host can't run the VM.
qemu_resolve
host_need qemu-img qemu qemu-img qemu-utils
mkdir -p "$download"

if [[ ! -f "$download/$image_name" ]]; then
    curl -fsSL -o "$download/$image_name" "$image_url/$image_name"
fi
expected="$(curl -fsSL "$image_url/SHA256SUMS" | awk -v name="*$image_name" '$2 == name { print $1 }')"
actual="$(host_sha256 "$download/$image_name")"
if [[ -z "$expected" || "$expected" != "$actual" ]]; then
    echo "The checksum of $image_name doesn't match the published one." >&2
    exit 1
fi

[[ -f "$ssh_key" ]] || ssh-keygen -q -t ed25519 -N '' -C hotswap-ubuntu-vm -f "$ssh_key"
qemu-img convert -O qcow2 "$download/$image_name" "$disk"
qemu-img resize -q "$disk" 40G
cp "$efi_vars_template" "$efi_vars"

seed_dir="$(mktemp -d)"
trap 'rm -rf "$seed_dir"' EXIT
sed "s|@SSH_PUBLIC_KEY@|$(cat "$ssh_key.pub")|" "$here/user-data.yaml" >"$seed_dir/user-data"
printf 'instance-id: hotswap-ubuntu\nlocal-hostname: hotswap-ubuntu\n' >"$seed_dir/meta-data"
host_make_iso cidata "$seed" "$seed_dir"

launch_vm
echo "Setting up; the serial console is in $serial_log."
if ! wait_for_exit 5400; then
    echo "Setup didn't finish within 90 minutes. See $serial_log." >&2
    exit 1
fi
rm -rf "$download"
echo "The VM is ready: tools/linux/vm/start.sh"
