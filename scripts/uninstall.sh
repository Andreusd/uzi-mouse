#!/usr/bin/env bash
set -euo pipefail

EXT_UUID="uzimouse@andreusd"

echo "==> Stopping and disabling uzimouse.service..."
systemctl --user disable --now uzimouse.service 2>/dev/null || true
rm -f "${HOME}/.config/systemd/user/uzimouse.service"
systemctl --user daemon-reload

echo "==> Disabling and removing GNOME extension..."
gnome-extensions disable "${EXT_UUID}" 2>/dev/null || true
rm -rf "${HOME}/.local/share/gnome-shell/extensions/${EXT_UUID}"

echo "==> Removing binary and tray icons..."
rm -f "${HOME}/.local/bin/uzimouse"
rm -rf "${HOME}/.local/share/uzimouse"

echo "==> Done! (Config left intact at ~/.config/uzimouse/config.toml)"
