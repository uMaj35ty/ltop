//! fleet 盒子几何:place 分格、nodes/alerts 表的滚动与命中换算(纯函数)。

use ratatui::layout::{Constraint, Layout, Rect};

use crate::ui::{scrollbar_col, split_horizontal};

use super::*;
// ---- 鼠标 ----

/// 弹窗内边距后的内容矩形(命中判断用)
pub(crate) fn inner_of(r: Rect) -> Option<Rect> {
    (r.width >= 3 && r.height >= 3).then(|| Rect {
        x: r.x + 1,
        y: r.y + 1,
        width: r.width - 2,
        height: r.height - 2,
    })
}

/// nodes 表的选中下标:只有持焦才参与绘制与滚动锚定。未持焦时整表
/// 单行高绘制,滚动/命中换算也必须按"无选中"算——否则点行会错位一格
/// (tmux 真鼠标实测:焦点在 ¹fleet 时点 n3 选中 n2)
pub(crate) fn nodes_sel(ui: &UiState, displayed: &[String]) -> Option<usize> {
    if !ui.is_focused(BOX_NODES) {
        return None;
    }
    displayed.iter().position(|t| *t == ui.sel_target)
}

/// 视口滚到哪,选中跟到可见首行:滚动(拖拽/轨道/翻页)与选中锚定
/// 不再互相拉扯——follow 会把选中拉回可视区,旧版滚完一帧就被弹回
pub(crate) fn sel_follows_view(ui: &mut UiState, view: &UiView, sort: SortMode) {
    let displayed = sorted_order(&view.order, &view.samples, sort);
    let off = ui.scroll[BOX_NODES].min(displayed.len().saturating_sub(1));
    if let Some(t) = displayed.get(off) {
        ui.sel_target = t.clone();
    }
}

/// nodes 表几何(绘制与鼠标命中共用):cap/off/visible 与滚动条列
pub(crate) fn nodes_geom(
    ui: &UiState,
    view: &UiView,
    outer: Rect,
) -> (usize, usize, usize, Option<Rect>) {
    let displayed = sorted_order(&view.order, &view.samples, ui.sort);
    let len = displayed.len();
    let cap = rows_capacity(outer.height);
    let sel = nodes_sel(ui, &displayed);
    let off = follow(ui.scroll[BOX_NODES], sel, len, cap);
    let shown = rows_end(off, sel, len, cap);
    let inner = inner_of(outer).unwrap_or(outer);
    let visible = shown.saturating_sub(off).max(1);
    (len, off, visible, scrollbar_col(inner, len, visible))
}

/// 屏幕行 → nodes 表里的节点(header 占一行,选中行占两行)
pub(crate) fn node_at(ui: &UiState, view: &UiView, outer: Rect, row: u16) -> Option<String> {
    let inner = inner_of(outer)?;
    if row <= inner.y || row >= inner.bottom() {
        return None;
    }
    let displayed = sorted_order(&view.order, &view.samples, ui.sort);
    let cap = rows_capacity(outer.height);
    let sel = nodes_sel(ui, &displayed);
    let off = follow(ui.scroll[BOX_NODES], sel, displayed.len(), cap);
    let shown = rows_end(off, sel, displayed.len(), cap);
    let mut y = inner.y + 1;
    for (i, t) in displayed.iter().enumerate().take(shown).skip(off) {
        let h = if Some(i) == sel { 2 } else { 1 };
        if row >= y && row < y + h {
            return Some((*t).clone());
        }
        y += h;
    }
    None
}

/// ³alerts 的滚动钳制:一行一告警(选中行只占一行),与 nodes 表的
/// follow(选中两行)不同源。选中行必须留在可视区;无选中时只夹界
pub(crate) fn alert_follow(off: usize, sel: Option<usize>, len: usize, cap: usize) -> usize {
    if cap == 0 {
        return 0;
    }
    let max_off = len.saturating_sub(cap);
    match sel {
        None => off.min(max_off),
        Some(si) if si < off => si,
        Some(si) if si >= off + cap => (si + 1 - cap).min(max_off.max(si)),
        Some(_) => off.min(max_off),
    }
}

/// ³alerts 的滚动几何(len/off/vis):绘制与鼠标命中共用同一个函数,
/// 不许再分叉(旧版两处钳制不同,选中靠后时点击会选到被藏起的行)
pub(crate) fn alerts_geom(ui: &UiState, view: &UiView, inner: Rect) -> (usize, usize, usize) {
    let rows = alert_rows(view);
    let vis = inner.height as usize;
    let sel = ui
        .sel_alert
        .as_deref()
        .and_then(|k| rows.iter().position(|a| a.key == k));
    (
        rows.len(),
        alert_follow(ui.scroll[BOX_ALERTS], sel, rows.len(), vis),
        vis,
    )
}

/// 屏幕行 → ³alerts 里的告警 key(每行一行高,无表头)
pub(crate) fn alert_at(ui: &UiState, view: &UiView, outer: Rect, row: u16) -> Option<String> {
    let inner = inner_of(outer)?;
    if row < inner.y || row >= inner.bottom() {
        return None;
    }
    let (_n, off, _vis) = alerts_geom(ui, view, inner);
    alert_rows(view)
        .get((row - inner.y) as usize + off)
        .map(|a| a.key.clone())
}

/// 弹窗滚轮(帮助/节点详情/告警详情各自的味道)
pub(crate) fn scroll_modal(ui: &mut UiState, d: i32) {
    if ui.help {
        ui.help_scroll = (ui.help_scroll as i32 + d).max(0) as u16;
    } else if ui.detail.is_some() {
        ui.detail_scroll = (ui.detail_scroll as i32 + d * 2).max(0) as u16;
    } else if ui.alert_detail.is_some() {
        ui.alert_detail_scroll = (ui.alert_detail_scroll as i32 + d * 2).max(0) as u16;
    } else if ui.menu.is_some() {
        // 菜单只有几行、不用滚:滚轮 = 上下移动选中行(与 ↑↓ 同义)
        menu_move(ui, d);
    }
}

pub(crate) fn close_modal(ui: &mut UiState) {
    ui.help = false;
    ui.detail = None;
    ui.alert_detail = None;
    ui.menu = None;
    ui.popup_rect = None;
    // 弹窗关闭的所有路径(鼠标点外、键盘 q/esc/enter)都收敛到这里:
    // 不留双击余温(键盘关闭后 400ms 内同位置单击会把刚关的弹窗又点开),
    // 滚动位置一并归零——下次打开从头顶开始
    ui.last_click = None;
    ui.help_scroll = 0;
    ui.detail_scroll = 0;
    ui.alert_detail_scroll = 0;
}

// ---- 布局几何(纯函数) ----

/// wide 布局里走线带的高度:约四成半,至少 5 行(标题 + 两段图),给下方
/// 的表至少留 3 行;迷你终端里跟着缩到 0
pub(crate) fn band_h(h: u16) -> u16 {
    let want = (u32::from(h) * 45 / 100) as u16;
    want.max(5).min(h.saturating_sub(3))
}

/// 本帧三个盒子的矩形(不可见 → None)。分割线一律贯穿整个窗口:横线从
/// 左边一直画到右边,竖线从顶边画到底边与横线相接,不在窗口中段断掉
/// (单机版的盒子也是这样对齐成格的)。单盒独占;³alerts 永远是贴底的
/// 通栏细条,只占内容所需的高度;classic = ¹fleet 在左列、²nodes 在右列,
/// wide = ¹fleet 横贯在上、²nodes 在下。
pub(crate) fn place(area: Rect, ui: &UiState, n_alerts: usize) -> [Option<Rect>; BOX_COUNT] {
    let mut r: [Option<Rect>; BOX_COUNT] = [None; BOX_COUNT];
    let vis: Vec<usize> = (0..BOX_COUNT).filter(|&i| ui.visible[i]).collect();
    if vis.is_empty() {
        return r;
    }
    if let Some(z) = ui.zoom.filter(|&z| ui.visible[z]) {
        r[z] = Some(area);
        return r;
    }
    if vis.len() == 1 {
        r[vis[0]] = Some(area);
        return r;
    }
    // 贴底通栏的 alerts 细条:边框两行 + 内容(封顶 8 行),给上方至少留 3 行
    let strip_h = |h: u16| (2 + n_alerts.clamp(1, 8) as u16).min(h.saturating_sub(3));
    // ¹fleet 与 ²nodes 的分法:classic 左右分列(表先拿 76 列,走线最窄让到
    // 40 列),wide 走线带横贯在上
    let split_main = |a: Rect| -> (Rect, Rect) {
        let p = if ui.layout == FleetLayout::Classic {
            let (gw, _) = split_horizontal(a.width, 76, 40);
            Layout::horizontal([Constraint::Length(gw), Constraint::Min(0)]).split(a)
        } else {
            Layout::vertical([Constraint::Length(band_h(a.height)), Constraint::Min(0)]).split(a)
        };
        (p[0], p[1])
    };
    let (fleet, nodes, alerts) = (
        ui.visible[BOX_FLEET],
        ui.visible[BOX_NODES],
        ui.visible[BOX_ALERTS],
    );
    match (fleet, nodes, alerts) {
        (true, true, false) => {
            let (g, n) = split_main(area);
            r[BOX_FLEET] = Some(g);
            r[BOX_NODES] = Some(n);
        }
        (true, false, false) => r[BOX_FLEET] = Some(area),
        (false, true, false) => r[BOX_NODES] = Some(area),
        (_, _, true) => {
            // alerts 通栏贴底,横线贯通;上方整块再分给 fleet / nodes
            let p =
                Layout::vertical([Constraint::Min(0), Constraint::Length(strip_h(area.height))])
                    .split(area);
            r[BOX_ALERTS] = Some(p[1]);
            match (fleet, nodes) {
                (true, true) => {
                    let (g, n) = split_main(p[0]);
                    r[BOX_FLEET] = Some(g);
                    r[BOX_NODES] = Some(n);
                }
                (true, false) => r[BOX_FLEET] = Some(p[0]),
                (false, true) => r[BOX_NODES] = Some(p[0]),
                _ => {}
            }
        }
        // 走到这里时至少有两个盒子可见
        (false, false, false) => {}
    }
    r
}

/// nodes 表的数据行预算(盒子外高 − 边框两行 − 表头一行)
pub(crate) fn rows_capacity(box_h: u16) -> usize {
    box_h.saturating_sub(3) as usize
}

/// nodes 表的滚动偏移:选中行(占两行)必须留在可视区内。cap ≤ 2 时
/// 只放得下选中行本身。
pub(crate) fn follow(off: usize, sel: Option<usize>, len: usize, cap: usize) -> usize {
    let max_off = len.saturating_sub(cap);
    match sel {
        None => off.min(max_off),
        Some(si) if cap <= 2 => si,
        Some(si) if si < off => si,
        Some(si) if si + 2 > off + cap => (si + 2 - cap).min(max_off.max(si)),
        // 选中行在屏内:浮层比单行多占一行,视口可以多滚一格——按
        // max_off 钳的话,滚动条"到底"永远差一行、最后一行看不到
        // (on_mouse 的翻页/拖拽口径就是 len-(cap-1))
        Some(_) => off.min(max_off + 1),
    }
}

/// 从 off 起实际画到第几行(不含):每行一行高,选中行两行;预算只剩一行
/// 时选中行仍以单行浮层显示(不被整行略掉)
pub(crate) fn rows_end(off: usize, sel: Option<usize>, len: usize, cap: usize) -> usize {
    let (mut used, mut i) = (0usize, off);
    while i < len {
        let left = cap.saturating_sub(used);
        let cost = if Some(i) == sel {
            2.min(left.max(1))
        } else {
            1
        };
        if cost > left {
            break;
        }
        used += cost;
        i += 1;
    }
    i
}

/// 组盒网格:两列(窗口 ≥84 列且 >1 组)或单列,行均分;返回恰好 k 个
/// 矩形。盒子过矮时组内滚动兜底——百机的可见性优先于单盒行数
pub(crate) fn group_grid(area: Rect, k: usize) -> Vec<Rect> {
    if k == 0 {
        return Vec::new();
    }
    let cols = if area.width >= 84 && k > 1 { 2 } else { 1 };
    let rows = k.div_ceil(cols);
    let v = Layout::vertical(vec![Constraint::Ratio(1, rows as u32); rows]).split(area);
    let mut out = Vec::with_capacity(k);
    for r in 0..rows {
        let n = if r == rows - 1 { k - r * cols } else { cols };
        let h = Layout::horizontal(vec![Constraint::Ratio(1, n as u32); n]).split(v[r]);
        out.extend(h.iter().take(n).copied());
    }
    out
}

/// 一张节点表的滚动几何(targets/off/cap 的统一口径):绘制与鼠标命中
/// 都从这里拿,不许两处各算各的(fleet 单表版 nodes_geom 的组盒泛化)
pub(crate) struct PaneGeom {
    pub len: usize,
    pub off: usize,
    pub visible: usize,
    pub bar: Option<Rect>,
}

pub(crate) fn pane_geom(
    targets: &[String],
    scroll: usize,
    focused: bool,
    sel_target: &str,
    rect: Rect,
) -> PaneGeom {
    let len = targets.len();
    let cap = rows_capacity(rect.height);
    let sel_local = if focused {
        targets.iter().position(|t| t == sel_target)
    } else {
        None
    };
    let off = follow(scroll, sel_local, len, cap);
    let shown = rows_end(off, sel_local, len, cap);
    let inner = inner_of(rect).unwrap_or(rect);
    let visible = shown.saturating_sub(off).max(1);
    PaneGeom {
        len,
        off,
        visible,
        bar: scrollbar_col(inner, len, visible),
    }
}

/// 第 g 个组盒的行命中:屏内行 → 该盒展示序里的 target(选中行占两行,
/// 与绘制同一几何)
pub(crate) fn pane_node_at(ui: &UiState, g: usize, row: u16) -> Option<String> {
    let p = ui.group_boxes.get(g)?;
    let inner = inner_of(p.rect)?;
    if row <= inner.y || row >= inner.bottom() {
        return None;
    }
    let cap = rows_capacity(p.rect.height);
    let sel_local = if ui.is_focused(BOX_NODES) {
        p.targets.iter().position(|t| *t == ui.sel_target)
    } else {
        None
    };
    let shown = rows_end(p.off, sel_local, p.targets.len(), cap);
    let mut y = inner.y + 1;
    for (i, t) in p.targets.iter().enumerate().take(shown).skip(p.off) {
        let h = if Some(i) == sel_local { 2 } else { 1 };
        if row >= y && row < y + h {
            return Some(t.clone());
        }
        y += h;
    }
    None
}

/// (col,row) → 组盒下标(命中判定:点在盒内)
pub(crate) fn pane_at(ui: &UiState, col: u16, row: u16) -> Option<usize> {
    ui.group_boxes.iter().position(|p| {
        col >= p.rect.x && col < p.rect.right() && row >= p.rect.y && row < p.rect.bottom()
    })
}

/// 组盒滚动后的选中跟随(与单表 sel_follows_view 同义,按盒分册):
/// 视口滚到哪,选中跟到该盒可见首行
pub(crate) fn sel_follows_pane(ui: &mut UiState, g: usize) {
    let (off, targets_len) = match (ui.group_scroll.get(g), ui.group_boxes.get(g)) {
        (Some(o), Some(p)) => (*o, p.targets.len()),
        _ => return,
    };
    let off = off.min(targets_len.saturating_sub(1));
    if let Some(t) = ui.group_boxes[g].targets.get(off) {
        ui.sel_target = t.clone();
    }
}
