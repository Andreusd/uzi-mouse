# UziMouse

Fast, zero-network, open-source keyboard-driven mouse control written in **Rust**.

Designed with a platform-independent core engine (`src/core/`) and native OS backends for both **Linux (GNOME Wayland)** (`src/platform/linux/`) and **Windows 10/11** (`src/platform/windows/`).

## Controls

### Global Triggers (Ordered Chord — Configurable)
- **Left Shift → Left Ctrl** (press `Left Shift`, then `Left Ctrl`, release both) → Open **2-Step Grid** on the monitor where the mouse currently is.
- **Left Ctrl → Left Shift** (press `Left Ctrl`, then `Left Shift`, release both) → Toggle **Free Mode** (arrow-key cursor movement).

*(Accidental solo `Ctrl`/`Shift` taps, shortcuts like `Ctrl+Shift+T` / `Win+Ctrl+Shift+Left`, and long holds never trigger UziMouse. Both triggers are fully customizable in `config.toml` under `[general]` — e.g. revert to single-tap `grid_trigger = "ShiftLeft"` / `free_trigger = "ControlLeft"`, or set any ordered key combination like `"Alt+G"` or `"Ctrl+Alt"`.)*

### 2-Step Grid Mode (`ShiftLeft+ControlLeft`)
Automatically detects your active keyboard layout (`layout = "auto"` — supports **ABNT2 (`Ç` / `;`)** and **US (`;` / `/`)** dynamically, or set `layout = "abnt2"` / `"us"` in `config.toml`).
1. **Step 1 (Main Grid):** Type **Column key** (`A–L` + `Ç` on ABNT2 or `;` on US) + **Row key** (`Q–P`, `A–Ç`/`A–;`, `Z–;`/`Z–/`) to select a cell.
2. **Step 2 (Subgrid):** Type a **Subgrid key** inside the cell → **immediately moves & left-clicks** and closes the overlay.
   - `Space` / `Enter` in Step 2: immediately click the center of the selected main cell.
   - `1` / `2` / `3` / `4`: switch action to Left Click / Right Click / Middle Click / Move Only.
   - Hold `Shift` (Right-click), `Alt` (Middle-click), or `Ctrl` (Move only) on the final subgrid key to override the click type on the fly.
   - `Backspace`: undo last key.
   - `Tab`: switch to next monitor.
   - `Escape`: cancel.

### Free Mode (`ControlLeft+ShiftLeft`)
- **Arrow keys** (`↑ ↓ ← →`): smooth continuous cursor movement
- **`[` / `]`**: decrease / increase base cursor speed live (also scales Shift/Alt and saves to `config.toml`)
- Hold **Shift**: fast speed (`2.6x`)
- Hold **Alt**: precise/slow speed (`0.3x`)
- **Space**: Left click (tap) or **hold + arrows to drag**
- **R**: Right click
- **M**: Middle click
- **D**: Toggle drag lock (automatically released on exit)
- **PageUp / W** & **PageDown / S**: scroll up / down (`Q` / `E`: horizontal scroll)
- **Escape** or **Free trigger** (`Left Ctrl → Left Shift`): exit Free mode (or press **Grid trigger** to switch straight to Grid mode)

### LAN Phone Remote (`https://<your-lan-ip>:8003`)
Open `https://<your-lan-ip>:8003` (or `https://<hostname>.local:8003`) from your phone on the same Wi-Fi (accept the local self-signed TLS cert once, then enter the 6-digit Pairing PIN shown in the tray menu or `uzimouse check` — remembered on your phone):
- **Encrypted & Authenticated:** Auto-generated local ECDSA P-256 TLS 1.3 (`https://` + `wss://`) and one-time 6-digit PIN pairing with rate limiting + `Reset Pairing PIN` revocation in the tray menu.
- **`🔒 Password` Mode:** Masked `<input type="password">` (disables phone keyboard learning) that sends `type_secret` strictly via `uinput` keystrokes — **never** touches `wl-copy` or clipboard history, and supports US-Intl dead keys (`'`, `"`, `` ` ``, `~`, `^`).
- **Multi-touch Trackpad:** 1-finger move (with acceleration & speed toggle), 1-finger tap (Left click), double-tap & hold (Drag), 2-finger tap (Right click), 2-finger scroll, plus a **1-thumb vertical scroll rail** on the right edge.
- **Thumb Mouse Buttons:** Left (hold to drag), Middle, Right, Drag lock.
- **Smart Mobile Keyboard:** Live typing or Draft & Send mode (supports UTF-8 / accents via `wl-copy`), PC clipboard send (`📋`), quick keys (`Esc`, `Tab`, arrows, sticky `Ctrl`/`Alt`/`Shift`/`Super`, `Copy`/`Paste`, `Alt+Tab`, `F11`).
- **Media & Volume Strip (`🎵`):** Mute, Vol-, Vol+, Prev, Play/Pause, Next.
- **Custom Actions Drawer (`⚡`):** Define any local allowlisted macro buttons via `[[remote.actions]]` in `config.toml` (supports `group`, `icon`, `label`, `command = [...]`, and tap-to-confirm `confirm = true`). Hidden automatically when empty.
- Toggleable live ON/OFF via the **`🌐 LAN Remote`** checkmark in the tray menu or `[remote]` in `config.toml`.

## Architecture

- **`src/core/`** — Pure, OS-independent Rust engine (`TapDetector`, `GridEngine`, `FreeModeEngine`, `AppEngine`, geometry) with full unit tests.
- **`src/platform/linux/`** — `evdev` multi-keyboard reader (hotplug-aware, `EVIOCGRAB` only while active), `/dev/uinput` virtual absolute + relative mouse, D-Bus overlay client, and native `StatusNotifierItem` + `DBusMenu` system tray icon.
- **`icons/`** — Minimalist 24×24 Cairo tray icons (`uzimouse-{ready,grid,free,paused}.png`) matching the `UziDrive`/`UziGamepad` visual style (bright silhouette + bottom-right status dot).
- **`gnome-extension/uzimouse@andreusd/`** — Minimal GNOME Shell 45–53 Clutter/Cairo renderer over session D-Bus (`org.uzimouse.Overlay`) with zero network permissions and instant rendering above fullscreen windows.
- **`src/platform/windows/`** — Win32 low-level keyboard hook (`WH_KEYBOARD_LL`), `SendInput` mouse & `KEYEVENTF_UNICODE` keyboard/clipboard injection, Per-Monitor V2 DPI-aware layered overlay window (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST`), and native `Shell_NotifyIconW` system tray + `HKCU\...\Run` autostart.

## Installation (Windows 10 / 11)

1. Build & install binary, default config (`%APPDATA%\uzimouse\config.toml`), and diagnostics:
   ```powershell
   .\scripts\install.ps1 -Autostart -StartNow
   ```
2. *(Optional, for LAN Phone Remote on port `8003`)* Allow inbound TCP `8003` on your Private network in an elevated PowerShell (or pass `-AddFirewallRule` to `install.ps1`):
   ```powershell
   New-NetFirewallRule -DisplayName "UziMouse LAN Remote" -Direction Inbound -Protocol TCP -LocalPort 8003 -Profile Private -Action Allow
   ```

## Installation (Fedora / GNOME Wayland)

1. Ensure your user is in the `input` group and `/dev/uinput` is accessible:
   ```bash
   sudo usermod -aG input "$USER"
   echo 'KERNEL=="uinput", GROUP="input", MODE="0660", TAG+="uaccess"' | sudo tee /etc/udev/rules.d/99-uzimouse-uinput.rules
   sudo udevadm control --reload-rules && sudo udevadm trigger /dev/uinput
   ```
2. Build & install binary, GNOME Shell extension, and `systemd --user` service:
   ```bash
   ./scripts/install.sh
   ```
3. **Log out and log back in** once so GNOME Shell discovers the new `uzimouse@andreusd` extension, then enable it:
   ```bash
   gnome-extensions enable uzimouse@andreusd
   uzimouse check
   ```

## Configuration

Generate/edit `~/.config/uzimouse/config.toml` (Linux) or `%APPDATA%\uzimouse\config.toml` (Windows):
```bash
uzimouse init-config
```

### Customizing Triggers (`[general]`)
```toml
[general]
grid_trigger = "ShiftLeft+ControlLeft" # Default: press Left Shift, then Left Ctrl, release both
free_trigger = "ControlLeft+ShiftLeft" # Default: press Left Ctrl, then Left Shift, release both
tap_threshold_ms = 250                 # Max press-to-release ms for single-key triggers
chord_threshold_ms = 400               # Max press-to-release ms for multi-key chords
```
- **Revert to single-tap:** `grid_trigger = "ShiftLeft"`, `free_trigger = "ControlLeft"`
- **Any custom combination:** supports exact or side-agnostic modifiers (`ShiftLeft`/`LShift`/`Shift`, `ControlLeft`/`LCtrl`/`Ctrl`, `AltLeft`/`LAlt`/`Alt`, `MetaLeft`/`LWin`/`Win`), `CapsLock`, `F1`–`F12`, `Space`, letters, digits, etc., joined with `+` in press order (e.g. `"Ctrl+Alt"`, `"Alt+G"`, `"CapsLock"`). Set to `"none"` or `""` to disable a mode trigger.
