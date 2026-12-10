#!/usr/bin/env bash
# Sync Kestrel to the dev VM, build the shell, apply system defaults.
# Usage: scripts/dev.sh [--restart]   (--restart reloads the desktop session)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VM="${KESTREL_VM:-kestrel}"

rsync -az --delete --exclude target --exclude .git "$ROOT/" "$VM:kestrel/"

ssh "$VM" 'set -e
cd ~/kestrel/shell
cargo build --release --quiet
for b in kestrel-about kestrel-desktop kestrel-launcher kestrel-lock kestrel-nest kestrel-placement kestrel-settings kestrel-taskbar; do sudo install -m755 target/release/$b /usr/local/bin/.$b.new && sudo mv -f /usr/local/bin/.$b.new /usr/local/bin/$b; done
sudo cp -r ~/kestrel/packages/kestrel-defaults/files/. /
# New users get these from /etc/skel; the existing dev user needs them refreshed.
cp -rT /etc/skel/.config ~/.config
cp -rT /etc/skel/.local ~/.local
sudo install -Dm644 ~/kestrel/branding/logo/kestrel.svg /usr/share/icons/hicolor/scalable/apps/kestrel.svg
sudo gtk-update-icon-cache -q /usr/share/icons/hicolor
sudo mkdir -p /usr/share/backgrounds/kestrel
rsvg-convert -w 3840 ~/kestrel/branding/wallpapers/kestrel-default.svg \
  | sudo tee /usr/share/backgrounds/kestrel/default.png >/dev/null
sudo glib-compile-schemas /usr/share/glib-2.0/schemas
sudo dconf update
sudo systemctl daemon-reload
systemctl --user daemon-reload
sudo systemctl preset kestrel-host.service
fc-cache -f >/dev/null'

if [[ "${1:-}" == "--restart" ]]; then
  ssh "$VM" 'pkill -x wayfire || true'
fi
echo "kestrel: synced and built"
