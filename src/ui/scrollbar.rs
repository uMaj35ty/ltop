//! 滚动条几何与交互:列位、命中、拖拽。

use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::{App, BOX_DISKS};

use super::*;
/// Append a "+N more rows" hint to a title rest string when a list scrolls
pub(crate) fn scroll_hint(list_len: usize, off: usize, area: Rect) -> String {
    let visible = area.height.saturating_sub(3); // borders + table header
    let hidden = list_len.saturating_sub(off + visible as usize);
    if hidden > 0 {
        format!("+{hidden}")
    } else {
        String::new()
    }
}

/// btop-style overflow scrollbar, drawn in the rightmost content column of a
/// list box: `↑` above, `↓` below, a one-row `█` thumb on a blank track.
/// Position is the scroll fraction over `len - visible`; focus-independent.
/// Returns the column rect (data rows only, header row excluded) or None
/// when the list fits.
pub(crate) fn scrollbar_col(inner: Rect, len: usize, visible: usize) -> Option<Rect> {
    scrollbar_col_at(inner, len, visible, 1) // 数据行从表头下一行开始
}

/// 同 `scrollbar_col`,但数据区起点由调用方给:`header_rows` 是列表顶部的
/// 非数据行数(有表头的表传 1,告警这类无表头盒传 0——否则整条滚动条
/// 相对它代表的内容错一行)
pub(crate) fn scrollbar_col_at(
    inner: Rect,
    len: usize,
    visible: usize,
    header_rows: u16,
) -> Option<Rect> {
    if inner.width < 4 || inner.height < 4 || len <= visible.max(1) {
        return None;
    }
    Some(Rect {
        x: inner.right().saturating_sub(1),
        y: inner.y + header_rows,
        width: 1,
        height: inner.height.saturating_sub(header_rows),
    })
}

/// thumb row inside the scrollbar column for a clamped offset
pub(crate) fn scrollbar_thumb_row(col: Rect, len: usize, off: usize, visible: usize) -> u16 {
    let track = col.height.saturating_sub(2); // rows between the arrows
    if track == 0 {
        return col.y + 1;
    }
    let span = len.saturating_sub(visible).max(1);
    let frac = (off.min(span)) as f64 / span as f64;
    col.y + 1 + (frac * (track - 1) as f64).round() as u16
}

pub(crate) fn draw_scrollbar(f: &mut Frame, col: Rect, len: usize, off: usize, visible: usize) {
    let thumb = scrollbar_thumb_row(col, len, off, visible);
    let st = text().add_modifier(Modifier::BOLD);
    let lines: Vec<Line> = (0..col.height)
        .map(|i| {
            let ch = match i {
                0 => "\u{2191}",                        // ↑
                _ if i == col.height - 1 => "\u{2193}", // ↓
                _ if col.y + i == thumb => "\u{2588}",  // █
                _ => " ",
            };
            Line::from(Span::styled(ch, st))
        })
        .collect();
    f.render_widget(Paragraph::new(lines), col);
}

/// scroll geometry of the DISKS box shared by draw and input: (len, visible
/// data rows, clamped offset). Single source so mouse hit-testing matches
/// what was rendered.
pub fn disks_scroll_state(app: &App) -> (usize, usize, usize) {
    let len = list_len(app, BOX_DISKS);
    let visible = box_rect(BOX_DISKS)
        .map(|r| (r.height.saturating_sub(3)).max(1) as usize)
        .unwrap_or(1);
    (
        len,
        visible,
        app.scroll[BOX_DISKS].min(len.saturating_sub(visible)),
    )
}

/// what a click on the DISKS scrollbar column landed on; `grab` is the
/// click's offset from the thumb top for drag tracking
pub enum SbHit {
    PageUp,
    PageDown,
    Thumb { grab: u16 },
}

pub fn scrollbar_hit(col: u16, row: u16, len: usize, visible: usize, off: usize) -> Option<SbHit> {
    let inner = box_rect(BOX_DISKS).map(|r| Rect {
        x: r.x + 1,
        y: r.y + 1,
        width: r.width.saturating_sub(2),
        height: r.height.saturating_sub(2),
    })?;
    scrollbar_hit_at(inner, col, row, len, visible, off)
}

/// pure geometry kernel of the hit test (no global state; unit-testable)
pub(crate) fn scrollbar_hit_at(
    inner: Rect,
    col: u16,
    row: u16,
    len: usize,
    visible: usize,
    off: usize,
) -> Option<SbHit> {
    let bar = scrollbar_col(inner, len, visible)?;
    if col != bar.x || row < bar.y || row >= bar.y + bar.height {
        return None;
    }
    if row == bar.y {
        return Some(SbHit::PageUp);
    }
    if row == bar.y + bar.height - 1 {
        return Some(SbHit::PageDown);
    }
    let thumb = scrollbar_thumb_row(bar, len, off, visible);
    if row == thumb {
        Some(SbHit::Thumb {
            grab: row - bar.y - 1,
        })
    } else if row < thumb {
        Some(SbHit::PageUp)
    } else {
        Some(SbHit::PageDown)
    }
}

/// drag mapping: a row on the scrollbar track (with the recorded grab offset)
/// becomes a list offset. Inverse of the thumb-position math above.
pub fn scrollbar_drag(app: &mut App, row: u16, grab: u16) {
    let (len, visible, _) = disks_scroll_state(app);
    if let Some(inner) = box_rect(BOX_DISKS).map(|r| Rect {
        x: r.x + 1,
        y: r.y + 1,
        width: r.width.saturating_sub(2),
        height: r.height.saturating_sub(2),
    }) {
        scrollbar_drag_at(app, inner, len, visible, row, grab);
    }
}

/// pure geometry kernel of the drag mapping (no global state; unit-testable)
pub(crate) fn scrollbar_drag_at(
    app: &mut App,
    inner: Rect,
    len: usize,
    visible: usize,
    row: u16,
    grab: u16,
) {
    let Some(bar) = scrollbar_col(inner, len, visible) else {
        return;
    };
    let track = bar.height.saturating_sub(2);
    if track == 0 {
        return;
    }
    // clicked track position minus the grab offset, clamped to the track
    let pos = (i32::from(row) - i32::from(bar.y) - 1 - i32::from(grab)).clamp(0, i32::from(track));
    let span = len.saturating_sub(visible);
    let off = if track == 1 {
        if pos == 0 {
            0
        } else {
            span
        }
    } else {
        (pos as f64 / (track - 1) as f64 * span as f64).round() as usize
    };
    app.scroll[BOX_DISKS] = off.min(span);
}
