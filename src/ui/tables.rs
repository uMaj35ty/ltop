//! 表格网格与列表栈的多盒排布(单盒独占 vs 网格切换的阈值)。

use std::sync::Mutex;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::Frame;

use crate::app::{App, BOX_CONNS, BOX_LAN, BOX_PROCS};

use super::*;
/// Column widths from a fixed width vocabulary — never from live content.
/// A rate flipping between "999B/s" and "1.0KiB/s" must not resize the table
/// every tick, so the bases are constants per table; spare width is spread
/// evenly with a per-column growth cap. The result depends only on the box
/// width, which makes the layout completely stable between frames.
pub(crate) fn fit_columns(
    base: &[usize],
    flex: usize,
    flex_min: usize,
    flex_max: usize,
    total: u16,
    spacing: usize,
) -> Vec<Constraint> {
    let n = base.len();
    if n == 0 {
        return Vec::new();
    }
    let avail = (total as usize).saturating_sub(spacing * n.saturating_sub(1));
    let fixed: usize = base
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != flex)
        .map(|(_, w)| *w)
        .sum();
    let room = avail.saturating_sub(fixed);
    let mut want = base.to_vec();
    // keep the flexible column visible even when the fixed ones already
    // overflow; the right edge clips, which is the least bad option
    want[flex] = if room >= flex_min {
        room.min(flex_max.max(flex_min))
    } else {
        flex_min
    };

    let base_sum: usize = want.iter().sum();
    if base_sum > avail {
        // even the fixed vocabulary does not fit: keep every column and let
        // the right edge clip, rather than hiding the name column entirely
        return want.iter().map(|&w| Constraint::Length(w as u16)).collect();
    }
    let max_grow: Vec<usize> = want.iter().map(|&w| (w / 2).max(2)).collect();
    let mut grow = vec![0usize; n];
    let mut slack = avail - base_sum;
    let mut progressed = true;
    while slack > 0 && progressed {
        progressed = false;
        for i in 0..n {
            if slack == 0 {
                break;
            }
            if grow[i] < max_grow[i] {
                grow[i] += 1;
                slack -= 1;
                progressed = true;
            }
        }
    }
    want.iter()
        .zip(&grow)
        .map(|(&w, &g)| Constraint::Length((w + g) as u16))
        .collect()
}

/// Table area: a grid of two columns where width allows, otherwise a stack.
/// Heights follow the boxes' ideal row counts so a short list is not padded
/// with blank space while a long one scrolls.
pub(crate) fn draw_table_grid(f: &mut Frame, area: Rect, app: &App, ids: &[usize]) {
    if ids.is_empty() {
        return;
    }
    let grid = area.width >= TABLE_GRID_MIN_W && ids.len() > 1;
    if !grid {
        // 非经典布局的列表栈无需中线对齐
        draw_list_stack(f, area, app, ids, false);
        return;
    }
    let row_ideals: Vec<u16> = ids
        .chunks(2)
        .map(|pair| {
            pair.iter()
                .map(|&i| box_ideal_rows(app, i))
                .max()
                .unwrap_or(4)
        })
        .collect();
    // in each grid row the process table (conns/procs) gets the spare height
    // — spare targets are the GLOBAL indices of those boxes (alloc_heights
    // indexes into the ideals vec); none visible ⇒ spread evenly
    let spare_rows: Vec<usize> = ids
        .iter()
        .enumerate()
        .filter(|(_, &i)| matches!(i, BOX_CONNS | BOX_PROCS))
        .map(|(i, _)| i)
        .collect();
    let desired = alloc_heights(&row_ideals, area.height, &spare_rows);
    let hs = LIST_ALLOC
        .lock()
        .unwrap()
        .update(desired, area.height, std::time::Instant::now());
    let cons: Vec<Constraint> = hs.iter().map(|&h| Constraint::Length(h)).collect();
    let rows = Layout::vertical(cons).split(area);
    for (pair, r) in ids.chunks(2).zip(rows.iter()) {
        if pair.len() == 1 {
            draw_box(f, *r, app, pair[0]);
        } else {
            let cols = Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]).split(*r);
            draw_box(f, cols[0], app, pair[0]);
            draw_box(f, cols[1], app, pair[1]);
        }
    }
}

/// Stack list boxes by their ideal heights; spare space is spread evenly and
/// when short they shrink proportionally (each keeps at least 3 rows).
pub(crate) fn draw_list_stack(f: &mut Frame, area: Rect, app: &App, ids: &[usize], snap_mid: bool) {
    // classic:LAN+CONNS 组钉在列的上半,底边与左列 NET|DISK 分界(中线)对齐;
    // PROCS+DISKS 在下半。组的开拆点是第一个非 LAN/CONNS 的盒子。
    if snap_mid {
        let bi = ids
            .iter()
            .position(|&i| !matches!(i, BOX_LAN | BOX_CONNS))
            .unwrap_or(ids.len());
        if bi > 0 && bi < ids.len() {
            // 与左列 NET|DISK 相同的 Fill(1)+Fill(1) 分法,奇数高度时余行
            // 给上半,两侧分界线逐行重合
            let parts = Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)]).split(area);
            // 上半组里 LAN 单独算:钉一个矮个头上限(滚动可见全量),
            // 剩余全部让给信息量最大的 CONNS
            // LAN 钉矮个头的前提是 CONNS 可见(矮个头是为给 CONNS 让位);
            // CONNS hide 后上组只剩 LAN,应占满上半而非留空
            if ids[0] == BOX_LAN && ids.contains(&BOX_CONNS) && ids.len() > 2 {
                // 内层 clamp 的上界恒 ≥ 下界(1≤6),迷你终端不会 panic
                let lan_h = box_ideal_rows(app, BOX_LAN).min(LAN_BOX_MAX_ROWS).clamp(
                    1,
                    (parts[0].height.saturating_sub(3)).clamp(1, LAN_BOX_MAX_ROWS),
                );
                let sub = Layout::vertical([Constraint::Length(lan_h), Constraint::Fill(1)])
                    .split(parts[0]);
                draw_box(f, sub[0], app, ids[0]);
                draw_table_group(f, sub[1], app, &ids[1..bi], &LIST_ALLOC_TOP);
            } else {
                draw_table_group(f, parts[0], app, &ids[..bi], &LIST_ALLOC_TOP);
            }
            draw_table_group(f, parts[1], app, &ids[bi..], &LIST_ALLOC_BOTTOM);
            return;
        }
    }
    draw_table_group(f, area, app, ids, &LIST_ALLOC);
}

pub(crate) fn draw_table_group(
    f: &mut Frame,
    area: Rect,
    app: &App,
    ids: &[usize],
    alloc: &Mutex<StableAlloc>,
) {
    if ids.is_empty() || area.height == 0 {
        return;
    }
    let ideals: Vec<u16> = ids.iter().map(|&i| box_ideal_rows(app, i)).collect();
    let spare_to: Vec<usize> = ids
        .iter()
        .enumerate()
        .filter(|&(_, id)| matches!(*id, BOX_CONNS | BOX_PROCS))
        .map(|(i, _)| i)
        .collect();
    let desired = alloc_heights(&ideals, area.height, &spare_to);
    let hs = alloc
        .lock()
        .unwrap()
        .update(desired, area.height, std::time::Instant::now());
    let cons: Vec<Constraint> = hs.iter().map(|&h| Constraint::Length(h)).collect();
    let parts = Layout::vertical(cons).split(area);
    for (&id, r) in ids.iter().zip(parts.iter()) {
        draw_box(f, *r, app, id);
    }
}
