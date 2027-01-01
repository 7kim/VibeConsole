#!/usr/bin/env bash
# v9 ticket 70: the Xbox driver's service, in a throwaway Fedora virtual machine with a virtual
# controller on USB (scripts/emulate/xbox-usb.py): install, stop, crash, unplug, restart and
# uninstall each leave a working controller, and the service can open no other device.
# Touches nothing on this PC: no controller, service or udev rule. By hand; needs podman and KVM.
# The first run downloads Fedora's cloud image and prepares it (target/xbox-vm); later runs
# start from that and take about a minute. Delete target/xbox-vm to start over.
set -euo pipefail
cd "$(dirname "$0")/.."
release=44-1.7
url=https://dl.fedoraproject.org/pub/fedora/linux/releases/44/Cloud/x86_64/images
vm=$PWD/target/xbox-vm
name=vibeconsole-xbox-vm
port=22470
mkdir -p "$vm"
command -v podman >/dev/null && [ -w /dev/kvm ] || { echo "check-xbox-service: needs podman and /dev/kvm" >&2; exit 1; }

cargo build --release --locked --quiet -p vibeconsole-xbox
podman image exists "localhost/$name" || podman build -q -t "localhost/$name" - <<'EOF'
FROM registry.fedoraproject.org/fedora:44
RUN dnf -y -q install qemu-system-x86-core qemu-img xorriso
EOF
if [ ! -f "$vm/base.ok" ]; then
    image=Fedora-Cloud-Base-Generic-$release.x86_64.qcow2
    [ -f "$vm/base.qcow2" ] || curl -fL -o "$vm/base.qcow2" "$url/$image"
    sum=$(curl -fsSL "$url/Fedora-Cloud-$release-x86_64-CHECKSUM" | sed -n "s/^SHA256 ($image) = //p")
    echo "$sum  $vm/base.qcow2" | sha256sum -c --quiet
    touch "$vm/base.ok"
fi
[ -f "$vm/key" ] || ssh-keygen -q -t ed25519 -N '' -f "$vm/key"

in_box() { podman run --rm --security-opt label=disable -v "$vm:/vm" -w /vm "localhost/$name" "$@"; }
start() { # the disk to start from
    podman run -d --rm --name "$name" --security-opt label=disable --device /dev/kvm -v "$vm:/vm" -w /vm \
        -p "127.0.0.1:$port:22" "localhost/$name" \
        qemu-system-x86_64 -accel kvm -cpu host -smp 2 -m 2048 -display none -serial file:/vm/console.log \
        -drive "file=$1,if=virtio" -drive file=seed.iso,if=virtio,format=raw,readonly=on \
        -nic user,model=virtio-net-pci,hostfwd=tcp::22-:22 \
        -device qemu-xhci -device usb-tablet -device usb-kbd -device usb-mouse >/dev/null
    trap 'podman kill "$name" >/dev/null 2>&1 || true' EXIT
}
guest() { ssh -q -i "$vm/key" -p "$port" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o ConnectTimeout=3 root@127.0.0.1 "$@"; }
up() { for _ in $(seq 90); do guest true 2>/dev/null && return; sleep 1; done; echo "check-xbox-service: the virtual machine didn't start ($vm/console.log)" >&2; exit 1; }
gone() { podman wait "$name" >/dev/null 2>&1 || true; }

if [ ! -f "$vm/ready.ok" ]; then
    echo "preparing the virtual machine (once)"
    mkdir -p "$vm/seed"
    echo 'instance-id: xbox' > "$vm/seed/meta-data"
    printf '#cloud-config\ndisable_root: false\nusers:\n  - name: root\n    ssh_authorized_keys: ["%s"]\n' "$(cat "$vm/key.pub")" > "$vm/seed/user-data"
    in_box sh -c 'rm -f ready.qcow2; xorriso -as mkisofs -quiet -V cidata -J -r -o seed.iso seed 2>/dev/null && qemu-img create -q -f qcow2 -b base.qcow2 -F qcow2 ready.qcow2 20G'
    start ready.qcow2
    up
    # The kernel's own modules for the virtual USB port and for xpad; a newer kernel if need be.
    guest 'dnf -y -q install kernel-modules-$(uname -r) kernel-modules-extra-$(uname -r) acl || dnf -y -q install kernel kernel-modules kernel-modules-extra acl' >/dev/null
    guest 'echo vhci-hcd > /etc/modules-load.d/vhci.conf; touch /etc/cloud/cloud-init.disabled; systemctl poweroff' || true
    gone
    touch "$vm/ready.ok"
fi

in_box sh -c 'rm -f run.qcow2; qemu-img create -q -f qcow2 -b ready.qcow2 -F qcow2 run.qcow2'
start run.qcow2
up
tar -cf - -C "$PWD/target/release" vibeconsole-xbox -C "$PWD/scripts/emulate" xbox-usb.py check-xbox-service-guest.py \
    | guest 'tar -C /root --no-same-owner -xf -'
guest 'install -m755 /root/xbox-usb.py /usr/local/bin/xbox-usb
cat > /etc/systemd/system/xbox-usb.service <<EOF
[Unit]
DefaultDependencies=no
After=systemd-modules-load.service local-fs.target
[Service]
ExecStart=/usr/local/bin/xbox-usb
[Install]
WantedBy=sysinit.target
EOF
systemctl daemon-reload && systemctl start xbox-usb'
guest 'python3 /root/check-xbox-service-guest.py first'
boot=$(guest cat /proc/sys/kernel/random/boot_id)
guest systemctl reboot || true
for _ in $(seq 60); do
    sleep 1
    now=$(guest cat /proc/sys/kernel/random/boot_id 2>/dev/null) && [ "$now" != "$boot" ] && break
done
guest 'python3 /root/check-xbox-service-guest.py second'
echo "check-xbox-service: passed"
