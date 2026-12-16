/**
 * UziMouse GNOME Shell Overlay Extension (`uzimouse@andreusd`)
 *
 * Exposes session D-Bus service `org.uzimouse.Overlay` at `/org/uzimouse/Overlay`:
 * - Ping() -> uint32
 * - Monitors() -> a(uiiiidb)
 * - Pointer() -> (iii)
 * - ShowGrid(payload_json)
 * - ShowFree(payload_json)
 * - Hide()
 *
 * Purely renders visual overlays on Main.layoutManager.uiGroup (non-reactive,
 * never steals focus or intercepts mouse clicks). Zero network access.
 */

import Cairo from "cairo";
import Gio from "gi://Gio";
import St from "gi://St";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import { Extension } from "resource:///org/gnome/shell/extensions/extension.js";

const BUS_NAME = "org.uzimouse.Overlay";
const OBJECT_PATH = "/org/uzimouse/Overlay";
const INTERFACE_NAME = "org.uzimouse.Overlay";
const INTERFACE_VERSION = 1;

const INTERFACE_XML = `
<node>
  <interface name="${INTERFACE_NAME}">
    <method name="Ping">
      <arg type="u" direction="out" name="version"/>
    </method>
    <method name="Monitors">
      <arg type="a(uiiiidb)" direction="out" name="monitors"/>
    </method>
    <method name="Pointer">
      <arg type="i" direction="out" name="x"/>
      <arg type="i" direction="out" name="y"/>
      <arg type="i" direction="out" name="monitor"/>
    </method>
    <method name="ShowGrid">
      <arg type="s" direction="in" name="payload_json"/>
    </method>
    <method name="ShowFree">
      <arg type="s" direction="in" name="payload_json"/>
    </method>
    <method name="Hide"/>
  </interface>
</node>`;

export default class UziMouseOverlayExtension extends Extension {
  _exportedObject = null;
  _busNameId = 0;
  _gridArea = null;
  _freePill = null;
  _gridPayload = null;

  enable() {
    this._gridArea = new St.DrawingArea({
      reactive: false,
      visible: false,
      x: 0,
      y: 0,
      width: 1,
      height: 1,
    });
    this._gridArea.connect("repaint", (area) => this._drawGrid(area));
    Main.layoutManager.uiGroup.add_child(this._gridArea);

    this._freePill = new St.Label({
      reactive: false,
      visible: false,
      style:
        "background-color: rgba(15, 20, 32, 0.88); " +
        "color: #ffffff; " +
        "border: 1.5px solid rgba(74, 158, 255, 0.85); " +
        "border-radius: 10px; " +
        "padding: 6px 14px; " +
        "font-size: 13px; " +
        "font-weight: 600;",
    });
    Main.layoutManager.uiGroup.add_child(this._freePill);

    this._exportedObject = Gio.DBusExportedObject.wrapJSObject(
      INTERFACE_XML,
      this
    );
    this._exportedObject.export(Gio.DBus.session, OBJECT_PATH);

    this._busNameId = Gio.bus_own_name(
      Gio.BusType.SESSION,
      BUS_NAME,
      Gio.BusNameOwnerFlags.NONE,
      null,
      null,
      (_conn, name) => console.warn(`uzimouse: lost D-Bus name ${name}`)
    );
  }

  disable() {
    if (this._busNameId) {
      Gio.bus_unown_name(this._busNameId);
      this._busNameId = 0;
    }
    if (this._exportedObject) {
      this._exportedObject.unexport();
      this._exportedObject = null;
    }
    if (this._gridArea) {
      Main.layoutManager.uiGroup.remove_child(this._gridArea);
      this._gridArea.destroy();
      this._gridArea = null;
    }
    if (this._freePill) {
      Main.layoutManager.uiGroup.remove_child(this._freePill);
      this._freePill.destroy();
      this._freePill = null;
    }
    this._gridPayload = null;
  }

  // --- D-Bus Methods ---

  Ping() {
    return INTERFACE_VERSION;
  }

  Monitors() {
    const display = global.display;
    const primaryIdx = display.get_primary_monitor();
    const list = [];
    for (let i = 0; i < display.get_n_monitors(); i++) {
      const g = display.get_monitor_geometry(i);
      list.push([
        i,
        g.x,
        g.y,
        g.width,
        g.height,
        display.get_monitor_scale(i),
        i === primaryIdx,
      ]);
    }
    return list;
  }

  Pointer() {
    const [x, y] = global.get_pointer();
    const mon = global.display.get_current_monitor();
    return [x, y, mon];
  }

  ShowGrid(payloadJson) {
    try {
      const payload = JSON.parse(payloadJson);
      this._gridPayload = payload;
      const rect = payload.state.monitor_rect;

      if (this._freePill) {
        this._freePill.hide();
      }
      if (this._gridArea) {
        this._gridArea.set_position(Math.round(rect.x), Math.round(rect.y));
        this._gridArea.set_size(
          Math.max(1, Math.round(rect.width)),
          Math.max(1, Math.round(rect.height))
        );
        this._gridArea.show();
        Main.layoutManager.uiGroup.set_child_above_sibling(
          this._gridArea,
          null
        );
        this._gridArea.queue_repaint();
      }
    } catch (e) {
      console.error(`uzimouse ShowGrid error: ${e}`);
    }
  }

  ShowFree(payloadJson) {
    try {
      const state = JSON.parse(payloadJson);
      if (this._gridArea) {
        this._gridArea.hide();
      }
      this._gridPayload = null;

      if (this._freePill) {
        const speedPx =
          typeof state.base_speed_px_per_sec === "number"
            ? ` [${Math.round(state.base_speed_px_per_sec)} px/s]`
            : "";
        const speedTag =
          state.speed_mode === "fast"
            ? " [FAST]"
            : state.speed_mode === "slow"
            ? " [PRECISE]"
            : "";
        const dragTag = state.dragging ? " [DRAGGING]" : "";
        this._freePill.set_text(
          `UziMouse${speedPx}${speedTag}${dragTag}  •  Arrows: Move  •  [ / ]: Speed  •  Space: Click/Drag  •  R: Right  •  M: Middle  •  Esc/Ctrl: Exit`
        );

        const borderColor = state.dragging
          ? "rgba(255, 160, 40, 0.95)"
          : "rgba(74, 158, 255, 0.9)";
        this._freePill.set_style(
          "background-color: rgba(15, 20, 32, 0.88); " +
            "color: #ffffff; " +
            `border: 1.5px solid ${borderColor}; ` +
            "border-radius: 10px; " +
            "padding: 6px 14px; " +
            "font-size: 13px; " +
            "font-weight: 600;"
        );

        const monIdx = global.display.get_current_monitor();
        const geom = global.display.get_monitor_geometry(monIdx);
        this._freePill.show();
        Main.layoutManager.uiGroup.set_child_above_sibling(
          this._freePill,
          null
        );
        const [, natW] = this._freePill.get_preferred_width(-1);
        const px = Math.round(geom.x + (geom.width - natW) / 2);
        const py = Math.round(geom.y + 18);
        this._freePill.set_position(px, py);
      }
    } catch (e) {
      console.error(`uzimouse ShowFree error: ${e}`);
    }
  }

  Hide() {
    this._gridPayload = null;
    if (this._gridArea) {
      this._gridArea.hide();
    }
    if (this._freePill) {
      this._freePill.hide();
    }
  }

  // --- Cairo Grid Renderer ---

  _drawGrid(area) {
    if (!this._gridPayload) {
      return;
    }

    const { state, style } = this._gridPayload;
    const [w, h] = area.get_surface_size();
    const cr = area.get_context();

    // Clear surface
    cr.setOperator(Cairo.Operator.CLEAR);
    cr.paint();
    cr.setOperator(Cairo.Operator.OVER);

    const cols = state.col_labels.length;
    const rows = state.row_labels.length;
    if (cols === 0 || rows === 0) {
      cr.$dispose();
      return;
    }

    const cellW = w / cols;
    const cellH = h / rows;

    // 1. Backdrop fill
    const bg = style.bg_rgba ?? [0.06, 0.08, 0.12, 0.36];
    cr.setSourceRGBA(bg[0], bg[1], bg[2], bg[3]);
    cr.rectangle(0, 0, w, h);
    cr.fill();

    const isSubgrid = state.stage.stage === "subgrid";
    const selectedCol =
      state.stage.stage === "main" ? state.stage.selected_col : state.stage.col;

    // 2. Highlight selected column in Main stage
    if (!isSubgrid && selectedCol !== null && selectedCol !== undefined) {
      const hl = style.highlight_rgba ?? [0.2, 0.55, 0.98, 0.28];
      cr.setSourceRGBA(hl[0], hl[1], hl[2], hl[3]);
      cr.rectangle(selectedCol * cellW, 0, cellW, h);
      cr.fill();
    }

    // 3. Main grid lines
    const gl = style.grid_line_rgba ?? [1.0, 1.0, 1.0, 0.28];
    cr.setLineWidth(1.0);
    cr.setSourceRGBA(gl[0], gl[1], gl[2], isSubgrid ? gl[3] * 0.45 : gl[3]);
    for (let c = 1; c < cols; c++) {
      const x = Math.round(c * cellW) + 0.5;
      cr.moveTo(x, 0);
      cr.lineTo(x, h);
    }
    for (let r = 1; r < rows; r++) {
      const y = Math.round(r * cellH) + 0.5;
      cr.moveTo(0, y);
      cr.lineTo(w, y);
    }
    cr.stroke();

    // 4. Main cell labels
    const txt = style.text_rgba ?? [1.0, 1.0, 1.0, 0.95];
    const dim = style.dimmed_text_rgba ?? [1.0, 1.0, 1.0, 0.22];
    const fontSize = Math.max(10, Math.min(cellH * 0.56, cellW * 0.22, 18));
    cr.selectFontFace(
      "Sans",
      Cairo.FontSlant.NORMAL,
      Cairo.FontWeight.BOLD
    );
    cr.setFontSize(fontSize);

    for (let c = 0; c < cols; c++) {
      const colActive =
        !isSubgrid && (selectedCol === null || selectedCol === undefined || selectedCol === c);
      for (let r = 0; r < rows; r++) {
        if (isSubgrid && c === state.stage.col && r === state.stage.row) {
          continue; // Subgrid draws inside this cell instead
        }
        const label = `${state.col_labels[c]}${state.row_labels[r]}`;
        const cx = (c + 0.5) * cellW;
        const cy = (r + 0.5) * cellH;
        const color = colActive ? txt : dim;
        this._drawCenteredText(cr, label, cx, cy, color, colActive);
      }
    }

    // 5. Subgrid inside the selected cell (Step 2)
    if (isSubgrid) {
      const cx0 = state.stage.col * cellW;
      const cy0 = state.stage.row * cellH;
      const sCols = state.subgrid_cols;
      const sRows = state.subgrid_rows;
      const subW = cellW / sCols;
      const subH = cellH / sRows;

      // Stronger dark backing for crisp readability
      cr.setSourceRGBA(0.05, 0.1, 0.2, 0.82);
      cr.rectangle(cx0, cy0, cellW, cellH);
      cr.fill();

      // Subgrid internal lines
      const sl = style.subgrid_line_rgba ?? [0.45, 0.8, 1.0, 0.72];
      cr.setLineWidth(1.0);
      cr.setSourceRGBA(sl[0], sl[1], sl[2], sl[3] * 0.65);
      for (let sc = 1; sc < sCols; sc++) {
        const sx = cx0 + sc * subW;
        cr.moveTo(sx, cy0);
        cr.lineTo(sx, cy0 + cellH);
      }
      for (let sr = 1; sr < sRows; sr++) {
        const sy = cy0 + sr * subH;
        cr.moveTo(cx0, sy);
        cr.lineTo(cx0 + cellW, sy);
      }
      cr.stroke();

      // Bright outer border around selected cell
      cr.setLineWidth(2.0);
      cr.setSourceRGBA(sl[0], sl[1], sl[2], 0.95);
      cr.rectangle(cx0 + 1, cy0 + 1, cellW - 2, cellH - 2);
      cr.stroke();

      // Subgrid labels
      const subFont = Math.max(8, Math.min(subH * 0.78, subW * 0.68, 14));
      cr.setFontSize(subFont);
      for (let idx = 0; idx < state.subgrid_labels.length; idx++) {
        const sc = idx % sCols;
        const sr = Math.floor(idx / sCols);
        if (sr >= sRows) break;
        const lbl = state.subgrid_labels[idx];
        const tx = cx0 + (sc + 0.5) * subW;
        const ty = cy0 + (sr + 0.5) * subH;
        this._drawCenteredText(cr, lbl, tx, ty, [1.0, 1.0, 1.0, 1.0], true);
      }
    }

    // 6. Action badge in top-right corner of monitor
    this._drawActionBadge(cr, w, state.action, isSubgrid);

    cr.$dispose();
  }

  _drawCenteredText(cr, text, cx, cy, rgba, shadow) {
    const ext = cr.textExtents(text);
    const x = cx - ext.width / 2 - ext.xBearing;
    const y = cy - ext.height / 2 - ext.yBearing;

    if (shadow) {
      cr.setSourceRGBA(0.0, 0.0, 0.0, 0.85);
      cr.moveTo(x + 1, y + 1);
      cr.showText(text);
    }
    cr.setSourceRGBA(rgba[0], rgba[1], rgba[2], rgba[3]);
    cr.moveTo(x, y);
    cr.showText(text);
  }

  _drawActionBadge(cr, surfaceW, action, isSubgrid) {
    const labels = {
      left_click: "LEFT CLICK",
      right_click: "RIGHT CLICK",
      middle_click: "MIDDLE CLICK",
      move_only: "MOVE ONLY",
    };
    const colors = {
      left_click: [0.25, 0.62, 1.0, 0.92],
      right_click: [0.95, 0.35, 0.35, 0.92],
      middle_click: [0.85, 0.65, 0.2, 0.92],
      move_only: [0.68, 0.45, 0.95, 0.92],
    };

    const actionText = labels[action] ?? "LEFT CLICK";
    const stepHint = isSubgrid
      ? "Subgrid key: Click  •  Space: Center  •  Shift: Right  •  Alt: Middle"
      : "Col + Row  •  1:Left 2:Right 3:Middle  •  Tab: Monitor  •  Esc: Cancel";
    const badge = `UziMouse  [${actionText}]  •  ${stepHint}`;

    cr.selectFontFace(
      "Sans",
      Cairo.FontSlant.NORMAL,
      Cairo.FontWeight.BOLD
    );
    cr.setFontSize(12);
    const ext = cr.textExtents(badge);
    const padX = 12;
    const padY = 6;
    const boxW = ext.width + padX * 2;
    const boxH = ext.height + padY * 2;
    const bx = (surfaceW - boxW) / 2;
    const by = 12;

    cr.setSourceRGBA(0.05, 0.07, 0.12, 0.86);
    cr.rectangle(bx, by, boxW, boxH);
    cr.fill();

    const col = colors[action] ?? colors.left_click;
    cr.setLineWidth(1.5);
    cr.setSourceRGBA(col[0], col[1], col[2], col[3]);
    cr.rectangle(bx, by, boxW, boxH);
    cr.stroke();

    cr.setSourceRGBA(1.0, 1.0, 1.0, 0.96);
    cr.moveTo(bx + padX - ext.xBearing, by + padY - ext.yBearing);
    cr.showText(badge);
  }
}
