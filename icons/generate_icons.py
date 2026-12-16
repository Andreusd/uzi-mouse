#!/usr/bin/env python3
"""Generate crisp, high-visibility 48x48 system tray icons for UziMouse.

Colors the entire mouse silhouette for each state so the active mode is
instantly readable even from TV distance on a 4K scaled display:
  - ready:  clean neutral gray (blends naturally into GNOME's top bar when idle)
  - grid:   vivid blue
  - free:   vivid amber/orange
  - paused: dark muted gray with pause bars (when paused from tray menu)
"""

from __future__ import annotations

from pathlib import Path

import cairo

ICONS_DIR = Path(__file__).resolve().parent


def draw_icon(
    out_path: Path,
    body_rgba: tuple[float, float, float, float],
    paused: bool = False,
) -> None:
    size = 48
    surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    ctx = cairo.Context(surf)
    ctx.set_antialias(cairo.ANTIALIAS_BEST)
    ctx.set_line_cap(cairo.LINE_CAP_ROUND)
    ctx.set_line_join(cairo.LINE_JOIN_ROUND)

    # Bold full-height mouse silhouette (scaled cleanly for 48x48 HiDPI tray)
    cx = 24.0
    top_y = 4.0
    bot_y = 44.0
    half_w = 14.0
    r_top = 12.0
    r_bot = 13.0

    ctx.new_sub_path()
    ctx.move_to(cx - half_w, top_y + r_top)
    ctx.curve_to(cx - half_w, top_y, cx + half_w, top_y, cx + half_w, top_y + r_top)
    ctx.line_to(cx + half_w, bot_y - r_bot)
    ctx.curve_to(cx + half_w, bot_y, cx - half_w, bot_y, cx - half_w, bot_y - r_bot)
    ctx.close_path()

    # Full-body state color + strong dark outline for contrast on any top bar
    ctx.set_source_rgba(*body_rgba)
    ctx.fill_preserve()
    ctx.set_line_width(2.4)
    ctx.set_source_rgba(0.08, 0.09, 0.12, 0.92)
    ctx.stroke()

    # High-contrast dark interior details
    ctx.set_source_rgba(0.10, 0.12, 0.16, 0.92)
    if paused:
        # Bold pause bars in center of mouse body
        ctx.set_line_width(4.2)
        ctx.move_to(cx - 4.5, 16.0)
        ctx.line_to(cx - 4.5, 32.0)
        ctx.move_to(cx + 4.5, 16.0)
        ctx.line_to(cx + 4.5, 32.0)
        ctx.stroke()
    else:
        # Horizontal button divider
        ctx.set_line_width(2.4)
        ctx.move_to(cx - half_w + 2.4, 21.5)
        ctx.line_to(cx + half_w - 2.4, 21.5)
        ctx.stroke()

        # Center vertical split
        ctx.set_line_width(2.2)
        ctx.move_to(cx, top_y + 2.0)
        ctx.line_to(cx, 21.5)
        ctx.stroke()

        # Bold scroll wheel pill
        ctx.set_line_width(4.8)
        ctx.move_to(cx, 10.5)
        ctx.line_to(cx, 16.5)
        ctx.stroke()

    surf.write_to_png(str(out_path))
    print(f"Generated {out_path.name}")


def generate_all() -> None:
    ICONS_DIR.mkdir(parents=True, exist_ok=True)
    draw_icon(ICONS_DIR / "uzimouse-ready.png", body_rgba=(0.82, 0.85, 0.90, 0.92))
    draw_icon(ICONS_DIR / "uzimouse-grid.png", body_rgba=(0.22, 0.65, 1.00, 1.0))
    draw_icon(ICONS_DIR / "uzimouse-free.png", body_rgba=(1.00, 0.68, 0.12, 1.0))
    draw_icon(
        ICONS_DIR / "uzimouse-paused.png",
        body_rgba=(0.42, 0.44, 0.48, 0.78),
        paused=True,
    )


if __name__ == "__main__":
    generate_all()
