//! 盒子高度/列宽分配:StableAlloc 稳定分配、理想行数、横竖分栏。

use std::sync::Mutex;

use crate::app::{App, BOX_CONNS, BOX_DISKS, BOX_LAN, BOX_PROCS};

use super::*;
/// Minimum rows a graph box can usefully show: one section header + a 3-row
/// braille plot.
pub(crate) const GRAPH_MIN_ROWS: u16 = 4;
/// A list box never asks for more than this before the others get their share.
pub(crate) const LIST_MAX_ROWS: u16 = 12;
/// Below this width a table row of four boxes squeezes each box past useful
/// column widths, so tables stack instead of forming a grid.
pub(crate) const TABLE_GRID_MIN_W: u16 = 100;

/// Applied-heights memory with hysteresis. Live row counts change every tick
/// (a connection opens, a process shows activity), and recomputing the split
/// from them moves every box by a row or two. A new allocation is only
/// adopted when it differs by `MIN_DELTA` rows and has persisted for
/// `SETTLE`, so genuine changes land while transient blips are ignored.
/// A terminal resize always re-applies immediately.
pub(crate) struct StableAlloc {
    applied: Vec<u16>,
    total: u16,
    last: Option<std::time::Instant>,
}

impl StableAlloc {
    pub(crate) const fn new() -> Self {
        Self {
            applied: Vec::new(),
            total: 0,
            last: None,
        }
    }

    pub(crate) fn update(
        &mut self,
        desired: Vec<u16>,
        total: u16,
        now: std::time::Instant,
    ) -> Vec<u16> {
        const MIN_DELTA: i32 = 4;
        const SETTLE: std::time::Duration = std::time::Duration::from_secs(3);
        let reset = self.applied.len() != desired.len() || self.total != total;
        if reset || self.last.is_none() {
            self.applied = desired;
            self.total = total;
            self.last = Some(now);
            return self.applied.clone();
        }
        // Adopt the whole allocation or none of it: taking only the boxes
        // that grew would break the invariant that the heights sum to the
        // available space, and the overflow would clip the last box.
        if now.duration_since(self.last.unwrap_or(now)) >= SETTLE {
            let moved = desired
                .iter()
                .zip(&self.applied)
                .any(|(d, a)| (*d as i32 - *a as i32).abs() >= MIN_DELTA);
            if moved && desired.iter().sum::<u16>() == total {
                self.applied = desired;
                self.last = Some(now);
            }
        }
        self.applied.clone()
    }
}

pub(crate) static LIST_ALLOC: Mutex<StableAlloc> = Mutex::new(StableAlloc::new());
pub(crate) static VERT_ALLOC: Mutex<StableAlloc> = Mutex::new(StableAlloc::new());
// classic 右列按中线分组后,上(LAN+CONNS)/下(PROCS+DISKS)各自平滑
pub(crate) static LIST_ALLOC_TOP: Mutex<StableAlloc> = Mutex::new(StableAlloc::new());
/// classic 里 LAN 盒的高度上限:它可滚动,不必随设备数膨胀挤占 CONNS
pub(crate) const LAN_BOX_MAX_ROWS: u16 = 6;
pub(crate) static LIST_ALLOC_BOTTOM: Mutex<StableAlloc> = Mutex::new(StableAlloc::new());

/// Split `total` rows among `ideals`: everyone gets their ideal while there is
/// room, but the spare height goes only to the boxes listed in `spare_to`
/// (process tables) so short lan/disks lists don't waste rows. When space is
/// short everything shrinks proportionally down to 3 rows each (border + one
/// content line).
pub(crate) fn alloc_heights(ideals: &[u16], total: u16, spare_to: &[usize]) -> Vec<u16> {
    let n = ideals.len();
    if n == 0 {
        return Vec::new();
    }
    let sum: u16 = ideals.iter().sum();
    let mut out = ideals.to_vec();
    if total >= sum {
        let spare = total - sum;
        let targets: Vec<usize> = if spare_to.is_empty() {
            (0..n).collect()
        } else {
            spare_to.iter().copied().filter(|&i| i < n).collect()
        };
        if !targets.is_empty() {
            let base = spare / targets.len() as u16;
            let rem = spare % targets.len() as u16;
            for (k, &i) in targets.iter().enumerate() {
                out[i] += base + u16::from((k as u16) < rem);
            }
        }
        let used: u16 = out.iter().sum();
        if let Some(last) = out.last_mut() {
            *last += total.saturating_sub(used);
        }
        return out;
    }
    let min_each = 3u16;
    if total <= min_each * n as u16 {
        // pathological terminal: equal shares, borders win
        return vec![(total / n as u16).max(1); n];
    }
    let usable = total - min_each * n as u16;
    let flex: u32 = ideals
        .iter()
        .map(|h| h.saturating_sub(min_each) as u32)
        .sum();
    let mut out = vec![min_each; n];
    if flex > 0 {
        let mut assigned = 0u16;
        for (i, &h) in ideals.iter().enumerate() {
            let share = (h.saturating_sub(min_each) as u32)
                .saturating_mul(usable as u32)
                .saturating_div(flex) as u16;
            out[i] += share;
            assigned += share;
        }
        // rounding remainder goes to the box that wanted the most
        let rem = usable - assigned;
        let biggest = ideals
            .iter()
            .enumerate()
            .max_by_key(|(_, &h)| h)
            .map(|(i, _)| i)
            .unwrap_or(0);
        out[biggest] += rem;
    }
    out
}

/// Classic layout width split (graphs_w, tables_w). Lists are the priority:
/// they keep at least half the width and take up to `need` columns, while the
/// graphs shrink down to `graph_min` before losing anything else.
pub(crate) fn split_horizontal(w: u16, need: u16, graph_min: u16) -> (u16, u16) {
    let tables = (w / 2).max(need.min(w.saturating_sub(graph_min)));
    (w.saturating_sub(tables), tables)
}

/// Vertical split for wide/tall (graphs_h, tables_h). Lists get their ideal
/// height first; the graphs absorb the surplus but are capped at half the
/// height — on full-screen terminals the surplus flows back to the lists
/// instead of letting the two charts balloon to 4/5 of the screen. Only when
/// the lists themselves shrink below ideal do graphs give way down to
/// `graph_min`, after which the lists start scrolling.
pub(crate) fn split_vertical(h: u16, graph_min: u16, tables_ideal: u16) -> (u16, u16) {
    let graph_cap = h / 2;
    let tables = if h.saturating_sub(tables_ideal) > graph_cap {
        h - graph_cap
    } else {
        tables_ideal.clamp(3, h.saturating_sub(graph_min).max(3))
    };
    (h.saturating_sub(tables), tables)
}

/// Rows a list box would like (content + border + table header), capped and
/// rounded up to an even number: a connection opening/closing then changes the
/// requested height only every other row, so the graph/list split does not
/// breathe on every tick.
pub(crate) fn list_ideal_rows(rows: usize) -> u16 {
    let h = ((rows as u16).saturating_add(3)).clamp(4, LIST_MAX_ROWS);
    (h + 1) & !1
}

pub(crate) fn box_ideal_rows(app: &App, idx: usize) -> u16 {
    match idx {
        BOX_LAN => list_ideal_rows(app.lan.neighbors.len()),
        BOX_CONNS => list_ideal_rows(app.conn.conns.len()),
        BOX_PROCS => list_ideal_rows(app.proc.procs.len()),
        BOX_DISKS => list_ideal_rows(disk_rows(app).len()),
        _ => GRAPH_MIN_ROWS,
    }
}

/// Rows the table area needs: side by side (grid) the two boxes of a row share
/// a height, stacked they add up.
pub(crate) fn tables_ideal_h(app: &App, ids: &[usize], width: u16) -> u16 {
    if ids.is_empty() {
        return 0;
    }
    if width < TABLE_GRID_MIN_W {
        return ids.iter().map(|&i| box_ideal_rows(app, i)).sum();
    }
    ids.chunks(2)
        .map(|pair| {
            pair.iter()
                .map(|&i| box_ideal_rows(app, i))
                .max()
                .unwrap_or(0)
        })
        .sum()
}
