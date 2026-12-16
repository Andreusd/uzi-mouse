#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
EXT_UUID="uzimouse@andreusd"
EXT_DEST="${HOME}/.local/share/gnome-shell/extensions/${EXT_UUID}"
BIN_DEST="${HOME}/.local/bin/uzimouse"
ICONS_DEST="${HOME}/.local/share/uzimouse/icons"
SERVICE_DEST="${HOME}/.config/systemd/user/uzimouse.service"

echo "==> Building UziMouse (release)..."
cd "$PROJECT_DIR"
cargo build --release

echo "==> Installing binary to ${BIN_DEST}..."
mkdir -p "${HOME}/.local/bin"
install -m 755 "${PROJECT_DIR}/target/release/uzimouse" "${BIN_DEST}"

echo "==> Installing 24x24 tray icons to ${ICONS_DEST}..."
mkdir -p "${ICONS_DEST}"
cp -f "${PROJECT_DIR}/icons/"uzimouse-*.png "${ICONS_DEST}/"

echo "==> Installing GNOME Shell extension to ${EXT_DEST}..."
mkdir -p "${EXT_DEST}"
cp -f "${PROJECT_DIR}/gnome-extension/${EXT_UUID}/metadata.json" "${EXT_DEST}/metadata.json"
cp -f "${PROJECT_DIR}/gnome-extension/${EXT_UUID}/extension.js" "${EXT_DEST}/extension.js"

echo "==> Installing systemd user service to ${SERVICE_DEST}..."
mkdir -p "${HOME}/.config/systemd/user"
cp -f "${PROJECT_DIR}/uzimouse.service" "${SERVICE_DEST}"
systemctl --user daemon-reload

echo "==> Creating default config (if not present)..."
"${BIN_DEST}" init-config

echo "==> Trying to enable GNOME extension..."
if gnome-extensions enable "${EXT_UUID}" 2>/dev/null; then
    echo "    GNOME extension enabled."
else
    echo "    Extension staged! GNOME Shell discovers newly installed extensions after login."
    echo "    After logging out and back in, run: gnome-extensions enable ${EXT_UUID}"
fi

echo "==> Enabling & starting uzimouse.service..."
systemctl --user enable --now uzimouse.service

echo ""
echo "==> Running diagnostics:"
"${BIN_DEST}" check
