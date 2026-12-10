#!/usr/bin/env bash
# Run the Kestrel dev VM on an Apple Silicon Mac.
#
# Uses the QEMU runtime shipped with Try Omarchy (MIT): HVF acceleration, VirGL graphics
# and a Retina-aware Cocoa window that reports its real pixel size to the guest.
#
# Usage: scripts/vm.sh [--window]
#   --window   start in a window instead of full screen
#
# A QMP control socket at $KESTREL_VM_DIR/qmp.sock allows scripted input for testing.
#
# Environment:
#   KESTREL_VM_DIR      VM state directory (default: ~/VMs/kestrel), holds kestrel.img
#   KESTREL_VM_MEMORY   guest memory in MiB (default: 4096)
#   KESTREL_VM_SSH_PORT host port forwarded to the guest's SSH (default: 2222)
set -euo pipefail

readonly RUNTIME_VERSION="v1.5.0"
readonly RUNTIME_DMG_URL="https://github.com/omacom/try-omarchy/releases/download/${RUNTIME_VERSION}/TryOmarchy.dmg"
readonly RUNTIME_DMG_SHA256="f448f0ac7339f3c4f48b20015779d77cfc717877a8437ced47e2d4dbe55185d2"

readonly STATE_DIR="${KESTREL_VM_DIR:-$HOME/VMs/kestrel}"
readonly DISK="$STATE_DIR/kestrel.img"
readonly EFI_VARS="$STATE_DIR/efi-vars.fd"
readonly RUNTIME_DIR="$STATE_DIR/runtime-$RUNTIME_VERSION"
readonly QEMU="$RUNTIME_DIR/bin/Kestrel"
readonly FIRMWARE="$RUNTIME_DIR/firmware/edk2-aarch64-code.fd"
readonly MEMORY_MB="${KESTREL_VM_MEMORY:-4096}"
readonly SSH_PORT="${KESTREL_VM_SSH_PORT:-2222}"

fail() { echo "kestrel-vm: $*" >&2; exit 1; }

install_runtime() {
  local tmp mount
  tmp=$(mktemp -d)
  mount="$tmp/mnt"
  # shellcheck disable=SC2064  # expand now: the locals are gone when the trap fires
  trap "hdiutil detach -quiet '$mount' 2>/dev/null || true; rm -rf '$tmp'" EXIT

  echo "kestrel-vm: downloading runtime $RUNTIME_VERSION"
  curl -fsSL -o "$tmp/runtime.dmg" "$RUNTIME_DMG_URL"
  echo "$RUNTIME_DMG_SHA256  $tmp/runtime.dmg" | shasum -a 256 -c --status ||
    fail "runtime checksum mismatch"

  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mount" "$tmp/runtime.dmg"
  local resources=("$mount"/*.app/Contents/Resources)
  mkdir -p "$RUNTIME_DIR/bin" "$RUNTIME_DIR/firmware"
  cp -R "${resources[0]}/runtime/lib" "$RUNTIME_DIR/"
  cp "${resources[0]}/runtime/bin/"*Omarchy "$QEMU"
  cp "${resources[0]}/firmware/edk2-aarch64-code.fd" "$FIRMWARE"
  cp "${resources[0]}/LICENSE" "$RUNTIME_DIR/LICENSE"

  hdiutil detach -quiet "$mount"
  rm -rf "$tmp"
  trap - EXIT
}

# Pixel size of the main display, e.g. "3420x2214".
main_display_pixels() {
  system_profiler -json SPDisplaysDataType | python3 -c '
import json, sys
for gpu in json.load(sys.stdin)["SPDisplaysDataType"]:
    for display in gpu.get("spdisplays_ndrvs", []):
        if display.get("spdisplays_main") == "spdisplays_yes":
            w, h = display["_spdisplays_pixels"].split(" x ")
            print(f"{w.strip()}x{h.strip()}")
            raise SystemExit
'
}

[[ -f "$DISK" ]] || fail "no disk image at $DISK"
[[ -x "$QEMU" ]] || install_runtime
# edk2 needs a writable 64 MiB variable store next to its read-only code.
[[ -f "$EFI_VARS" ]] || mkfile -n 64m "$EFI_VARS"

full_screen=on
[[ "${1:-}" == "--window" ]] && full_screen=off

pixels=$(main_display_pixels)
[[ -n "$pixels" ]] || fail "cannot read the main display size"

# The runtime ships without PCI option ROMs, so devices are created with an empty romfile.
# The Cocoa window draws the Mac pointer itself; the kestrel.host-cursor credential tells
# the guest to hide its own so only one pointer shows.
exec "$QEMU" \
  -name Kestrel \
  -machine virt,gic-version=3 \
  -accel hvf \
  -cpu host,pmu=off \
  -smp "$(sysctl -n hw.perflevel0.physicalcpu)" \
  -m "${MEMORY_MB}M" \
  -nodefaults \
  -boot menu=on,splash-time=0 \
  -drive "if=pflash,format=raw,readonly=on,file=$FIRMWARE" \
  -drive "if=pflash,format=raw,file=$EFI_VARS" \
  -drive "if=none,id=root,file=$DISK,format=raw,cache=writeback" \
  -device virtio-blk-pci,drive=root,bootindex=0 \
  -device "virtio-gpu-gl-pci,xres=${pixels%x*},yres=${pixels#*x},romfile=" \
  -display "cocoa,gl=on,show-cursor=on,zoom-to-fit=on,full-screen=$full_screen" \
  -device virtio-keyboard-pci,romfile= \
  -device virtio-tablet-pci,romfile= \
  -netdev "user,id=net,hostfwd=tcp:127.0.0.1:${SSH_PORT}-:22" \
  -device virtio-net-pci,netdev=net,romfile= \
  -audiodev sdl,id=audio \
  -device intel-hda,romfile= \
  -device hda-duplex,audiodev=audio \
  -device virtio-rng-pci \
  -device virtio-balloon-pci,free-page-reporting=on \
  -serial "file:$STATE_DIR/console.log" \
  -qmp "unix:$STATE_DIR/qmp.sock,server=on,wait=off" \
  -smbios type=11,value=io.systemd.credential:kestrel.host-cursor=1
