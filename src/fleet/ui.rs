//! fleet TUI 渲染层:与主 TUI 同一套 btop 盒框语言。
//!
//! 三个盒子——¹fleet(Σ rx/tx 盲文走线)、²nodes(节点表,选中行是两行
//! 浮层)、³alerts(活跃告警)——复用 ui/mod.rs 的盒框/标题/选中浮层/
//! 列宽/弹窗/footer 助手,主题与排版语汇跟六盒视图逐格一致。布局沿用
//! 主 TUI 的两种习惯:classic(走线在左列,表在右)与 wide(走线横贯在
//! 上),键位也照搬:Tab 换布局、1-3 显隐盒子、z 放大、←→ 换焦点。
//!
//! 业务数据只来自 UiView(每帧从共享态克隆的小视图);所有会落屏的
//! 远端字符串(主机名/进程名/错误行)先 sanitize。

use std::collections::HashMap;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;
use unicode_width::UnicodeWidthChar;

use super::model::NodeSample;
use crate::app::{fmt_dur, local_time_str, local_time_str_at};
use crate::config::Config;
use crate::snapshot::Snapshot;
use crate::theme::*;
use crate::ui::graph::braille_graph;
use crate::ui::{
    box_frame, centered, disp_w, draw_scrollbar, draw_selected, footer_key, fword, key_span,
    overlay_rect, scrollbar_col, scrollbar_col_at, scrollbar_thumb_row, selection_bg,
    split_horizontal, text_s, title_line, GraphMode, GRAPH_FLOOR,
};

// ---- 鼠标 ----

/// 弹窗内边距后的内容矩形(命中判断用)
fn inner_of(r: Rect) -> Option<Rect> {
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
fn nodes_sel(ui: &UiState, displayed: &[String]) -> Option<usize> {
    if !ui.is_focused(BOX_NODES) {
        return None;
    }
    displayed.iter().position(|t| *t == ui.sel_target)
}

/// 视口滚到哪,选中跟到可见首行:滚动(拖拽/轨道/翻页)与选中锚定
/// 不再互相拉扯——follow 会把选中拉回可视区,旧版滚完一帧就被弹回
fn sel_follows_view(ui: &mut UiState, view: &UiView, sort: SortMode) {
    let displayed = sorted_order(&view.order, &view.samples, sort);
    let off = ui.scroll[BOX_NODES].min(displayed.len().saturating_sub(1));
    if let Some(t) = displayed.get(off) {
        ui.sel_target = t.clone();
    }
}

/// nodes 表几何(绘制与鼠标命中共用):cap/off/visible 与滚动条列
fn nodes_geom(ui: &UiState, view: &UiView, outer: Rect) -> (usize, usize, usize, Option<Rect>) {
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
fn node_at(ui: &UiState, view: &UiView, outer: Rect, row: u16) -> Option<String> {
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
fn alert_follow(off: usize, sel: Option<usize>, len: usize, cap: usize) -> usize {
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
fn alerts_geom(ui: &UiState, view: &UiView, inner: Rect) -> (usize, usize, usize) {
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
fn alert_at(ui: &UiState, view: &UiView, outer: Rect, row: u16) -> Option<String> {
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
fn scroll_modal(ui: &mut UiState, d: i32) {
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

/// 鼠标事件入口(事件循环把所有 Mouse 事件交到这里)。优先级:弹窗
/// (滚轮滚动 / 弹窗外点击关闭)> 滚动条拖拽 > 盒子命中(点击换焦点、
/// 点行选中、双击行开详情、滚轮滚内容)
pub fn on_mouse(ui: &mut UiState, view: &UiView, m: &crossterm::event::MouseEvent) {
    use crossterm::event::{MouseButton, MouseEventKind};
    let (col, row) = (m.column, m.row);
    let dbl = ui.last_click.is_some_and(|(t0, c0, r0)| {
        t0.elapsed() < std::time::Duration::from_millis(400) && c0 == col && r0 == row
    });
    match m.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            ui.last_click = Some((std::time::Instant::now(), col, row));
        }
        MouseEventKind::Up(MouseButton::Left) => ui.sb_drag = None,
        _ => {}
    }
    if let Some(rect) = ui.popup_rect {
        let inside = col >= rect.x && col < rect.right() && row >= rect.y && row < rect.bottom();
        match m.kind {
            MouseEventKind::ScrollUp => scroll_modal(ui, -1),
            MouseEventKind::ScrollDown => scroll_modal(ui, 1),
            MouseEventKind::Down(MouseButton::Left) if !inside => {
                // 关弹窗的这一下不进双击窗口:否则紧接着同位置的第二次
                // 点击会被当成双击,把刚关掉的详情又打开(评审轮 4 实指)
                ui.last_click = None;
                close_modal(ui);
            }
            MouseEventKind::Down(MouseButton::Left) if ui.menu.is_some() => {
                // 菜单行可点选:标题行之下第 N 行 = 第 N 项;同一行双击 =
                // 循环该项(与 enter 同义)
                let hit = row
                    .saturating_sub(rect.y)
                    .checked_sub(1)
                    .filter(|r| (*r as usize) < menu_len());
                if let Some(r) = hit {
                    let r = r as usize;
                    if dbl && ui.menu == Some(r) {
                        menu_cycle(ui, false);
                    } else {
                        ui.menu = Some(r);
                    }
                }
            }
            _ => {}
        }
        return;
    }
    // nodes 滚动条拖拽(抓手在 Down 时记录,Drag 沿途映射回偏移)
    if let MouseEventKind::Drag(MouseButton::Left) = m.kind {
        if let Some(grab) = ui.sb_drag {
            if let Some(outer) = ui.boxes[BOX_NODES].filter(|r| inner_of(*r).is_some()) {
                let (len, _off, visible, bar) = nodes_geom(ui, view, outer);
                if let Some(bar) = bar {
                    let track = bar.height.saturating_sub(2);
                    if track > 0 && len > visible {
                        let row = row as i32;
                        let grab = grab as i32;
                        let thumb = (row + grab - bar.y as i32 - 1).max(0) as usize;
                        // 线性映射的分母用 track-1:滑块推到轨道末端必须
                        // 恰好到达最大偏移(用 track 做分母永远差一格,
                        // "拖到底"到不了底)
                        let denom = usize::from(track.saturating_sub(1)).max(1);
                        let off = thumb * (len - visible) / denom;
                        ui.scroll[BOX_NODES] = off.min(len.saturating_sub(visible));
                        sel_follows_view(ui, view, ui.sort);
                    }
                }
            }
        }
        return;
    }
    match m.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            // 滚轮 = 移动选中(选中锚定视口,下一帧 follow 自然把内容
            // 带过来);旧版直接改偏移,下一帧被 follow 按选中位置弹回,
            // 选中在首行时滚轮完全无效(测试注释自己写着"会夹回")
            let d: i32 = if m.kind == MouseEventKind::ScrollUp {
                -3
            } else {
                3
            };
            for (idx, box_r) in ui.boxes.iter().enumerate() {
                let Some(r) = box_r else { continue };
                let hit = col >= r.x && col < r.right() && row >= r.y && row < r.bottom();
                if !hit {
                    continue;
                }
                match idx {
                    BOX_NODES => {
                        let displayed = sorted_order(&view.order, &view.samples, ui.sort);
                        ui.move_selection(&displayed, d);
                    }
                    BOX_ALERTS => ui.move_alert_sel(view, d),
                    _ => {}
                }
                break;
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            // 命中的盒子优先级:alerts(条状,内嵌于下缘)> nodes > fleet
            let hit_alerts = ui.boxes[BOX_ALERTS]
                .filter(|r| col >= r.x && col < r.right() && row >= r.y && row < r.bottom());
            let hit_nodes = ui.boxes[BOX_NODES]
                .filter(|r| col >= r.x && col < r.right() && row >= r.y && row < r.bottom());
            if let Some(outer) = hit_alerts {
                ui.focus = BOX_ALERTS;
                if let Some(inner) = inner_of(outer) {
                    // 最右列只在滚动条真画出来时才保留给它:没有溢出的
                    // 时候那一列就是普通内容,吞掉点击=每行末列死区
                    let has_bar =
                        scrollbar_col_at(inner, alert_rows(view).len(), inner.height as usize, 0)
                            .is_some();
                    if has_bar && col == inner.right() - 1 {
                        // alerts 自己的滚动条:暂不做拖拽,滚轮已覆盖
                    } else if let Some(key) = alert_at(ui, view, outer, row) {
                        let prev = ui.sel_alert.clone();
                        ui.sel_alert = Some(key.clone());
                        if dbl && prev == Some(key.clone()) {
                            ui.alert_detail = Some(key);
                            ui.alert_detail_scroll = 0;
                        }
                    }
                }
                return;
            }
            if let Some(outer) = hit_nodes {
                // 命中换算必须在焦点切换**之前**:这次点击才把焦点切到
                // nodes,先切再算就会拿"持焦"的两行浮层几何,去换算一张
                // 按"未持焦"单行绘制的表——点行错位一格(tmux 真鼠标实测)
                let hit_node = node_at(ui, view, outer, row);
                let geom = nodes_geom(ui, view, outer);
                ui.focus = BOX_NODES;
                if inner_of(outer).is_none() {
                    return;
                }
                let (len, off, visible, bar) = geom;
                if let Some(bar) = bar {
                    if col == bar.x {
                        // 滚动条:点箭头/轨道翻页,点滑块进入拖拽;
                        // 视口滚到哪选中跟到哪(否则下一帧被 follow 拉回)
                        let thumb = scrollbar_thumb_row(bar, len, off, visible);
                        let track = bar.height.saturating_sub(2);
                        let max_off = len.saturating_sub(visible);
                        if row == bar.y {
                            ui.scroll[BOX_NODES] = off.saturating_sub(visible.max(1));
                            sel_follows_view(ui, view, ui.sort);
                        } else if row >= bar.bottom() - 1 {
                            ui.scroll[BOX_NODES] = (off + visible.max(1)).min(max_off);
                            sel_follows_view(ui, view, ui.sort);
                        } else if row == thumb {
                            ui.sb_drag = Some(thumb.saturating_sub(row));
                        } else if row > bar.y && row < bar.bottom() - 1 && track > 0 {
                            // 点轨道:直接跳到该位置
                            let pos = (row - bar.y - 1) as usize;
                            let denom = usize::from(track.saturating_sub(1)).max(1);
                            ui.scroll[BOX_NODES] = (pos * (len - visible) / denom).min(max_off);
                            sel_follows_view(ui, view, ui.sort);
                        }
                        return;
                    }
                }
                if let Some(node) = hit_node {
                    let prev = ui.sel_target.clone();
                    ui.sel_target = node.clone();
                    if dbl && prev == node {
                        ui.detail = Some(node);
                        ui.detail_scroll = 0;
                    }
                }
                return;
            }
            if let Some(r) = ui.boxes[BOX_FLEET] {
                if col >= r.x && col < r.right() && row >= r.y && row < r.bottom() {
                    ui.focus = BOX_FLEET;
                }
            }
        }
        _ => {}
    }
}

/// 三个盒子的下标:数字键 1/2/3 = 显隐,标题左上角的上标同一个数
pub const BOX_FLEET: usize = 0;
pub const BOX_NODES: usize = 1;
pub const BOX_ALERTS: usize = 2;
pub const BOX_COUNT: usize = 3;

/// 轮询间隔档位(秒):fleet 标题的 `-poll 2s+`,- / + 键逐档走
pub const INTERVALS: [u64; 6] = [1, 2, 5, 10, 30, 60];

/// 间隔档位步进:+ 走到严格大于当前值的第一档,- 走到严格小于当前值的
/// 最近一档。当前值不在档位上(来自 fleet.conf,如 3s)时两个方向都不
/// 跳档(3s → + 是 5s、- 是 2s);已在最高档再 + 保持不动
pub fn step_interval(cur: u64, delta: i32) -> u64 {
    match delta.signum() {
        1 => INTERVALS.iter().copied().find(|&v| v > cur).unwrap_or(cur),
        -1 => INTERVALS
            .iter()
            .rev()
            .copied()
            .find(|&v| v < cur)
            .unwrap_or(INTERVALS[0]),
        _ => cur,
    }
}

/// 布局:classic = 走线在左列、表在右列;wide = 走线横贯在上、表在下
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FleetLayout {
    Classic,
    Wide,
}

impl FleetLayout {
    pub fn next(self) -> Self {
        match self {
            Self::Classic => Self::Wide,
            Self::Wide => Self::Classic,
        }
    }

    /// 反方向循环(菜单里的 ←)
    pub fn prev(self) -> Self {
        self.next()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Wide => "wide",
        }
    }
}

/// UI 侧交互状态,事件循环持有。选中锚定 target 字符串而非下标:排序
/// 重排后选中跟着节点走,不跳行。
pub struct UiState {
    /// 当前选中节点(空串 = 尚未初始化,首帧取展示序第一个)
    pub sel_target: String,
    pub help: bool,
    /// 帮助弹窗的滚动量(小终端里放不下时 ↑↓ 滚;绘制时夹到内容范围)
    pub help_scroll: u16,
    /// m 设置菜单:Some(选中行) = 打开;循环图形态/排序/布局,帮助入口
    pub menu: Option<usize>,
    /// 打开的详情弹窗(节点 target;None=关闭)
    pub detail: Option<String>,
    pub detail_scroll: u16,
    pub sort: SortMode,
    pub paused: bool,
    /// Σrx/Σtx 阻尼峰值(只在轮次推进时更新,见 update_peaks)
    pub peak: (f64, f64),
    last_round: u64,
    pub layout: FleetLayout,
    /// 1/2/3 键显隐;至少留一个可见
    pub visible: [bool; BOX_COUNT],
    /// 持有焦点(高亮边框)的盒子;↑↓ 作用在它身上
    pub focus: usize,
    /// z 键放大中的盒子(独占主区)
    pub zoom: Option<usize>,
    /// Σ 走线的画法:跟随主 config 的 graph_net(只管 line 回落形态)
    pub graph: GraphMode,
    /// ¹fleet Σ 形态(n 循环):stack/hybrid 走堆叠色带,line 才放弃
    pub sum_mode: SumMode,
    /// 各盒子的滚动偏移(nodes 的偏移跟着选中行走,alerts 由 ↑↓/选中推)
    pub scroll: [usize; BOX_COUNT],
    /// ³alerts 选中行(锚 key,与 sel_target 同款防跳行;None = 未选)
    pub sel_alert: Option<String>,
    /// 打开的告警详情弹窗(锚 key;None = 关闭)
    pub alert_detail: Option<String>,
    pub alert_detail_scroll: u16,
    /// 各盒矩形(draw 每帧写入;鼠标命中用)
    pub boxes: [Option<Rect>; BOX_COUNT],
    /// 鼠标双击检测(上次左键按下时刻与位置)
    pub last_click: Option<(std::time::Instant, u16, u16)>,
    /// nodes 滚动条拖拽中的抓手偏移(滑块行 - 光标行)
    pub sb_drag: Option<u16>,
    /// 最近一次弹窗矩形(弹窗外点击关闭)
    pub popup_rect: Option<Rect>,
}

impl UiState {
    pub fn new() -> Self {
        UiState {
            sel_target: String::new(),
            help: false,
            help_scroll: 0,
            menu: None,
            detail: None,
            detail_scroll: 0,
            sort: SortMode::Cfg,
            paused: false,
            peak: (1.0, 1.0),
            last_round: 0,
            layout: FleetLayout::Classic,
            visible: [true; BOX_COUNT],
            focus: BOX_NODES,
            zoom: None,
            graph: Config::load().graph_net,
            sum_mode: SumMode::Stack,
            scroll: [0; BOX_COUNT],
            sel_alert: None,
            alert_detail: None,
            alert_detail_scroll: 0,
            boxes: [None; BOX_COUNT],
            last_click: None,
            sb_drag: None,
            popup_rect: None,
        }
    }

    /// 轮次推进才更新阻尼峰值:即时跟涨、量化台阶回落(0.2.8 教训:
    /// 取窗口 max 会尖峰压扁全窗;连续衰减又有"旧图随 x 轴变形"的
    /// 老毛病——见 net::peak_step 的注释)
    pub fn update_peaks(&mut self, round: u64, sum_rx: f64, sum_tx: f64) {
        if round != self.last_round {
            self.last_round = round;
            self.peak.0 = damp(self.peak.0, sum_rx);
            self.peak.1 = damp(self.peak.1, sum_tx);
        }
    }

    /// 展示序内移动选中(环回);返回后的 sel_target 一定在 displayed 内
    pub fn move_selection(&mut self, displayed: &[String], delta: i32) {
        if displayed.is_empty() {
            self.sel_target.clear();
            return;
        }
        let idx = displayed
            .iter()
            .position(|t| *t == self.sel_target)
            .unwrap_or(0);
        let n = displayed.len() as i32;
        let next = ((idx as i32 + delta) % n + n) % n;
        self.sel_target = displayed[next as usize].clone();
    }

    fn visible_count(&self) -> usize {
        self.visible.iter().filter(|v| **v).count()
    }

    fn next_visible(&self, from: usize, step: usize) -> usize {
        (1..=BOX_COUNT)
            .map(|k| (from + step * k) % BOX_COUNT)
            .find(|&c| self.visible[c])
            .unwrap_or(BOX_NODES)
    }

    /// 1/2/3:显隐盒子(真开关:藏了的再按同一个数字回来)。最后一个
    /// 可见的不许藏(与主 TUI 同规矩);藏掉的盒子若正被放大或持有
    /// 焦点,放大解除、焦点顺延到下一个可见盒子。重新显示不动焦点。
    pub fn toggle_box(&mut self, idx: usize) {
        if idx >= BOX_COUNT {
            return;
        }
        if !self.visible[idx] {
            self.visible[idx] = true;
            return;
        }
        if self.visible_count() <= 1 {
            return;
        }
        self.visible[idx] = false;
        if self.zoom == Some(idx) {
            self.zoom = None;
        }
        if self.focus == idx {
            self.focus = self.next_visible(idx, 1);
        }
    }

    /// ←/→:焦点在可见盒子间环回移动(放大态下焦点钉在被放大的盒子上)
    pub fn move_focus(&mut self, delta: i32) {
        if self.zoom.is_some() || self.visible_count() < 2 {
            return;
        }
        let step = if delta >= 0 { 1 } else { BOX_COUNT - 1 };
        self.focus = self.next_visible(self.focus, step);
    }

    /// ³alerts 选中行移动(↑↓;锚 key 防跳行;滚动的跟随在 draw 里做)
    pub fn move_alert_sel(&mut self, view: &UiView, d: i32) {
        let rows = alert_rows(view);
        if rows.is_empty() {
            self.sel_alert = None;
            return;
        }
        let idx = self
            .sel_alert
            .as_deref()
            .and_then(|k| rows.iter().position(|a| a.key == k));
        let next = match idx {
            None => {
                if d < 0 {
                    rows.len() - 1
                } else {
                    0
                }
            }
            Some(i) => ((i as i32 + d).max(0) as usize).min(rows.len() - 1),
        };
        self.sel_alert = Some(rows[next].key.clone());
    }

    /// z:放大/还原持有焦点的盒子
    pub fn toggle_zoom(&mut self) {
        self.zoom = if self.zoom == Some(self.focus) {
            None
        } else {
            Some(self.focus)
        };
    }

    /// 该盒子是否持有焦点(高亮边框;选中浮层只在持焦时画)
    pub fn is_focused(&self, idx: usize) -> bool {
        self.visible[idx] && (self.zoom == Some(idx) || self.zoom.is_none() && self.focus == idx)
    }
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}

/// 事件循环每帧从共享态克隆出的小视图(不持锁绘制)
pub struct UiView {
    pub order: Vec<String>,
    pub samples: HashMap<String, NodeSample>,
    /// 每节点 (rx, tx, 拍 ts) 走线,每拍一个样本(堆叠走线的数据源)
    pub node_hist: HashMap<String, Vec<(f64, f64, u64)>>,
    /// 活跃告警的完整状态(行内富化与详情弹窗的数据源)
    pub alerts: Vec<crate::fleet::alerts::AlertActive>,
    /// 本帧要展开的节点快照(选中行与详情弹窗的那几个)
    pub raws: HashMap<String, Snapshot>,
    pub round: u64,
    pub sum_hist: Vec<(f64, f64, u64)>,
    /// 每节点最近一次成功的时刻(unix 秒)
    pub last_ok: HashMap<String, u64>,
    pub now: u64,
    /// poller 当前的轮询间隔(秒)
    pub interval: u64,
}

impl UiView {
    /// 共享态拿不到锁时的空视图(画空盒,不崩;测试也用它搭空视图)
    #[cfg(test)]
    pub fn empty() -> Self {
        UiView {
            order: Vec::new(),
            samples: HashMap::new(),
            node_hist: HashMap::new(),
            raws: HashMap::new(),
            round: 0,
            sum_hist: Vec::new(),
            alerts: Vec::new(),
            last_ok: HashMap::new(),
            now: 0,
            interval: 0,
        }
    }

    fn is_up(&self, t: &str) -> bool {
        self.samples.get(t).is_some_and(|s| s.error.is_none())
    }
}

/// 阻尼峰值(纯函数):即时跟涨、量化台阶回落(net::peak_step,见其
/// 注释——连续 ×0.97 让历史图随 y 轴缓降每拍变形)
pub fn damp(old: f64, new: f64) -> f64 {
    crate::collect::net::peak_step(old, new)
}

/// 表排序模式:s 键循环;Cfg = fleet.conf/CLI 的声明序
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortMode {
    Cfg,
    Rx,
    Tx,
    Procs,
    Conns,
}

/// ¹fleet Σ 图形态:n 键循环;stack/hybrid 走堆叠色带(1..=8 节点),
/// line 走纯 Σ 线(与 >8 节点回落同一条 braille_graph 路)。
/// hybrid = 色带顶部叠一条 Σ 描线(总量轨迹,主监视器 hybrid 同款)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SumMode {
    Stack,
    Hybrid,
    Line,
}

impl SumMode {
    pub fn next(self) -> Self {
        match self {
            SumMode::Stack => SumMode::Hybrid,
            SumMode::Hybrid => SumMode::Line,
            SumMode::Line => SumMode::Stack,
        }
    }

    /// 反方向循环(菜单里的 ←)
    pub fn prev(self) -> Self {
        match self {
            SumMode::Stack => SumMode::Line,
            SumMode::Hybrid => SumMode::Stack,
            SumMode::Line => SumMode::Hybrid,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SumMode::Stack => "stack",
            SumMode::Hybrid => "hybrid",
            SumMode::Line => "line",
        }
    }
}

impl SortMode {
    pub fn next(self) -> Self {
        match self {
            SortMode::Cfg => SortMode::Rx,
            SortMode::Rx => SortMode::Tx,
            SortMode::Tx => SortMode::Procs,
            SortMode::Procs => SortMode::Conns,
            SortMode::Conns => SortMode::Cfg,
        }
    }

    /// 反方向循环(菜单里的 ←)
    pub fn prev(self) -> Self {
        match self {
            SortMode::Cfg => SortMode::Conns,
            SortMode::Rx => SortMode::Cfg,
            SortMode::Tx => SortMode::Rx,
            SortMode::Procs => SortMode::Tx,
            SortMode::Conns => SortMode::Procs,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortMode::Cfg => "cfg",
            SortMode::Rx => "rx",
            SortMode::Tx => "tx",
            SortMode::Procs => "procs",
            SortMode::Conns => "conns",
        }
    }
}

/// 展示序(纯函数):按模式降序排数值列;错误样本按 0 处理自然沉底,
/// 同值保持声明序(stable)。Cfg 直接返回声明序。
pub fn sorted_order(
    order: &[String],
    samples: &HashMap<String, NodeSample>,
    mode: SortMode,
) -> Vec<String> {
    let key = |s: &NodeSample| match mode {
        SortMode::Cfg => 0.0f64,
        SortMode::Rx => s.rx,
        SortMode::Tx => s.tx,
        SortMode::Procs => s.procs as f64,
        SortMode::Conns => s.conns as f64,
    };
    let mut v: Vec<String> = order.to_vec();
    if mode != SortMode::Cfg {
        v.sort_by(|a, b| {
            let va = samples.get(a).map(key).unwrap_or(0.0);
            let vb = samples.get(b).map(key).unwrap_or(0.0);
            vb.total_cmp(&va)
        });
    }
    v
}

/// c 键复制的控制命令(纯函数;pid 缺失给 None)。决策在 fleet,
/// 动手在用户终端——fleet 自身永不执行它。
pub fn kill_cmd(target: &str, pid: Option<u32>) -> Option<String> {
    let pid = pid?;
    // target/pid 全部来自本地状态(target 来自用户自己的配置,pid 是
    // u32),但仍按纪律 sanitize 一次
    Some(format!(
        "ssh {} 'kill {}'",
        crate::sanitize_text(target),
        pid
    ))
}

/// 告警键 `{规则}@{target}` → (规则, target)。规则永不含 @:取第一个 @
/// 的后段才是完整 target(可含 @,如 user@host;rsplit 会把它砍半)
pub fn split_key(k: &str) -> (String, String) {
    match k.split_once('@') {
        Some((rule, t)) => (rule.to_string(), t.to_string()),
        None => (k.to_string(), String::new()),
    }
}

/// 活跃告警的展示序:先按节点再按规则,同一节点的告警挨在一起
pub fn alert_rows(view: &UiView) -> Vec<crate::fleet::alerts::AlertActive> {
    // active() 已按 (target, rule) 排好序,这里只做克隆(单一排序点)
    view.alerts.clone()
}

// ---- 布局几何(纯函数) ----

/// wide 布局里走线带的高度:约四成半,至少 5 行(标题 + 两段图),给下方
/// 的表至少留 3 行;迷你终端里跟着缩到 0
fn band_h(h: u16) -> u16 {
    let want = (u32::from(h) * 45 / 100) as u16;
    want.max(5).min(h.saturating_sub(3))
}

/// 本帧三个盒子的矩形(不可见 → None)。分割线一律贯穿整个窗口:横线从
/// 左边一直画到右边,竖线从顶边画到底边与横线相接,不在窗口中段断掉
/// (单机版的盒子也是这样对齐成格的)。单盒独占;³alerts 永远是贴底的
/// 通栏细条,只占内容所需的高度;classic = ¹fleet 在左列、²nodes 在右列,
/// wide = ¹fleet 横贯在上、²nodes 在下。
fn place(area: Rect, ui: &UiState, n_alerts: usize) -> [Option<Rect>; BOX_COUNT] {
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
fn rows_capacity(box_h: u16) -> usize {
    box_h.saturating_sub(3) as usize
}

/// nodes 表的滚动偏移:选中行(占两行)必须留在可视区内。cap ≤ 2 时
/// 只放得下选中行本身。
fn follow(off: usize, sel: Option<usize>, len: usize, cap: usize) -> usize {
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
fn rows_end(off: usize, sel: Option<usize>, len: usize, cap: usize) -> usize {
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

// ---- 绘制 ----

/// 每帧绘制。调用方已持主题(palette 全局)。
pub fn draw(f: &mut Frame, view: &UiView, ui: &mut UiState, zh: bool) {
    let area = f.area();
    if let Some(b) = bg() {
        f.render_widget(Block::new().style(Style::new().bg(b)), area);
    }
    let outer = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).split(area);
    let cur = view.sum_hist.last().copied().unwrap_or((0.0, 0.0, 0));
    ui.update_peaks(view.round, cur.0, cur.1);
    if ui.sel_target.is_empty() {
        if let Some(first) = sorted_order(&view.order, &view.samples, ui.sort).first() {
            ui.sel_target = first.clone();
        }
    }

    let rects = place(outer[0], ui, view.alerts.len());
    ui.boxes = rects;
    for (idx, r) in rects.into_iter().enumerate() {
        if let Some(r) = r {
            match idx {
                BOX_FLEET => draw_fleet(f, r, view, ui),
                BOX_ALERTS => draw_alerts(f, r, view, ui, zh),
                _ => draw_nodes(f, r, view, ui, zh),
            }
        }
    }
    draw_footer(f, outer[1], ui, zh);

    if ui.help {
        // 回写夹紧后的滚动量:否则一路 ↓ 攒出来的余量要按同样多次 ↑ 才退得回
        ui.help_scroll = draw_help(f, outer[0], ui, zh);
    } else if let Some(t) = ui.detail.clone() {
        ui.detail_scroll = draw_detail(f, outer[0], view, ui, &t, zh);
    } else if let Some(k) = ui.alert_detail.clone() {
        ui.alert_detail_scroll = draw_alert_detail(f, outer[0], view, ui, &k, zh);
    } else if ui.menu.is_some() {
        draw_menu(f, outer[0], ui, zh);
    }
    // 没有任何弹窗在画(告警解除把详情弹窗自动关掉是最常见的来路):
    // 上一帧的命中矩形必须作废,否则 on_mouse 还把那片屏幕当弹窗——
    // 点里面没反应、滚轮被吞,直到一次多余的框外点击。
    // 条件必须覆盖 draw() 画出的每一种弹窗:漏掉一种 = 那种弹窗的矩形
    // 每帧刚设好就被抹掉,鼠标等于看不见它(点外面关不掉、点击穿透到底下
    // 的盒子——m 菜单第一版就漏在这里)
    let no_popup =
        !ui.help && ui.detail.is_none() && ui.alert_detail.is_none() && ui.menu.is_none();
    if no_popup {
        ui.popup_rect = None;
    }
}

/// 盒子标题:标题件放不下时从最后一件起整件丢弃。fleet 的标题件随节点数、
/// 告警数变长,窄终端里放不下时 ratatui 按边框内宽硬切——两角还在,但
/// `┌─┐-poll 2s+` 会剩下 `┌─┐-p`;这里保证留下的每一件都是完整的
fn box_title(
    area: Rect,
    badge: usize,
    word: &'static str,
    mut pieces: Vec<Vec<Span<'static>>>,
    border: Color,
    focused: bool,
) -> Line<'static> {
    // 至少给收尾的 `─╮` 留两列
    let room = usize::from(area.width).saturating_sub(2);
    loop {
        let t = title_line(badge, word, '\0', pieces.clone(), border, focused);
        if pieces.is_empty() || line_w(&t) <= room {
            return t;
        }
        pieces.pop();
    }
}

/// ¹fleet:Σ rx/tx 盲文走线(与主 TUI 的 net 盒同款两段图)
fn draw_fleet(f: &mut Frame, area: Rect, view: &UiView, ui: &UiState) {
    let focused = ui.is_focused(BOX_FLEET);
    let up = view.order.iter().filter(|t| view.is_up(t)).count();
    let mut rest = vec![
        vec![text_s(format!("{} nodes", view.order.len()))],
        vec![text_s(format!("{up} up"))],
    ];
    if !view.alerts.is_empty() {
        rest.push(vec![Span::styled(
            format!("⚠ {}", view.alerts.len()),
            bold(alert_end()),
        )]);
    }
    rest.push(vec![
        key_span("-"),
        text_s(format!("poll {}s", view.interval)),
        key_span("+"),
    ]);
    // >8 台存活时渲染回落成纯 Σ 线:标题如实写 line,不许宣称画着色带
    let shown_mode = if up > STACK_FALLBACK_NODES {
        SumMode::Line
    } else {
        ui.sum_mode
    };
    rest.push(vec![
        key_span("n"),
        text_s(format!(" graph {}", shown_mode.label())),
    ]);
    let inner = box_frame(
        f,
        area,
        box_title(area, BOX_FLEET + 1, "fleet", rest, border_net(), focused),
        border_net(),
        focused,
    );
    if inner.width < 10 || inner.height < 6 {
        return;
    }
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(2),
        Constraint::Length(1),
        Constraint::Min(2),
    ])
    .split(inner);

    // 堆叠段(节点身份色)先组好:走线与状态条图例共用一套色;
    // 段的样本按时间重采样到与 Σ 同一张均匀网格
    let width = chunks[2].width as usize;
    let ts: Vec<u64> = view.sum_hist.iter().map(|s| s.2).collect();
    let cuts = gap_cuts(&ts, view.interval);
    let ts_c: Vec<u64> = ts.iter().map(|&t| chart_time_of(&cuts, t)).collect();
    let grid = time_grid(&ts_c, view.interval, width);
    let stack = stack_bands(view, &grid, &cuts);

    // 节点状态条:每台一个 ▲ 在线 / ▼ 失败 / … 首轮未回,选中的加粗;
    // 在线节点用它的堆叠身份色(= 图例),回落 Σ 时保持 hi()。
    // 超宽按整条丢弃(与 footer 丢整个键同一习惯,不把名字拦腰截断),
    // 尾巴补 dim 的 +N 告诉用户还有几台没画出来
    let dimc = palette().dim;
    let avail = chunks[0].width as usize;
    let mut strip: Vec<Span> = vec![Span::styled(" ", dim())];
    let mut used = 1usize;
    let mut dropped = 0usize;
    for (i, t) in view.order.iter().enumerate() {
        let band_col = stack
            .as_ref()
            .and_then(|(_, _, colors)| colors.get(t).copied());
        let (mark, col) = match view.samples.get(t) {
            None => ("…", dimc),
            Some(s) if s.error.is_some() => ("▼", alert_end()),
            Some(_) => ("▲", band_col.unwrap_or_else(hi)),
        };
        let mut st = Style::new().fg(col);
        if *t == ui.sel_target {
            st = st.add_modifier(Modifier::BOLD);
        }
        let text = format!("{mark}{}  ", crate::sanitize_text(t));
        let w = disp_w(&text);
        if used + w > avail && strip.len() > 1 {
            dropped = view.order.len() - i;
            break;
        }
        used += w;
        strip.push(Span::styled(text, st));
    }
    if dropped > 0 {
        // +N 自己也要占宽:装不下就从尾部撤整条给它让位(撤掉的计入 N),
        // 不许让已画好的条目把标记顶出屏幕,标记被截成半个 + 等于没画。
        // N 每撤一条都会变大,宽度要在循环内重算
        loop {
            let marker = format!("+{dropped}");
            let mw = disp_w(&marker);
            if strip.len() <= 1 || used + mw <= avail {
                if strip.len() > 1 {
                    strip.push(Span::styled(marker, dim()));
                }
                break;
            }
            match strip.pop() {
                Some(sp) => {
                    used -= disp_w(&sp.content);
                    dropped += 1;
                }
                None => break,
            }
        }
    }
    f.render_widget(Paragraph::new(Line::from(strip)), chunks[0]);

    let cur = view.sum_hist.last().copied().unwrap_or((0.0, 0.0, 0));
    let has_hist = !view.sum_hist.is_empty();
    // 时间加权:x 轴 = 测量时间。样本带拍时间戳,重采样到窗口的均匀
    // 时间网格——拍距抖动(慢节点拖拍)被吸收,历史曲线横向速度恒定,
    // 事件的位置不再随拍距漂移。整段历史都参与重采样,不按「最后 width 个」
    // 截尾:截尾在调大间隔后只留窗口右侧一小段样本、左边整片补零(数据明明
    // 还在);网格按时间自己挑窗内的样本。历史本身覆盖整个运行时长——超容
    // 量时最旧一半两两合并(push_beat),老时段以粗分辨率留在图上
    let (rx_vals, tx_vals): (Vec<f64>, Vec<f64>) = view.sum_hist.iter().map(|s| (s.0, s.1)).unzip();
    let rx_hist = resample_time(&ts_c, &rx_vals, &grid);
    let tx_hist = resample_time(&ts_c, &tx_vals, &grid);
    let (rx_st, tx_st) = match &stack {
        Some((rx, tx, _)) => (Some(rx.clone()), Some(tx.clone())),
        None => (None, None),
    };
    for p in [
        Plot {
            head: chunks[1],
            graph: chunks[2],
            hist: &rx_hist,
            rate: cur.0,
            peak: if has_hist { ui.peak.0 } else { 0.0 },
            grad: download(),
            mark: "▼ RX",
            stacked: rx_st,
        },
        Plot {
            head: chunks[3],
            graph: chunks[4],
            hist: &tx_hist,
            rate: cur.1,
            peak: if has_hist { ui.peak.1 } else { 0.0 },
            grad: upload(),
            mark: "▲ TX",
            stacked: tx_st,
        },
    ] {
        draw_plot(f, p, shown_mode, ui.graph);
    }
}

/// Σ 走线的一段:行头所在行 + 图区 + 数据
struct Plot<'a> {
    head: Rect,
    graph: Rect,
    hist: &'a [f64],
    rate: f64,
    peak: f64,
    grad: Gradient,
    mark: &'static str,
    /// Some = 堆叠段(每节点一色);None = 原 Σ 单系列
    stacked: Option<Vec<Band>>,
}

/// 堆叠段上限:≤5 台全堆叠,6-8 台 top-5 + "其他",再多回落 Σ 单线
const STACK_MAX_BANDS: usize = 5;
const STACK_FALLBACK_NODES: usize = 8;

/// 节点身份色(堆叠段与状态条图例共用,按存活序取模;TX 图同色——
/// 色标的是节点不是方向)。五档取主题里**色相相距最远**的五族,且
/// 相邻两台绝不落在同一暖色系:绿 → 紫 → 橙 → 青 → 红(最常见的
/// 两台 = 绿 vs 紫,一眼分开);渐变色推到最饱和的一档,不留淡
fn band_color(i: usize) -> Color {
    match i % 5 {
        0 => download().at(1.0),
        1 => border_net(),
        2 => upload().at(1.0),
        3 => border_disk(),
        _ => accent(),
    }
}

/// 堆叠段 = (各拍值, 段色)
pub(crate) type Band = (Vec<f64>, Color);
/// 一张图(单方向)的堆叠段:自底向上的段序
pub(crate) type Bands = Vec<Band>;

/// 组堆叠段:None = 回落 Σ 单系列(没有活节点 / 活节点 > 8)。
/// 6-8 台时声明序前 5 段入堆,其余合成"其他"段(dim)。
/// **色与层序都 = 节点身份**:按声明序分配、跨拍稳定——流量排名不参与
/// (逐拍重排会让色带上下跳、节点换排名就换色,时序没法读,实拍抓过);
/// 面积图的正统语义就是固定层序 + 段厚表份额。
/// 返回 (rx 段, tx 段, 图例:节点 → 状态条颜色)
/// 图的「测量时间轴」上的中断表:Σ 历史里相邻样本的间隔超过
/// 2×interval 就是一次中断——space 暂停、系统休眠,或改小间隔之前的粗
/// 节拍。返回 (中断后首个样本的墙钟 ts, 到此累计抹掉的时间):中断多出
/// 的时间整段抹掉、只留一个名义步长,于是暂停前后两列相邻(拍轴时代的
/// 语义)。不折叠的后果有两个:空洞被两端样本线性插值成一段没人测量过
/// 的斜坡;暂停得比窗口久时,恢复后整幅历史都滑出窗口、画成一片「零」
fn gap_cuts(ts: &[u64], interval: u64) -> Vec<(u64, u64)> {
    let iv = interval.max(1);
    let mut cuts = Vec::new();
    let mut cut = 0u64;
    for (i, &t) in ts.iter().enumerate().skip(1) {
        // 样本 ts 单调不降;真出现回拨(理论上不该有)按无中断处理
        if let Some(gap) = t.checked_sub(ts[i - 1]).filter(|&g| g > 2 * iv) {
            cut += gap - iv;
            cuts.push((t, cut));
        }
    }
    cuts
}

/// 墙钟 ts → 测量时间轴上的 ts(同一张中断表对所有序列生效:Σ 与每台
/// 节点的历史共享同一批中断点,各序列的样本才落在同一列)
fn chart_time_of(cuts: &[(u64, u64)], t: u64) -> u64 {
    let i = cuts.partition_point(|&(at, _)| at <= t);
    let cut = if i == 0 { 0 } else { cuts[i - 1].1 };
    t.saturating_sub(cut)
}

/// 显示网格:width 个点按轮询间隔铺满标称窗口(右端 = 末样本 ts,向左
/// 每列退一个 interval)。样本按 ts 落位到这张标称网格——早场数据
/// 不足时左侧留空(补零语义不变),拍距抖动由重采样吸收
fn time_grid(ts: &[u64], interval: u64, width: usize) -> Vec<u64> {
    let width = width.max(1);
    let last = ts.last().copied().unwrap_or(0);
    let iv = interval.max(1);
    (0..width)
        .map(|c| last.saturating_sub((width - 1 - c) as u64 * iv))
        .collect()
}

/// 时间加权重采样:(ts, val) 样本(单调不降)映射到均匀网格 grid。
/// 网格点早于首样本 → 0(节点入表前的左补零语义不变);两样本之间
/// 线性插值——拍距抖动被吸收,x 轴 = 测量时间(中断已由 gap_cuts 折叠,
/// 这里相邻样本最多隔一个名义步长)
fn resample_time(ts: &[u64], vals: &[f64], grid: &[u64]) -> Vec<f64> {
    if ts.is_empty() || vals.is_empty() {
        return vec![0.0; grid.len()];
    }
    let mut out = Vec::with_capacity(grid.len());
    let mut i = 0usize; // 区间左端游标
    for &t in grid {
        while i + 1 < ts.len() && ts[i + 1] <= t {
            i += 1;
        }
        if t < ts[0] {
            out.push(0.0);
        } else if i + 1 < ts.len() && ts[i + 1] > t {
            let (t0, t1) = (ts[i], ts[i + 1]);
            let f = (t - t0) as f64 / (t1 - t0) as f64;
            out.push(vals[i] + (vals[i + 1] - vals[i]) * f);
        } else {
            out.push(vals[i]);
        }
    }
    out
}

fn stack_bands(
    view: &UiView,
    grid: &[u64],
    cuts: &[(u64, u64)],
) -> Option<(Bands, Bands, HashMap<String, Color>)> {
    let alive: Vec<&String> = view
        .order
        .iter()
        .filter(|t| view.samples.get(*t).is_some_and(|s| s.error.is_none()))
        .collect();
    if alive.is_empty() || alive.len() > STACK_FALLBACK_NODES {
        return None;
    }
    // 段序 = 声明序,跨拍固定(流量排名逐拍重排会让色带上下跳,时序没法
    // 读;面积图的正统语义就是固定层序 + 段厚表份额)。>5 台时声明序前
    // 5 段入堆,其余进"其他"段
    let stack_order: Vec<&String> = alive.iter().take(STACK_MAX_BANDS).copied().collect();
    // 身份色:按**全表声明序**的下标取色(不是存活列表里的序——按存活序
    // 会随掉线漂移,前面一台掉线、后面全体换色)。掉线节点不进图例/不画
    // 段,它的档位空着;极端情况(两台入堆节点声明位相差 ≥5)会撞色,
    // 换来的是任何存活变化都不再换色——稳定性优先
    let mut color_of: HashMap<String, Color> = view
        .order
        .iter()
        .enumerate()
        .map(|(i, t)| ((*t).clone(), band_color(i)))
        .collect();
    for t in &alive {
        if !stack_order.contains(t) {
            color_of.insert((*t).clone(), palette().dim);
        }
    }

    // 每节点样本重采样到 Σ 的均匀时间网格(短历史的节点左补零,与
    // braille_stacked 的补零语义一致);与 Σ 共用同一张中断表
    let hist = |t: &String, kind: usize| -> Vec<f64> {
        match view.node_hist.get(t) {
            Some(h) => {
                let (ts, vals): (Vec<u64>, Vec<f64>) = h
                    .iter()
                    .map(|p| (chart_time_of(cuts, p.2), if kind == 0 { p.0 } else { p.1 }))
                    .unzip();
                resample_time(&ts, &vals, grid)
            }
            None => vec![0.0; grid.len()],
        }
    };
    let mut rx: Bands = Vec::new();
    let mut tx: Bands = Vec::new();
    for (list, kind) in [(&mut rx, 0usize), (&mut tx, 1)] {
        *list = stack_order
            .iter()
            .map(|t| (hist(t, kind), color_of[t.as_str()]))
            .collect();
    }
    if stack_order.len() < alive.len() {
        // "其他"段:剩余节点各自重采样到同一网格后逐列加总
        // (时间对齐让"按位对齐短者"的老办法可以退休)
        let rest: Vec<&String> = alive
            .iter()
            .filter(|t| !stack_order.contains(t))
            .copied()
            .collect();
        let sum = |kind: usize| -> Vec<f64> {
            rest.iter()
                .map(|t| hist(t, kind))
                .fold(vec![0.0; grid.len()], |acc, v| {
                    acc.iter().zip(&v).map(|(a, b)| a + b).collect()
                })
        };
        rx.push((sum(0), palette().dim));
        tx.push((sum(1), palette().dim));
    }
    Some((rx, tx, color_of))
}

/// 一段 Σ 走线:`▼ RX 15.7KiB/s  peak 120KiB/s` 行头 + 盲文图
fn draw_plot(f: &mut Frame, p: Plot<'_>, sum: SumMode, mode: GraphMode) {
    let Plot {
        head,
        graph,
        hist,
        rate,
        peak,
        grad,
        mark,
        stacked,
    } = p;
    let col = grad.at(0.5);
    // 刻度 = max(台阶峰值, 窗口内 Σ 的最大值),三种形态与主监视器同一规则
    // (braille_graph 内部就是这么算的)。没有窗口最大值兜底的话,台阶峰值
    // 每拍砍半、很快落到窗内某个旧样本之下,那个样本就被贴顶裁剪——一次
    // 突发在头几拍里被削平,看不出它有多大,"旧样本保持形状"对堆叠图不成立
    let win_max = hist.iter().copied().fold(0.0f64, f64::max);
    let shown = peak.max(win_max);
    let scale = GRAPH_FLOOR.max(shown);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!(" {mark} "), bold(col)),
            Span::styled(fmt_speed(rate), bold(col)),
            // 首轮未回没有峰值可报(阻尼下限 1B/s 只是防零除,不是数据);
            // 报的是图实际用的刻度——只报台阶峰值的话,尖峰还在窗口里时
            // 标签会低于刻度(尖峰画在半高,标签却写着更小的数);流量整体
            // 低于 GRAPH_FLOOR 时同理——图按下限画,标签不能报一个更小的数
            Span::styled(
                if peak > 0.0 {
                    format!("   peak {}", fmt_speed(scale))
                } else {
                    String::new()
                },
                dim(),
            ),
        ])),
        head,
    );
    // 堆叠:每节点一段身份色;line 形态才放弃色带;hybrid 在色带顶部叠
    // 一条本系列色的 Σ 描线
    let lines = match (&stacked, sum) {
        (Some(bands), s) if !bands.is_empty() && s != SumMode::Line => {
            let line = if s == SumMode::Hybrid {
                Some(col)
            } else {
                None
            };
            crate::ui::graph::braille_stacked(
                bands,
                graph.width as usize,
                graph.height as usize,
                scale,
                line,
            )
        }
        _ => braille_graph(
            hist,
            graph.width as usize,
            graph.height as usize,
            scale,
            grad,
            mode,
            1.0,
        ),
    };
    f.render_widget(Paragraph::new(lines), graph);
}

/// nodes 表每列的基础宽度:数字列精确;名称列(首)与 TOP TALKER(末)吃余量
const NODE_COLS: [usize; 7] = [0, 10, 10, 9, 6, 5, 18];
const NODE_HEADERS: [&str; 7] = [
    "NODE",
    "RX/S",
    "TX/S",
    "NET PROCS",
    "CONNS",
    "MS",
    "TOP TALKER",
];
/// 名称列的弹性区间
const NAME_MIN: usize = 12;
const NAME_MAX: usize = 18;

/// nodes 表的列宽(纯函数,只随盒子宽度变,不随内容变——rate 在 "999B/s"
/// 与 "1.0KiB/s" 间跳时列不许抖)。数字列精确;名称列与 TOP TALKER 先各
/// 拿保底宽度(12 + 18,恰好是 classic 布局给表留的最小 76 列),再多的
/// 余量先把名称列补到 18,此后全归 TOP TALKER(进程名最长,最吃宽度);
/// 再窄下去 TOP TALKER 按余量收缩到 0,数字列放不下时整列丢弃
/// (见 clip_groups)
fn node_cols(table_w: u16) -> [usize; 7] {
    let gaps = NODE_COLS.len() - 1;
    let fixed: usize = NODE_COLS[1..NODE_COLS.len() - 1].iter().sum();
    let room = (table_w as usize).saturating_sub(gaps + fixed);
    let extra = room.saturating_sub(NAME_MIN + NODE_COLS[6]);
    let name = NAME_MIN + extra.min(NAME_MAX - NAME_MIN);
    [
        name,
        NODE_COLS[1],
        NODE_COLS[2],
        NODE_COLS[3],
        NODE_COLS[4],
        NODE_COLS[5],
        room.saturating_sub(name),
    ]
}

/// 按显示宽度截断(CJK 不会把后面的列顶歪)
fn cut(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out
}

/// 按显示宽度右补空格
fn pad(s: &str, w: usize) -> String {
    let mut t = cut(s, w);
    let used = disp_w(&t);
    if used < w {
        t.push_str(&" ".repeat(w - used));
    }
    t
}

/// 一行表格 = 各单元格按列宽补齐、单空格分隔(表头与数据行同一套排版)。
/// 每列(连同它前面的间隔)是一组:裁剪时列是整体
fn table_groups(cells: [Span<'static>; 7], cols: &[usize; 7]) -> Vec<Vec<Span<'static>>> {
    cells
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            let mut g = Vec::with_capacity(2);
            if i > 0 {
                g.push(Span::raw(" "));
            }
            g.push(Span::styled(pad(&c.content, cols[i]), c.style));
            g
        })
        .collect()
}

/// 按显示宽度裁一行(表格版,纯函数):放得下的列整列保留,第一个放不下
/// 的列起全部丢弃——右缘不出半截表头;只有第一列自己就放不下时才硬切
fn clip_groups(groups: Vec<Vec<Span<'static>>>, max_w: usize) -> Line<'static> {
    let mut used = 0usize;
    let mut out: Vec<Span> = Vec::new();
    for (i, g) in groups.into_iter().enumerate() {
        let w: usize = g.iter().map(|s| disp_w(&s.content)).sum();
        if used + w > max_w {
            if i == 0 {
                for s in g {
                    let t = cut(&s.content, max_w - used);
                    used += disp_w(&t);
                    out.push(Span::styled(t, s.style));
                }
            }
            break;
        }
        used += w;
        out.extend(g);
    }
    Line::from(out)
}

/// 按显示宽度裁一行(纯函数):放得下的 span 整段保留;第一个放不下的
/// span 截到余宽并补省略号,其后的 span 丢弃——不在词中间硬切又什么都不说
fn fit(mut spans: Vec<Span<'static>>, max_w: usize) -> Line<'static> {
    let mut used = 0usize;
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    for s in spans.drain(..) {
        let w = disp_w(&s.content);
        if w <= max_w - used {
            used += w;
            out.push(s);
            continue;
        }
        // 余宽至少留 1 列给内容 + 1 列给省略号
        if max_w - used >= 2 {
            out.push(Span::styled(cut(&s.content, max_w - used - 1), s.style));
            out.push(Span::styled("…", dim()));
        }
        break;
    }
    Line::from(out)
}

/// 按显示宽度裁一行(成组版,纯函数):每组 = 一个事实(标签 + 值),要么
/// 整组保留要么整组丢弃,不留 `lan 0…` 这种孤儿片段;第一组放不下时仍
/// 截断 + 省略号(行不空)
fn fit_groups(groups: Vec<Vec<Span<'static>>>, max_w: usize) -> Line<'static> {
    let mut used = 0usize;
    let mut out: Vec<Span> = Vec::new();
    for (i, g) in groups.into_iter().enumerate() {
        let w: usize = g.iter().map(|s| disp_w(&s.content)).sum();
        if used + w > max_w {
            if i == 0 {
                out.extend(fit(g, max_w).spans);
            }
            break;
        }
        used += w;
        out.extend(g);
    }
    Line::from(out)
}

fn cell(s: &str, st: Style) -> Span<'static> {
    Span::styled(crate::sanitize_text(s), st)
}

fn alert_s(s: &str) -> Span<'static> {
    Span::styled(crate::sanitize_text(s), Style::new().fg(alert_end()))
}

/// `1 subnet` / `3 subnets`
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// 正常节点行的七个单元格(纯函数,全部 sanitize)
fn node_cells(s: &NodeSample, target: &str) -> [Span<'static>; 7] {
    [
        // 连接扫描降级:节点名旁一枚 ⚠(原因在选中浮层/详情里)——0 conns
        // 是采集坏了不是安静,不许看着像健康节点
        cell(
            &if s.degraded.is_some() {
                format!("{target} ⚠")
            } else {
                target.to_string()
            },
            text(),
        ),
        Span::styled(fmt_speed(s.rx), Style::new().fg(download().at(0.5))),
        Span::styled(fmt_speed(s.tx), Style::new().fg(upload().at(0.5))),
        Span::styled(s.procs.to_string(), text()),
        Span::styled(s.conns.to_string(), text()),
        s.latency_ms
            .map(|ms| Span::styled(ms.to_string(), dim()))
            .unwrap_or_else(|| Span::styled("-", dim())),
        s.top
            .as_ref()
            .map(|t| cell(&t.name, text()))
            .unwrap_or_else(|| Span::styled("-", dim())),
    ]
}

/// 节点行(纯函数):正常样本按列排;首轮未回 → 名称 + `…`;失败行不
/// 排列——它没有数字可对齐,整行宽度都给 `⚠ 原因`,放得下时后面跟一句
/// 可操作提示
fn node_line(
    r: Option<&NodeSample>,
    target: &str,
    cols: &[usize; 7],
    width: usize,
) -> Line<'static> {
    let pending = |st: Style| {
        [
            cell(&pad(target, cols[0]), st),
            Span::styled("…", st),
            Span::raw(""),
            Span::raw(""),
            Span::raw(""),
            Span::raw(""),
            Span::raw(""),
        ]
    };
    match r {
        None => clip_groups(table_groups(pending(dim()), cols), width),
        Some(s) => match &s.error {
            Some(fail) => {
                let mut spans = vec![cell(&pad(target, cols[0]), text()), alert_s("⚠ ")];
                spans.push(cell(&fail.head, text()));
                if let Some(h) = &fail.hint {
                    spans.push(Span::styled("   ", dim()));
                    spans.push(cell(h, dim()));
                }
                fit(spans, width)
            }
            None => clip_groups(table_groups(node_cells(s, target), cols), width),
        },
    }
}

/// 选中行的两行浮层(与主 TUI 的 procs/conns 同款交互)。第一行仍是这一
/// 行的表格数据——数字留在各自的表头下面,选中哪台就看得到哪台的数;
/// 第二行是表里放不下的事实,按重要性排,放不下的整段丢弃。失败节点:
/// 第一行原因,第二行可操作提示 + 上次成功距今多久
fn selected_lines(
    view: &UiView,
    target: &str,
    cols: &[usize; 7],
    width: usize,
    zh: bool,
) -> Vec<Line<'static>> {
    let k = Style::new().fg(palette().dim);
    let clean = crate::sanitize_text(target);
    let name = Span::styled(format!(" {clean} "), bold(accent()));
    let sample = view.samples.get(target);
    let Some(s) = sample else {
        return vec![
            fit(
                vec![
                    name,
                    Span::styled(
                        crate::pick_s(zh, "waiting for the first round", "等待第一轮拉取"),
                        dim(),
                    ),
                ],
                width,
            ),
            Line::from(""),
        ];
    };
    if let Some(fail) = s.error.as_ref() {
        let ago = fmt_dur(
            view.now
                .saturating_sub(view.last_ok.get(target).copied().unwrap_or(0)),
        );
        let last = if view.last_ok.contains_key(target) {
            crate::pick_s(
                zh,
                &format!("last ok {ago} ago"),
                &format!("上次成功于 {ago} 前"),
            )
        } else {
            crate::pick_s(zh, "no successful round yet", "还没有成功轮次")
        };
        // 提示是重点(放不下才截断 + 省略号);"上次成功"放不下就整组丢
        let mut groups: Vec<Vec<Span>> = Vec::new();
        if let Some(h) = &fail.hint {
            groups.push(vec![Span::styled(
                format!(" {}", crate::sanitize_text(h)),
                dim(),
            )]);
        }
        groups.push(vec![Span::raw("   "), Span::styled(last, text())]);
        return vec![
            fit(vec![name, alert_s("⚠ "), cell(&fail.head, text())], width),
            fit_groups(groups, width),
        ];
    }
    let mut cells = node_cells(s, target);
    cells[0] = Span::styled(clean.clone(), bold(accent()));
    // 浮层画在锚点竖条右侧(比表行右移一列):名称列让出一列,后面的
    // 数字字段才能逐列对齐表头("数字留在各自的表头下面")
    let mut overlay_cols = *cols;
    overlay_cols[0] = overlay_cols[0].saturating_sub(1);
    let mut groups: Vec<Vec<Span>> = Vec::new();
    // 连接扫描降级:表格行只有一枚 ⚠,原因在这里说全(与 eBPF 缺席的
    // udp 行同一句式)
    if let Some(err) = &s.degraded {
        groups.push(vec![Span::styled(
            crate::pick_s(
                zh,
                &format!("conn scan degraded: {err}"),
                &format!("连接扫描降级:{err}"),
            ),
            dim(),
        )]);
    }
    let host = crate::sanitize_text(&s.hostname);
    if !host.is_empty() && host != clean {
        groups.push(vec![Span::styled(format!("({host})  "), dim())]);
    }
    if let Some(r) = view.raws.get(target) {
        groups.push(vec![Span::styled(
            format!(
                "{} · {} · ltop {}",
                crate::sanitize_text(&r.meta.os),
                crate::sanitize_text(&r.meta.arch),
                crate::sanitize_text(&r.meta.version)
            ),
            dim(),
        )]);
        groups.push(vec![
            Span::styled("   iface ", k),
            cell(&r.net.selected, text()),
        ]);
    }
    if let Some(r) = view.raws.get(target) {
        let dl = Style::new().fg(download().at(0.5));
        let up = Style::new().fg(upload().at(0.5));
        groups.push(vec![
            Span::styled("   lan ", k),
            text_s(format!(
                "{} · {} · {}",
                count(r.lan.subnets.len(), "subnet", "subnets"),
                count(r.lan.gateways.len(), "gateway", "gateways"),
                count(r.lan.neighbours.len(), "host", "hosts"),
            )),
        ]);
        groups.push(vec![
            Span::styled("   disk Σ ", k),
            Span::styled(format!("↓{}", fmt_bytes(r.disk.session_read as f64)), dl),
            Span::styled(format!(" ↑{}", fmt_bytes(r.disk.session_write as f64)), up),
        ]);
        groups.push(vec![
            Span::styled("   udp ", k),
            text_s(if r.meta.udp_helper {
                "on".to_string()
            } else {
                "off".to_string()
            }),
        ]);
    }
    // top 的名字已经在表格行里;这里补的是它的速率(最不重要,排最后)
    if let Some(t) = s.top.as_ref() {
        groups.push(vec![
            Span::styled("   top ", k),
            cell(&t.name, text()),
            Span::styled(format!(" {}", fmt_speed(t.bps)), dim()),
        ]);
    }
    // 事实行末尾留两格空白:最后一段刚好填满时也不贴着右边的框线
    vec![
        clip_groups(table_groups(cells, &overlay_cols), width),
        fit_groups(groups, width.saturating_sub(2)),
    ]
}

/// ²nodes:节点表;选中行两行浮层;溢出时右缘画 btop 式滚动条;标题带
/// 排序模式与 `+N` 隐藏行提示
fn draw_nodes(f: &mut Frame, area: Rect, view: &UiView, ui: &mut UiState, zh: bool) {
    let focused = ui.is_focused(BOX_NODES);
    let displayed = sorted_order(&view.order, &view.samples, ui.sort);
    let len = displayed.len();
    let cap = rows_capacity(area.height);
    // 与命中换算(node_at)同一个选中口径:未持焦 = 无选中 = 全表单行高
    let sel = nodes_sel(ui, &displayed);
    let off = follow(ui.scroll[BOX_NODES], sel, len, cap);
    ui.scroll[BOX_NODES] = off;
    let shown = rows_end(off, sel, len, cap);
    let mut rest = vec![fword('r', "order", ui.sort.label())];
    if shown < len {
        rest.push(vec![text_s(format!("+{}", len - shown))]);
    }
    let inner = box_frame(
        f,
        area,
        box_title(area, BOX_NODES + 1, "nodes", rest, border_lan(), focused),
        border_lan(),
        focused,
    );
    if inner.width < 4 || inner.height < 2 {
        return;
    }
    // 实际画出的行数(选中浮层占两行时比 cap 少一):滚动条据它判断溢出,
    // len==cap 且浮层激活时 +N 提示与滚动条要同时出现
    let visible = shown.saturating_sub(off).max(1);
    let bar = scrollbar_col(inner, len, visible);
    let table_w = inner.width - u16::from(bar.is_some());
    let cols = node_cols(table_w);
    let width = table_w as usize;
    let row = |y: u16| Rect {
        x: inner.x,
        y,
        width: table_w,
        height: 1,
    };

    // 末列窄到放不下 "TOP TALKER" 时退成 "TOP",再窄就不写
    let mut header =
        NODE_HEADERS.map(|h| Span::styled(h.to_string(), dim().add_modifier(Modifier::BOLD)));
    if cols[6] < NODE_HEADERS[6].len() {
        header[6] = Span::styled(
            if cols[6] >= 3 {
                "TOP".to_string()
            } else {
                String::new()
            },
            dim().add_modifier(Modifier::BOLD),
        );
    }
    f.render_widget(
        Paragraph::new(clip_groups(table_groups(header, &cols), width)),
        row(inner.y),
    );
    let mut y = inner.y + 1;
    let mut sel_rect = None;
    for (i, t) in displayed.iter().enumerate().take(shown).skip(off) {
        if Some(i) == sel {
            sel_rect = overlay_rect(inner, y);
            y += 2;
        } else {
            f.render_widget(
                Paragraph::new(node_line(view.samples.get(t), t, &cols, width)),
                row(y),
            );
            y += 1;
        }
        if y >= inner.bottom() {
            break;
        }
    }
    if let (Some(r), Some(si)) = (sel_rect, sel) {
        if let Some(t) = displayed.get(si) {
            // 左缘一列是选中锚点竖条
            let w = r.width.saturating_sub(1) as usize;
            draw_selected(f, r, selected_lines(view, t, &cols, w, zh));
        }
    }
    if let Some(col) = bar {
        draw_scrollbar(f, col, len, off, visible);
    }
}

/// ³alerts:活跃告警,按节点再按规则排序;有告警时边框转 alert 色
fn draw_alerts(f: &mut Frame, area: Rect, view: &UiView, ui: &mut UiState, zh: bool) {
    let sorted = alert_rows(view);
    let n = sorted.len();
    let border = if n > 0 { alert_end() } else { border_disk() };
    let focused = ui.is_focused(BOX_ALERTS);
    let count = Span::styled(
        format!("{n} active"),
        if n > 0 { bold(alert_end()) } else { text() },
    );
    let inner = box_frame(
        f,
        area,
        box_title(
            area,
            BOX_ALERTS + 1,
            "alerts",
            vec![vec![count]],
            border,
            focused,
        ),
        border,
        focused,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if n == 0 {
        let note = crate::pick_s(
            zh,
            "no active alerts — rules live in ~/.config/ltop/fleet.conf",
            "没有活跃告警——规则写在 ~/.config/ltop/fleet.conf",
        );
        let l = fit(
            vec![Span::raw(" "), cell(&note, dim())],
            inner.width as usize,
        );
        f.render_widget(Paragraph::new(l), inner);
        return;
    }
    // 选中模型:³alerts 持焦时 ↑↓ 选中行(锚 key 防跳行),enter 开详情;
    // 未选时自动选第一行。行内富化 = 行尾 dim 现状话术(放不下整段丢)
    let sel_key = if focused && ui.sel_alert.is_none() {
        ui.sel_alert = sorted.first().map(|a| a.key.clone());
        ui.sel_alert.clone()
    } else {
        ui.sel_alert.clone()
    };
    let mut sel_idx = sel_key.and_then(|k| sorted.iter().position(|a| a.key == k));
    // 选中键失效(告警已解除,键不在列表里)≠"没选":无高亮、Enter 静默
    // 无效的死键。持焦时重新锚到首行并回写,键照旧随列表存续
    if focused && sel_idx.is_none() {
        ui.sel_alert = sorted.first().map(|a| a.key.clone());
        sel_idx = if ui.sel_alert.is_some() {
            Some(0)
        } else {
            None
        };
    }
    // 滚动几何与鼠标命中(alert_at)同源:一行一告警的钳制
    let (n, off, vis) = alerts_geom(ui, view, inner);
    ui.scroll[BOX_ALERTS] = off;
    let bar = scrollbar_col_at(inner, n, vis, 0);
    let text_w = (inner.width - u16::from(bar.is_some())) as usize;
    let lines: Vec<Line> = sorted
        .iter()
        .enumerate()
        .skip(off)
        .take(vis)
        .map(|(i, a)| {
            let mut spans = alert_line(&a.rule, &a.target).spans;
            if !a.message.is_empty() {
                spans.push(Span::styled(
                    format!(" ({})", crate::sanitize_text(&a.message)),
                    dim(),
                ));
            }
            let mut l = fit(spans, text_w);
            if focused && sel_idx == Some(i) {
                // 单行高亮(条状盒用两行浮层太占地):选中底 + 加粗
                let hl = Style::new().bg(selection_bg()).add_modifier(Modifier::BOLD);
                for sp in l.spans.iter_mut() {
                    sp.style = sp.style.patch(hl);
                }
            }
            l
        })
        .collect();
    f.render_widget(
        Paragraph::new(lines),
        Rect {
            x: inner.x,
            y: inner.y,
            width: inner.width - u16::from(bar.is_some()),
            height: inner.height,
        },
    );
    if let Some(col) = bar {
        draw_scrollbar(f, col, n, off, vis);
    }
}

/// ³alerts 的告警详情弹窗:规则/节点/触发时刻与持续/现状话术/重提与
/// 冷却档位,enter 跳该节点的详情。告警被解除后自动关闭(弹窗里的
/// 事实必须还成立)
fn draw_alert_detail(
    f: &mut Frame,
    area: Rect,
    view: &UiView,
    ui: &mut UiState,
    key: &str,
    zh: bool,
) -> u16 {
    let Some(a) = view.alerts.iter().find(|a| a.key == key) else {
        ui.alert_detail = None;
        return 0;
    };
    let since_str = local_time_str_at(a.since);
    let held = view.now.saturating_sub(a.since);
    // 冷却基数与引擎同源(alerts::COOLDOWN_BASE_S),不硬编码
    let cooldown = super::alerts::COOLDOWN_BASE_S << a.refires.min(4);
    let last_sent = a
        .last_sent
        .map(local_time_str_at)
        .unwrap_or_else(|| crate::pick_s(zh, "—", "—"));
    let label = |l: &str, v: String| -> Line<'static> {
        Line::from(vec![
            Span::styled(format!(" {l:<6} "), dim()),
            Span::styled(v, text()),
        ])
    };
    let mut lines = vec![
        label(
            &crate::pick_s(zh, "rule", "规则"),
            crate::sanitize_text(&a.rule),
        ),
        label(
            &crate::pick_s(zh, "node", "节点"),
            crate::sanitize_text(&a.target),
        ),
        label(
            &crate::pick_s(zh, "fired", "触发"),
            format!("{since_str} · {}", fmt_dur(held)),
        ),
    ];
    if !a.message.is_empty() {
        lines.push(label(
            &crate::pick_s(zh, "now", "现状"),
            crate::sanitize_text(&a.message),
        ));
    }
    lines.push(label(
        &crate::pick_s(zh, "notify", "通知"),
        format!(
            "{} × {} · {} {}",
            crate::pick_s(zh, "refires", "重提"),
            a.refires,
            crate::pick_s(zh, "cooldown", "冷却"),
            fmt_dur(cooldown)
        ),
    ));
    lines.push(label(&crate::pick_s(zh, "last", "上次"), last_sent));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!(
            " {}",
            crate::pick_s(
                zh,
                "enter node detail · esc close",
                "enter 节点详情 · esc 关闭"
            )
        ),
        dim(),
    )));
    popup(
        f,
        area,
        &crate::pick_s(zh, "alert", "告警"),
        lines,
        64,
        ui.alert_detail_scroll,
        ui,
    )
}

fn alert_line(rule: &str, target: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(" ⚠ ", Style::new().fg(alert_end())),
        Span::styled(crate::sanitize_text(rule), text()),
        Span::styled(" — ", dim()),
        Span::styled(crate::sanitize_text(target), Style::new().fg(accent())),
    ])
}

fn draw_footer(f: &mut Frame, area: Rect, ui: &UiState, zh: bool) {
    if area.height == 0 {
        return;
    }
    let cols = Layout::horizontal([Constraint::Min(0), Constraint::Length(9)]).split(area);
    f.render_widget(
        Paragraph::new(Line::from(footer_spans(ui, zh, cols[0].width as usize))),
        cols[0],
    );
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("{} ", local_time_str()),
            Style::new().fg(accent()),
        ))),
        cols[1],
    );
}

/// footer:主 TUI 同款 `[键] 标签`。窄终端放不下时从右边起整键丢弃(标签
/// 不留半截),最常用的键排前面
pub fn footer_spans(ui: &UiState, zh: bool, max_w: usize) -> Vec<Span<'static>> {
    let tr = |en: &str, zhs: &str| crate::pick_s(zh, en, zhs);
    let key = |k: &str, label: &str| footer_key(k, label);
    let mut head: Vec<Span> = vec![Span::styled(" ", dim())];
    if ui.paused {
        head.push(Span::styled(
            format!(" ⏸ {} ", tr("paused", "已暂停")),
            Style::new()
                .fg(bg().unwrap_or(Color::Reset))
                .bg(hi())
                .add_modifier(Modifier::BOLD),
        ));
    }
    let keys: Vec<Vec<Span>> = if ui.menu.is_some() {
        // 菜单态页脚只留此刻真管用的键(主 TUI 的菜单态同样换成菜单专用
        // 页脚):enter/space 现在是「循环选中项」而不是详情/暂停,
        // r/c/z/1-3 不响应,不能再照常宣传
        vec![
            key("q", &tr("close", "关闭")),
            key("enter", &tr("cycle", "循环")),
        ]
    } else if ui.zoom.is_some() {
        vec![
            key("q", &tr("quit", "退出")),
            key("z", &tr("exit zoom", "退出放大")),
            key("esc", &tr("back", "返回")),
            key("enter", &tr("detail", "详情")),
        ]
    } else {
        // q 置顶、m 菜单紧随(主 TUI 同款惯例);方向键约定俗成不显示;
        // help/graph/排序/布局的循环收进 m 菜单
        vec![
            key("q", &tr("quit", "退出")),
            key("m", &tr("menu", "菜单")),
            key("enter", &tr("detail", "详情")),
            key("space", &tr("pause", "暂停")),
            key("r", &tr("refresh", "刷新")),
            key("c", &tr("copy kill", "复制 kill")),
            key("z", &tr("zoom", "放大")),
            key("1-3", &tr("boxes", "盒子")),
        ]
    };
    fit_groups(std::iter::once(head).chain(keys).collect(), max_w).spans
}

/// m 菜单的行:(键, 标签, 当前值)。enter/→ 循环该行的选项
fn menu_rows(ui: &UiState, zh: bool) -> Vec<(&'static str, String, String)> {
    let tr = |en: &'static str, zhs: &'static str| crate::pick_s(zh, en, zhs);
    vec![
        (
            "n",
            tr("graph", "图").to_string(),
            ui.sum_mode.label().to_string(),
        ),
        (
            "s",
            tr("order", "排序").to_string(),
            ui.sort.label().to_string(),
        ),
        (
            "Tab",
            tr("layout", "布局").to_string(),
            ui.layout.label().to_string(),
        ),
        (
            "h",
            tr("help", "帮助").to_string(),
            tr("open", "打开").to_string(),
        ),
    ]
}

/// m 菜单的行下标(与 menu_rows 同序):行首标的键直通到对应行
pub(crate) const MENU_GRAPH: usize = 0;
pub(crate) const MENU_ORDER: usize = 1;
pub(crate) const MENU_LAYOUT: usize = 2;
pub(crate) const MENU_HELP: usize = 3;

/// m 菜单行数(↑↓ 夹紧用)
pub(crate) fn menu_len() -> usize {
    4
}

/// m 菜单里上下移动选中行(夹在首末行之间)
pub(crate) fn menu_move(ui: &mut UiState, d: i32) {
    let sel = ui.menu.unwrap_or(0);
    ui.menu = Some((sel as i32 + d).clamp(0, menu_len() as i32 - 1) as usize);
}

/// m 菜单:循环选中行的选项(backward = 反方向);h 行 = 打开帮助
pub(crate) fn menu_cycle(ui: &mut UiState, backward: bool) {
    let sel = ui.menu.unwrap_or(0);
    match sel {
        MENU_GRAPH => {
            ui.sum_mode = if backward {
                ui.sum_mode.prev()
            } else {
                ui.sum_mode.next()
            }
        }
        MENU_ORDER => {
            ui.sort = if backward {
                ui.sort.prev()
            } else {
                ui.sort.next()
            }
        }
        MENU_LAYOUT => {
            ui.layout = if backward {
                ui.layout.prev()
            } else {
                ui.layout.next()
            }
        }
        _ => open_help(ui),
    }
}

/// 打开帮助(菜单里的 h 行 / 菜单外的 h、?):走 close_modal 收敛——滚动位
/// 归零、双击余温清掉
pub(crate) fn open_help(ui: &mut UiState) {
    close_modal(ui);
    ui.help = true;
}

/// m 设置菜单的按键路由(返回是否已处理):↑/k ↓/j 选行,enter/→/l/space
/// 正循环,← 反循环;行首自己标的键(n/s/Tab/h)直通对应行——行上写着
/// `[n] graph` 就得按 n 真管用,与 h 同待遇。esc/m 关闭;q 由调用方的
/// 守卫臂先兜(close_modal)。j/k/←/l 与主监视器菜单同习惯
pub(crate) fn on_menu_key(ui: &mut UiState, code: crossterm::event::KeyCode) -> bool {
    use crossterm::event::KeyCode;
    let row = |ui: &mut UiState, row: usize| {
        ui.menu = Some(row);
        menu_cycle(ui, false);
    };
    match code {
        KeyCode::Esc | KeyCode::Char('m') => close_modal(ui),
        KeyCode::Up | KeyCode::Char('k') => menu_move(ui, -1),
        KeyCode::Down | KeyCode::Char('j') => menu_move(ui, 1),
        KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => {
            menu_cycle(ui, false)
        }
        KeyCode::Left => menu_cycle(ui, true),
        KeyCode::Char('n') => row(ui, MENU_GRAPH),
        KeyCode::Char('s') => row(ui, MENU_ORDER),
        KeyCode::Tab => row(ui, MENU_LAYOUT),
        KeyCode::Char('h') | KeyCode::Char('?') => row(ui, MENU_HELP),
        _ => return false,
    }
    true
}

/// m 设置菜单:一行一项(键 + 标签 + 当前值),↑↓ 选、enter/→ 循环;
/// 键位习惯与主监视器的菜单一致(j/k 上下、←→ 反/正循环)
fn draw_menu(f: &mut Frame, area: Rect, ui: &mut UiState, zh: bool) {
    let sel = ui.menu.unwrap_or(0).min(menu_len() - 1);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (i, (k, label, val)) in menu_rows(ui, zh).into_iter().enumerate() {
        let picked = i == sel;
        let cursor = if picked { "▸ " } else { "  " };
        let (keyst, valst) = if picked {
            (
                bold(accent()),
                text().add_modifier(ratatui::style::Modifier::BOLD),
            )
        } else {
            (dim(), dim())
        };
        // 标签按显示宽度补位:中文标签是双宽字符,按字符数补会让各行的
        // 值起始列参差不齐("图"比"排序"少一列)
        let pad = " ".repeat(6usize.saturating_sub(disp_w(&label)));
        lines.push(Line::from(vec![
            Span::styled(format!("{cursor}[{k:<3}] "), keyst),
            Span::styled(format!("{label}{pad} "), valst),
            Span::styled(val, if picked { valst } else { dim() }),
        ]));
    }
    lines.push(Line::from(Span::styled(
        format!(
            " {}",
            crate::pick_s(
                zh,
                "↑↓ select   ←→ cycle   esc close",
                "↑↓ 选择   ←→ 循环   esc 关闭"
            )
        ),
        dim(),
    )));
    popup(
        f,
        area,
        &crate::pick_s(zh, "menu", "菜单"),
        lines,
        44,
        0,
        ui,
    );
}

/// 帮助弹窗的键位表:(键, 说明)。方向键约定俗成不列;q 置顶
pub fn help_rows(zh: bool) -> Vec<(String, String)> {
    let tr = |en: &str, zhs: &str| crate::pick_s(zh, en, zhs);
    [
        ("q", "quit", "退出"),
        ("h / ?", "this help", "本帮助"),
        (
            "m",
            "menu: graph / order / layout / help",
            "菜单:图 / 排序 / 布局 / 帮助",
        ),
        ("esc", "close popup / leave zoom", "关闭弹窗 / 退出放大"),
        (
            "n",
            "graph: stacked → hybrid → line",
            "图:色带 → hybrid → 纯线",
        ),
        (
            "s",
            "cycle order: cfg → rx → tx → procs → conns",
            "排序循环:cfg → rx → tx → procs → conns",
        ),
        (
            "enter",
            "node detail from its last good snapshot",
            "节点详情(最近一次成功的快照)",
        ),
        ("space", "pause / resume polling", "暂停 / 恢复轮询"),
        ("r", "pull one round now", "立即拉一轮"),
        (
            "- / +",
            "poll interval: shorter / longer",
            "轮询间隔:调短 / 调长",
        ),
        (
            "c",
            "copy `ssh <node> 'kill <pid>'` (OSC 52)",
            "复制 `ssh <节点> 'kill <pid>'`(OSC 52)",
        ),
        (
            "Tab",
            "layout: classic (graphs left) / wide (graphs on top)",
            "布局:classic(走线在左)/ wide(走线在上)",
        ),
        (
            "1-3",
            "show / hide fleet / nodes / alerts",
            "显隐 fleet / nodes / alerts",
        ),
        ("z", "zoom the focused box", "放大持焦的盒子"),
    ]
    .iter()
    .map(|(k, en, zhs)| (k.to_string(), tr(en, zhs)))
    .collect()
}

/// 详情弹窗里接口列表的行数上限
const IFACE_ROWS: usize = 8;

/// 帮助弹窗的数据口径说明
pub fn help_notes(zh: bool) -> Vec<String> {
    [
        (
            "nodes and alert rules live in ~/.config/ltop/fleet.conf",
            "节点表与告警规则写在 ~/.config/ltop/fleet.conf",
        ),
        (
            "set a node up: ltop fleet setup <target>",
            "配置节点:ltop fleet setup <目标>",
        ),
        (
            "a failed row blanks its numbers and says why; enter shows its last good snapshot",
            "失败行数字置空并说明原因;enter 看它最近一次成功的快照",
        ),
        (
            "net procs = processes with network I/O in the sampling window, not the total",
            "net procs = 采样窗内有网络 I/O 的进程数,不是进程总数",
        ),
        (
            "commands are only copied — you run them; ltop never acts on a node",
            "命令只是复制,由你执行;ltop 永不在节点上动手",
        ),
    ]
    .iter()
    .map(|(en, zhs)| crate::pick_s(zh, en, zhs))
    .collect()
}

/// 帮助弹窗:主 TUI 帮助同款——键位表在宽度够时排两列,下面是数据口径。
/// 返回夹到内容范围内的滚动量(内容全露时归零)
fn draw_help(f: &mut Frame, area: Rect, ui: &mut UiState, zh: bool) -> u16 {
    let tr = |en: &str, zhs: &str| crate::pick_s(zh, en, zhs);
    let rows = help_rows(zh);
    let kw = rows.iter().map(|(k, _)| disp_w(k)).max().unwrap_or(0);
    let desc_w = |rs: &[(String, String)]| rs.iter().map(|(_, d)| disp_w(d)).max().unwrap_or(0);
    let col_w = 3 + kw + 2 + desc_w(&rows) + 3;
    let two_col = area.width >= (2 + 2 * col_w) as u16;
    let mut lines: Vec<Line> = vec![
        Line::from(vec![
            Span::styled(
                format!(" ltop fleet v{}", env!("CARGO_PKG_VERSION")),
                bold(accent()),
            ),
            Span::styled(tr("  SSH multi-node aggregation", "  SSH 多机聚合"), dim()),
        ]),
        Line::from(Span::styled(
            format!(
                " {} {} · {} {}",
                tr("theme", "主题"),
                crate::theme::theme_name(),
                tr("layout", "布局"),
                ui.layout.label()
            ),
            dim(),
        )),
        Line::from(""),
        Line::from(Span::styled(tr("keys", "键位"), bold(hi()))),
    ];
    let col_spans = |(k, d): &(String, String), dw: usize| -> Vec<Span<'static>> {
        let kpad = " ".repeat(kw.saturating_sub(disp_w(k)));
        let dpad = " ".repeat(dw.saturating_sub(disp_w(d)));
        vec![
            Span::styled(format!(" {k}{kpad}  "), bold(hi())),
            Span::styled(format!("{d}{dpad}   "), text()),
        ]
    };
    if two_col {
        let half = rows.len().div_ceil(2);
        let (left, right) = rows.split_at(half);
        let (dw_l, dw_r) = (desc_w(left), desc_w(right));
        for i in 0..half {
            let mut spans = match left.get(i) {
                Some(e) => col_spans(e, dw_l),
                None => vec![Span::raw(" ".repeat(6 + kw + dw_l))],
            };
            spans.push(Span::raw("  "));
            if let Some(e) = right.get(i) {
                spans.extend(col_spans(e, dw_r));
            }
            lines.push(Line::from(spans));
        }
    } else {
        let dw = desc_w(&rows);
        for e in &rows {
            lines.push(Line::from(col_spans(e, dw)));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        tr("data notes", "数据口径"),
        bold(hi()),
    )));
    for n in help_notes(zh) {
        lines.push(Line::from(Span::styled(format!(" {n}"), dim())));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        tr("press esc / h to close", "按 esc / h 关闭"),
        dim(),
    )));
    popup(f, area, &tr("help", "帮助"), lines, 120, ui.help_scroll, ui)
}

/// 详情弹窗的一个分组:标题 + 若干 `标签  值` 行
struct Group {
    title: String,
    rows: Vec<(String, Vec<Span<'static>>)>,
}

/// 单节点详情(纯函数,全部 sanitize):分组标题 + `标签  值` 行。节点本轮
/// 失败但留有上次成功的快照时,照常展开并在首行说明
pub fn detail_lines(
    target: &str,
    snap: Option<&Snapshot>,
    sample: Option<&NodeSample>,
    zh: bool,
) -> Vec<Line<'static>> {
    let tr = |en: &str, zhs: &str| crate::pick_s(zh, en, zhs);
    let clean = |s: &str| crate::sanitize_text(s);
    let failed = sample.and_then(|s| s.error.as_ref());
    let Some(r) = snap else {
        return match failed {
            Some(fail) => {
                let mut v = vec![Line::from(vec![
                    Span::styled(" ⚠ ", Style::new().fg(alert_end())),
                    Span::styled(clean(&fail.head), text()),
                ])];
                if let Some(h) = &fail.hint {
                    v.push(Line::from(Span::styled(format!(" {}", clean(h)), dim())));
                }
                v
            }
            None => vec![Line::from(Span::styled(
                format!(
                    " {}",
                    tr(
                        "no successful round yet — waiting for the first good snapshot",
                        "还没有成功轮次——等待第一份快照"
                    )
                ),
                dim(),
            ))],
        };
    };
    let dl = download().at(0.5);
    let up = upload().at(0.5);
    let rate = |recv: f64, sent: f64| -> Vec<Span<'static>> {
        vec![
            Span::styled(format!("↓{} ", fmt_speed(recv)), Style::new().fg(dl)),
            Span::styled(format!("↑{} ", fmt_speed(sent)), Style::new().fg(up)),
        ]
    };
    let status = match failed {
        Some(fail) => vec![
            Span::styled("⚠ ", Style::new().fg(alert_end())),
            Span::styled(clean(&fail.head), text()),
        ],
        None => vec![Span::styled("▲ up", Style::new().fg(hi()))],
    };
    let latency = match sample.and_then(|s| s.latency_ms) {
        Some(ms) => text_s(format!("{ms}ms")),
        None => Span::styled("-", dim()),
    };
    let node_rows: Vec<(String, Vec<Span<'static>>)> = vec![
        (
            tr("hostname", "主机名"),
            vec![text_s(clean(&r.meta.hostname))],
        ),
        (tr("ssh target", "SSH 目标"), vec![text_s(clean(target))]),
        (
            tr("system", "系统"),
            vec![text_s(clean(&format!("{} · {}", r.meta.os, r.meta.arch)))],
        ),
        (tr("ltop", "ltop"), vec![text_s(clean(&r.meta.version))]),
        (
            tr("udp helper", "udp helper"),
            vec![text_s(if r.meta.udp_helper {
                "on".to_string()
            } else {
                "off".to_string()
            })],
        ),
        (tr("latency", "延迟"), vec![latency]),
        (tr("status", "状态"), status),
    ];
    // 接口:当前选中的排第一,其余按流量降序;零流量的不列(macOS 一台
    // 机器二三十个 utun/anpi,全列会把弹窗撑爆),封顶 8 行,余量报数
    let total_ifaces = r.net.interfaces.len();
    let mut ifaces: Vec<_> = r.net.interfaces.iter().collect();
    ifaces.sort_by(|a, b| {
        (a.name == r.net.selected)
            .cmp(&(b.name == r.net.selected))
            .reverse()
            .then_with(|| (b.rx_bps + b.tx_bps).total_cmp(&(a.rx_bps + a.tx_bps)))
    });
    ifaces.retain(|i| i.rx_bps + i.tx_bps > 0.0 || i.name == r.net.selected);
    let idle = total_ifaces.saturating_sub(ifaces.len());
    let more = ifaces.len().saturating_sub(IFACE_ROWS);
    let mut iface_rows: Vec<(String, Vec<Span<'static>>)> = ifaces
        .iter()
        .take(IFACE_ROWS)
        .map(|i| {
            // 名称截到 17 列,给选中标记 ` ←` 留位
            let mark = if i.name == r.net.selected { " ←" } else { "" };
            (
                format!("{}{mark}", pad(&clean(&i.name), 17)),
                rate(i.rx_bps, i.tx_bps),
            )
        })
        .collect();
    if idle + more > 0 {
        let mut note = Vec::new();
        if more > 0 {
            note.push(format!("+{more}"));
        }
        if idle > 0 {
            note.push(format!("+{idle} {}", tr("idle", "个空闲接口")));
        }
        iface_rows.push((String::new(), vec![Span::styled(note.join(" · "), dim())]));
    }
    // 子网逐行一条(首行带标签);一个都没有也留一行 `-`——整组行消失
    // 会让人分不清"没有子网"和"这项没采到"
    let mut lan_rows: Vec<(String, Vec<Span<'static>>)> = if r.lan.subnets.is_empty() {
        vec![(tr("subnets", "子网"), vec![Span::styled("-", dim())])]
    } else {
        r.lan
            .subnets
            .iter()
            .enumerate()
            .map(|(i, s)| {
                (
                    if i == 0 {
                        tr("subnets", "子网")
                    } else {
                        String::new()
                    },
                    vec![text_s(clean(s))],
                )
            })
            .collect()
    };
    let no_mac = r
        .lan
        .neighbours
        .iter()
        .filter(|n| n.mac.as_deref().unwrap_or("").is_empty())
        .count();
    let mut neighbours = vec![text_s(r.lan.neighbours.len().to_string())];
    if no_mac > 0 {
        neighbours.push(Span::styled(format!(" ({no_mac} no mac)"), dim()));
    }
    let gateways = r.lan.gateways.iter().map(|g| clean(g)).collect::<Vec<_>>();
    lan_rows.push((
        tr("gateways", "网关"),
        if gateways.is_empty() {
            vec![Span::styled("-", dim())]
        } else {
            vec![text_s(gateways.join(", "))]
        },
    ));
    lan_rows.push((tr("neighbours", "邻居"), neighbours));
    let disk_rows: Vec<(String, Vec<Span<'static>>)> = vec![
        (
            tr("session Σ", "会话累计"),
            vec![
                Span::styled(
                    format!("↓{} ", fmt_bytes(r.disk.session_read as f64)),
                    Style::new().fg(dl),
                ),
                Span::styled(
                    format!("↑{}", fmt_bytes(r.disk.session_write as f64)),
                    Style::new().fg(up),
                ),
            ],
        ),
        (
            tr("devices", "设备"),
            vec![text_s(r.disk.devices.len().to_string())],
        ),
    ];
    let mut procs: Vec<&crate::snapshot::ProcSnapshot> = r.procs.iter().collect();
    procs.sort_by(|a, b| {
        (b.net_bps_recv + b.net_bps_sent).total_cmp(&(a.net_bps_recv + a.net_bps_sent))
    });
    let top_rows: Vec<(String, Vec<Span<'static>>)> = procs
        .iter()
        .take(5)
        .map(|p| {
            (
                pad(&clean(&p.name), 20),
                rate(p.net_bps_recv, p.net_bps_sent),
            )
        })
        .collect();
    let groups = [
        Group {
            title: tr("node", "节点"),
            rows: node_rows,
        },
        Group {
            title: tr("interfaces", "接口"),
            rows: iface_rows,
        },
        Group {
            title: tr("lan", "局域网"),
            rows: lan_rows,
        },
        Group {
            title: tr("disk", "磁盘"),
            rows: disk_rows,
        },
        Group {
            title: tr("top processes", "活跃进程"),
            rows: top_rows,
        },
    ];
    let lbl_w = groups
        .iter()
        .flat_map(|g| g.rows.iter())
        .map(|(l, _)| disp_w(l))
        .max()
        .unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();
    if let Some(fail) = failed {
        lines.push(Line::from(vec![
            Span::styled(" ⚠ ", Style::new().fg(alert_end())),
            Span::styled(clean(&fail.head), text()),
            Span::styled(
                format!(
                    " — {}",
                    tr("showing its last good snapshot", "显示它最近一次成功的快照")
                ),
                dim(),
            ),
        ]));
    }
    for g in groups {
        if g.rows.is_empty() {
            continue;
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!(" ── {} ──", g.title),
            bold(hi()),
        )));
        for (label, value) in g.rows {
            let mut spans = vec![Span::styled(format!(" {}  ", pad(&label, lbl_w)), dim())];
            spans.extend(value);
            lines.push(Line::from(spans));
        }
    }
    lines
}

/// 单节点详情弹窗;返回夹到内容范围内的滚动量
fn draw_detail(
    f: &mut Frame,
    area: Rect,
    view: &UiView,
    ui: &mut UiState,
    target: &str,
    zh: bool,
) -> u16 {
    let lines = detail_lines(target, view.raws.get(target), view.samples.get(target), zh);
    popup(
        f,
        area,
        &crate::pick_s(zh, "detail", "详情"),
        lines,
        78,
        ui.detail_scroll,
        ui,
    )
}

fn line_w(l: &Line) -> usize {
    l.spans.iter().map(|s| disp_w(&s.content)).sum()
}

/// ltop 同款弹窗:居中圆角盒、hi 色边框与标题;宽度按内容(显示宽度)
/// 精确计算,封顶 max_w,四周各留一格。内容放不下时标题带 ↓ / ↑ / ↑↓
/// 滚动标记。返回夹到内容范围内的滚动量——调用方要写回 UI 状态,否则
/// 一路按 ↓ 攒出来的超大滚动量得按同样多次 ↑ 才滚得回来
fn popup(
    f: &mut Frame,
    area: Rect,
    title: &str,
    lines: Vec<Line<'static>>,
    max_w: u16,
    scroll: u16,
    ui: &mut UiState,
) -> u16 {
    if area.width < 8 || area.height < 3 {
        return 0;
    }
    let need = (lines.iter().map(line_w).max().unwrap_or(0) as u16).saturating_add(2);
    let w = need.min(max_w).min(area.width.saturating_sub(2));
    let h = (lines.len() as u16)
        .saturating_add(2)
        .min(area.height.saturating_sub(1));
    let pop = centered(area, w, h);
    ui.popup_rect = Some(pop);
    let max_scroll = (lines.len() as u16).saturating_sub(h.saturating_sub(2));
    let scroll = scroll.min(max_scroll);
    let mark = if max_scroll == 0 {
        None
    } else if scroll == 0 {
        Some("↓")
    } else if scroll >= max_scroll {
        Some("↑")
    } else {
        Some("↑↓")
    };
    let rest = mark
        .map(|m| vec![vec![Span::styled(m.to_string(), bold(hi()))]])
        .unwrap_or_default();
    f.render_widget(Clear, pop);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .style(Style::new().bg(bg().unwrap_or(Color::Reset)))
        .border_style(Style::new().fg(hi()))
        .title(title_line(0, title, '\0', rest, hi(), false));
    let inner = block.inner(pop);
    f.render_widget(block, pop);
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), inner);
    scroll
}

#[cfg(test)]
mod tests {
    #[test]
    fn time_grid_spans_the_nominal_window() {
        // 右端 = 末样本 ts,向左每列退一个间隔;5s 两拍铺 6 列
        let g = super::time_grid(&[1000, 1005], 5, 6);
        assert_eq!(g, vec![980, 985, 990, 995, 1000, 1005]);
        // 零样本/夹具:全 0(重采样侧全按左补零处理)
        assert_eq!(super::time_grid(&[], 5, 3), vec![0, 0, 0]);
    }

    #[test]
    fn resample_time_maps_jittered_beats_to_a_uniform_grid() {
        // 拍距 2s/8s 的抖动:均匀网格按真实时间取值(区间线性插值)
        let ts = [0, 2, 10];
        let vals = [0.0, 4.0, 8.0];
        let grid = [0, 2, 4, 6, 8, 10];
        let out = super::resample_time(&ts, &vals, &grid);
        assert_eq!(out, vec![0.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
        // 网格早于首样本:左补零(节点入表前的语义不变)
        let out2 = super::resample_time(&[5, 15], &[2.0, 8.0], &[3, 10]);
        assert_eq!(out2, vec![0.0, 5.0]);
        // 全部同秒(span=0):退化为末值平铺,不崩
        let out0 = super::resample_time(&[7, 7], &[3.0, 9.0], &[7, 7, 7]);
        assert_eq!(out0, vec![9.0, 9.0, 9.0]);
    }

    #[test]
    fn the_left_key_is_the_inverse_of_the_right_key_in_every_cycle() {
        // ← 的映射是手写的三张表,哪一行抄错都会让「← 再 →」回不到原处
        for m in [SumMode::Stack, SumMode::Hybrid, SumMode::Line] {
            assert_eq!(m.prev().next(), m, "{m:?}: ← 之后 → 应回到原处");
            assert_eq!(m.next().prev(), m, "{m:?}: → 之后 ← 应回到原处");
        }
        for m in [
            SortMode::Cfg,
            SortMode::Rx,
            SortMode::Tx,
            SortMode::Procs,
            SortMode::Conns,
        ] {
            assert_eq!(m.prev().next(), m, "{m:?}: ← 之后 → 应回到原处");
            assert_eq!(m.next().prev(), m, "{m:?}: → 之后 ← 应回到原处");
        }
        for m in [FleetLayout::Classic, FleetLayout::Wide] {
            assert_eq!(m.prev().next(), m, "{m:?}: ← 之后 → 应回到原处");
            assert_eq!(m.next().prev(), m, "{m:?}: → 之后 ← 应回到原处");
        }
        // 环的两端也钉住:stack 的 ← 是 line,cfg 的 ← 是 conns
        assert_eq!(SumMode::Stack.prev(), SumMode::Line);
        assert_eq!(SortMode::Cfg.prev(), SortMode::Conns);
    }

    #[test]
    fn gap_cuts_fold_pauses_and_coarse_beats() {
        use super::{chart_time_of, gap_cuts};
        let fold = |ts: &[u64], iv: u64| {
            let cuts = gap_cuts(ts, iv);
            ts.iter()
                .map(|&t| chart_time_of(&cuts, t))
                .collect::<Vec<_>>()
        };
        // space 暂停 498s:前后两拍在图上相邻(只隔一个名义步长)
        assert_eq!(
            fold(&[1000, 1002, 1500, 1502], 2),
            vec![1000, 1002, 1004, 1006]
        );
        // 改小间隔之前的粗节拍(60s 一拍,现在 2s):逐拍压成 2s 步长
        let coarse: Vec<u64> = (0..5).map(|i| 1000 + i * 60).collect();
        assert_eq!(fold(&coarse, 2), vec![1000, 1002, 1004, 1006, 1008]);
        // 2×interval 以内的拍距抖动不算中断(秒级 ts 的 ±1 抖动照常插值)
        assert_eq!(gap_cuts(&[1000, 1002, 1005, 1007], 2), vec![]);
        // 边界钉死:恰好 2×interval 还是一拍慢(照常插值),再多 1s 才是中断
        assert_eq!(gap_cuts(&[1000, 1002, 1004, 1008], 2), vec![]);
        assert_eq!(gap_cuts(&[1000, 1002, 1004, 1009], 2), vec![(1009, 3)]);
        // interval=0 按 1 处理:3s 的空洞照折叠
        assert_eq!(fold(&[10, 13], 0), vec![10, 11]);
        // 时钟回拨/空历史/单样本:不 panic、不折叠
        assert_eq!(gap_cuts(&[1000, 1002, 1001, 1003], 2), vec![]);
        assert_eq!(gap_cuts(&[], 2), vec![]);
        assert_eq!(gap_cuts(&[7], 2), vec![]);
    }

    #[test]
    fn sum_mode_cycles_stack_hybrid_line_back_to_stack() {
        let m = super::SumMode::Stack;
        assert_eq!(m.next().label(), "hybrid", "stack 的下一站是 hybrid");
        assert_eq!(m.next().next().label(), "line");
        assert_eq!(
            m.next().next().next(),
            super::SumMode::Stack,
            "循环回 stack"
        );
        // 默认形态 = stack(现状色带,行为不变)
        assert_eq!(super::UiState::new().sum_mode, super::SumMode::Stack);
    }

    #[test]
    fn close_modal_clears_everything_including_the_double_click_window() {
        let mut ui = UiState::new();
        ui.help = true;
        ui.help_scroll = 3;
        ui.last_click = Some((std::time::Instant::now(), 5, 5));
        ui.popup_rect = Some(Rect::new(0, 0, 10, 10));
        super::close_modal(&mut ui);
        assert!(!ui.help);
        assert_eq!(ui.help_scroll, 0);
        assert!(ui.last_click.is_none(), "键盘关弹窗后双击窗口必须清掉");
        assert!(ui.popup_rect.is_none());
        // detail/alert_detail 同一条路径
        let mut ui = UiState::new();
        ui.detail = Some("n".into());
        ui.detail_scroll = 2;
        ui.alert_detail = Some("k".into());
        super::close_modal(&mut ui);
        assert!(ui.detail.is_none() && ui.alert_detail.is_none());
        assert_eq!(ui.detail_scroll, 0);
        assert_eq!(ui.alert_detail_scroll, 0);
    }

    use super::*;
    use crate::fleet::model;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn text_of(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.to_string()).collect()
    }

    /// n 个节点的视图:第 i 个节点 rx = i×10,每第 3 个(i%3==2)失败
    fn mk_view(n: usize, alerts: usize) -> UiView {
        let order: Vec<String> = (0..n).map(|i| format!("node{i}")).collect();
        let mut samples = HashMap::new();
        let mut raws = HashMap::new();
        let mut last_ok = HashMap::new();
        for (i, t) in order.iter().enumerate() {
            let raw = model::fixture::snap(&format!("host-{i}"), i as f64 * 10.0, 5.0);
            let s = if i % 3 == 2 {
                model::failed(t, "pull timed out".into())
            } else {
                model::aggregate(t, &raw, 7)
            };
            samples.insert(t.clone(), s);
            raws.insert(t.clone(), raw);
            last_ok.insert(t.clone(), 1000);
        }
        UiView {
            samples,
            node_hist: HashMap::new(),
            raws,
            last_ok,
            alerts: (0..alerts)
                .map(|i| crate::fleet::alerts::AlertActive {
                    key: format!("alert node-down@node{i}"),
                    rule: "alert node-down".to_string(),
                    target: format!("node{i}"),
                    message: "down 3 beats".to_string(),
                    since: 1000,
                    refires: 0,
                    last_sent: None,
                })
                .collect(),
            sum_hist: (0..240)
                .map(|i| (i as f64, (i % 7) as f64, 1000 + i as u64))
                .collect(),
            order,
            round: 9,
            now: 1005,
            interval: 2,
        }
    }

    fn draw_at(w: u16, h: u16, view: &UiView, ui: &mut UiState) -> Vec<String> {
        draw_at_lang(w, h, view, ui, false)
    }

    fn draw_at_lang(w: u16, h: u16, view: &UiView, ui: &mut UiState, zh: bool) -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, view, ui, zh)).unwrap();
        let buf = term.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    // ---- Σ 图时间轴的渲染级守护:把缓冲区里的盲文解码成逐列点数 ----
    // (纯函数 time_grid/resample_time 各自方向正确,不代表调用点把它们接对——
    // line 形态曾把「最新在前」的值配给正序的 ts,整条 Σ 线左右镜像,纯函数
    // 测试全绿。朝向、截尾、中断折叠都必须在画出来的图上断言)

    /// Σ 历史由 beats(i)/ts(i) 给出;两台节点平分 Σ(色带 = Σ 的一半 + 一半)。
    /// 推进走真实的留存路径 push_beat:n 超过容量时,画出来的就是合并后的
    /// 真实历史(渲染级测试测的必须是调用点,不是理想化的手工 Vec)
    fn hist_view(
        beats: impl Fn(usize) -> f64,
        ts: impl Fn(usize) -> u64,
        n: usize,
        interval: u64,
    ) -> UiView {
        let order = vec!["a".to_string(), "b".to_string()];
        let mut node_hist = HashMap::new();
        let mut sum_hist = Vec::new();
        for i in 0..n {
            let (v, t) = (beats(i), ts(i));
            for name in &order {
                let h = node_hist.entry(name.clone()).or_insert_with(Vec::new);
                crate::fleet::push_beat(h, v / 2.0, v / 2.0, t);
            }
            crate::fleet::push_beat(&mut sum_hist, v, v, t);
        }
        let mut samples = HashMap::new();
        for (i, name) in order.iter().enumerate() {
            let raw = model::fixture::snap("h", i as f64, 5.0);
            samples.insert(name.clone(), model::aggregate(name, &raw, 7));
        }
        UiView {
            samples,
            node_hist,
            raws: HashMap::new(),
            last_ok: HashMap::new(),
            alerts: vec![],
            sum_hist,
            order,
            round: 9,
            now: 0,
            interval,
        }
    }

    /// 画一帧,返回 ¹fleet rx 图的逐列点数(只含图内各列;8 点盲文,点数即高度)
    fn rx_graph_heights(view: &UiView, ui: &mut UiState) -> Vec<usize> {
        rx_graph_heights_at(120, 30, view, ui)
    }

    /// 同上,终端尺寸由调用方给(wide 布局的图在 120×30 里只有 3 行高)
    fn rx_graph_heights_at(w: u16, h: u16, view: &UiView, ui: &mut UiState) -> Vec<usize> {
        crate::theme::init();
        let lines = draw_at_lang(w, h, view, ui, false);
        let is_braille = |c: char| ('\u{2800}'..'\u{2900}').contains(&c);
        // rx 图 = ¹fleet 里第一段连续的盲文行(其下隔着 TX 行头才是 tx 图)
        let first = (1..lines.len())
            .find(|&r| lines[r].chars().any(is_braille))
            .expect("rx 图有盲文行");
        let mut block = Vec::new();
        let mut r = first;
        while r < lines.len() && lines[r].chars().any(is_braille) {
            block.push(r);
            r += 1;
        }
        let cols: Vec<usize> = lines[first]
            .chars()
            .enumerate()
            .filter(|(_, c)| is_braille(*c))
            .map(|(x, _)| x)
            .collect();
        let (lo, hi) = (*cols.first().unwrap(), *cols.last().unwrap());
        (lo..=hi)
            .map(|x| {
                block
                    .iter()
                    .map(|&r| {
                        let c = lines[r].chars().nth(x).unwrap() as u32;
                        (c - 0x2800).count_ones() as usize
                    })
                    .sum()
            })
            .collect()
    }

    #[test]
    fn line_mode_history_runs_oldest_left_newest_right() {
        // 随时间上升的斜坡:line 形态必须右高左低(新数据在右)
        let view = hist_view(|i| 5.0e4 * (i as f64 + 1.0), |i| 1000 + i as u64 * 2, 60, 2);
        let mut ui = UiState::new();
        ui.sum_mode = SumMode::Line;
        ui.graph = GraphMode::Solid;
        let hs = rx_graph_heights(&view, &mut ui);
        assert!(hs.len() >= 40, "图宽 {}: {:?}", hs.len(), hs);
        assert!(
            hs[hs.len() - 1] > hs[0] * 3,
            "斜坡应向右上升(新数据在右):{hs:?}"
        );
        assert!(
            hs.windows(2).all(|w| w[1] + 2 >= w[0]),
            "单调上升的斜坡不许在图里出现下跌:{hs:?}"
        );
    }

    #[test]
    fn line_mode_pulse_sits_at_its_true_age() {
        // 100 拍 @2s,恒 1e5,倒数第 20 拍一个 4e6 的脉冲:它必须落在距右缘
        // 约 20 列的地方(镜像会把它挪到距左缘 20 列;整幅 42 列时两端可分)
        let view = hist_view(
            |i| if i == 79 { 4.0e6 } else { 1.0e5 },
            |i| 1000 + i as u64 * 2,
            100,
            2,
        );
        let mut ui = UiState::new();
        ui.sum_mode = SumMode::Line;
        ui.graph = GraphMode::Solid;
        let hs = rx_graph_heights(&view, &mut ui);
        // 一个样本占相邻两格(各一个子列):脉冲落在距右缘 20/21 列的两格
        let hit: Vec<usize> = (0..hs.len()).filter(|&c| hs[c] >= 40).collect();
        let from_right: Vec<usize> = hit.iter().map(|&c| hs.len() - 1 - c).collect();
        assert_eq!(from_right, vec![20, 19], "脉冲应距右缘 20 列:{hs:?}");
    }

    #[test]
    fn growing_the_interval_keeps_the_history_the_window_can_hold() {
        // 240 拍 @1s 恒值,+ 键把间隔调到 5s:窗口 42 列 × 5s = 210s,
        // 240 秒的历史盖得住——必须整幅有数据(按「最后 width 个」截尾的
        // 旧实现只留右侧一小段样本,左边整片补零)
        let view = hist_view(|_| 1.0e6, |i| 1000 + i as u64, 240, 5);
        let mut ui = UiState::new();
        ui.sum_mode = SumMode::Line;
        ui.graph = GraphMode::Solid;
        let hs = rx_graph_heights(&view, &mut ui);
        // 首列的左子列是绘图基线(只有半格),其余列应满高;补零列 ≤ 3 点
        let full = hs.iter().filter(|&&h| h >= 40).count();
        assert_eq!(full, hs.len(), "窗口内的历史一列都不该丢:{hs:?}");
    }

    #[test]
    fn a_window_wider_than_the_history_blanks_only_what_was_never_measured() {
        // 240 拍 @1s 的历史盖 239s;wide 布局 118 列 @5s 的窗口是 590s。
        // 历史盖得住的右端必须整列有数据,空着的只允许是「历史开始之前」
        // 的左端——按个数截尾的旧实现在同一个窗口里空了 94 列(修后 70,
        // 少掉的正是留存历史本可盖住的那 24 列)。窗口比留存历史宽是
        // 真时间轴的固有代价:那部分按新节拍从右往左填,与刚启动时一样
        let view = hist_view(|_| 1.0e6, |i| 1000 + i as u64, 240, 5);
        let mut ui = UiState::new();
        ui.sum_mode = SumMode::Line;
        ui.graph = GraphMode::Solid;
        ui.layout = FleetLayout::Wide;
        let hs = rx_graph_heights_at(120, 30, &view, &mut ui);
        let top = hs.iter().copied().max().unwrap_or(0);
        let n = hs.len();
        let first_full = hs
            .iter()
            .position(|&h| h >= top / 2)
            .expect("右侧应有满高列");
        let covered = n - first_full;
        assert!(
            hs[first_full..].iter().all(|&h| h >= top / 2),
            "历史盖得住的右端不许有空列:{hs:?}"
        );
        assert!(
            hs[..first_full].iter().all(|&h| h <= top / 4),
            "历史开始之前只能是基线:{hs:?}"
        );
        // 239s 的历史落在 5s 一列的网格上:约 48 列
        assert!(
            (44..=52).contains(&covered),
            "历史应盖住约 48 列,实际 {covered}:{hs:?}"
        );
    }

    #[test]
    fn a_window_wider_than_the_start_cadence_fills_from_retained_history() {
        // 治根的正身:1s 节拍采了 5.5 小时(2 万拍,超出 4 小时视界的
        // 老样本已按时间淘汰),把间隔调到 60s——窗口 118 列 × 60s ≈ 118
        // 分钟,视界盖得住,整幅必须是真实测量(恒值 1e6 → 满高),而不
        // 是按拍数留存时代的左侧大片补零(当时只剩 240 拍 = 4 分钟,
        // 70/118 列是空的)
        let view = hist_view(|_| 1.0e6, |i| 1000 + i as u64, 20_000, 60);
        assert_eq!(
            view.sum_hist.first().map(|s| s.2),
            Some(1000 + 19_999 - 4 * 3600),
            "留存按时间视界淘汰,不按拍数"
        );
        assert_eq!(
            view.sum_hist.last().map(|s| s.2),
            Some(20_999),
            "最新样本在"
        );
        let mut ui = UiState::new();
        ui.sum_mode = SumMode::Line;
        ui.graph = GraphMode::Solid;
        ui.layout = FleetLayout::Wide;
        let hs = rx_graph_heights_at(120, 30, &view, &mut ui);
        let top = hs.iter().copied().max().unwrap_or(0);
        assert!(top >= 12, "图画出来了(最高 {top} 点)");
        assert!(
            hs.iter().all(|&h| h >= top / 2),
            "118 列 × 60s 的宽窗口必须整幅是真实历史:{hs:?}"
        );
    }

    #[test]
    fn shrinking_the_interval_keeps_the_chart_full() {
        // 240 拍 @60s 的粗节拍历史,- 键把间隔调到 2s:粗节拍逐拍压成 2s
        // 步长,窗口 84s 里是最后 42 拍——整幅有数据(不折叠时窗口里只剩
        // 最后 2 拍,其余补零)
        let view = hist_view(|_| 1.0e6, |i| 100_000 + i as u64 * 60, 240, 2);
        let mut ui = UiState::new();
        ui.sum_mode = SumMode::Line;
        ui.graph = GraphMode::Solid;
        let hs = rx_graph_heights(&view, &mut ui);
        let full = hs.iter().filter(|&&h| h >= 40).count();
        assert_eq!(full, hs.len(), "粗节拍历史应逐拍铺满窗口:{hs:?}");
    }

    #[test]
    fn pause_gap_neither_bridges_nor_blanks() {
        // 暂停前 40 拍恒 4e6,停 600s,恢复后 20 拍恒 1e6:两段各自是平台,
        // 中间不许出现被线性插值编出来的斜坡;600s 远宽于 84s 的窗口,
        // 前一段也不许整片滑出窗口被画成「零」
        let view = hist_view(
            |i| if i < 40 { 4.0e6 } else { 1.0e6 },
            |i| {
                if i < 40 {
                    1000 + i as u64 * 2
                } else {
                    1680 + (i as u64 - 40) * 2
                }
            },
            60,
            2,
        );
        let mut ui = UiState::new();
        ui.sum_mode = SumMode::Line;
        ui.graph = GraphMode::Solid;
        let hs = rx_graph_heights(&view, &mut ui);
        let count =
            |r: std::ops::RangeInclusive<usize>| hs.iter().filter(|&&h| r.contains(&h)).count();
        // 首列只有右子列(基线),满高的一半 44 也算高
        let (high, low, bridge) = (count(44..=usize::MAX), count(0..=30), count(31..=43));
        assert!(high >= 20, "暂停前的一段必须还在图上:{hs:?}");
        assert!(low >= 18, "恢复后的一段:{hs:?}");
        assert!(
            bridge <= 1,
            "两段之间不许出现插值斜坡(过渡列 {bridge}):{hs:?}"
        );
        let first_low = (0..hs.len()).find(|&c| hs[c] <= 30).unwrap();
        let last_high = (0..hs.len()).rev().find(|&c| hs[c] >= 80).unwrap();
        assert!(last_high < first_low, "暂停前的一段在左、恢复后在右:{hs:?}");
    }

    #[test]
    fn a_spike_still_in_the_window_is_never_clipped() {
        // 100 拍 @2s:恒 1e5,倒数第 30 拍一个 3e6、下一拍 4e6 的突发。
        // 台阶峰值在突发后每拍砍半(三拍就落到 5e5),但突发还在窗口里:
        // 刻度必须由窗口最大值兜住——两个尖峰按真实比例画出、分得出高低。
        // 只用台阶峰值做刻度时,刻度一落到 3e6 以下两个尖峰都被削成平顶
        // (夹具下会画成 [62, 88, 62],空闲列也被抬到 36)
        let view = hist_view(
            |i| match i {
                69 => 3.0e6,
                70 => 4.0e6,
                _ => 1.0e5,
            },
            |i| 1000 + i as u64 * 2,
            100,
            2,
        );
        for mode in [SumMode::Stack, SumMode::Hybrid, SumMode::Line] {
            let mut ui = UiState::new();
            ui.sum_mode = mode;
            ui.graph = GraphMode::Solid;
            // 突发后三拍安静:台阶峰值 4e6 → 2e6 → 1e6 → 5e5
            ui.update_peaks(1, 4.0e6, 0.0);
            for r in 2..=4 {
                ui.update_peaks(r, 1.0e5, 0.0);
            }
            assert!(ui.peak.0 < 1.0e6, "台阶峰值应已回落:{}", ui.peak.0);
            let hs = rx_graph_heights(&view, &mut ui);
            let idle = *hs[2..=8].iter().max().unwrap();
            assert!(
                idle <= 6,
                "{mode:?}: 空闲列应贴着图底(刻度没被台阶峰值拉低):{hs:?}"
            );
            // [3e6 | 4e6] 那一格:两段各按真实高度画(描线另加 2 点),
            // 不到 88 的满格——满格 = 被贴顶裁剪。hybrid 的最大列是描线
            // 在陡降处的竖直连接笔画,所以按「含不含这一格」判
            let blend = 77 + if mode == SumMode::Hybrid { 2 } else { 0 };
            let top = *hs.iter().max().unwrap();
            let ok = if mode == SumMode::Hybrid {
                hs.contains(&blend)
            } else {
                (blend..=blend).contains(&top)
            };
            assert!(
                ok,
                "{mode:?}: 3e6 与 4e6 必须分得出高低(应有一格 {blend} 点):{hs:?}"
            );
        }
    }

    #[test]
    fn peak_label_reports_the_scale_the_graph_actually_uses() {
        // 同一份历史:台阶峰值已经回落,但尖峰还在窗口里——标签必须报图
        // 实际的刻度(窗口最大值),不能报一个更小的台阶峰值
        let view = hist_view(
            |i| if i == 70 { 4.0e6 } else { 1.0e5 },
            |i| 1000 + i as u64 * 2,
            100,
            2,
        );
        let mut ui = UiState::new();
        for r in 1..=4 {
            ui.update_peaks(r, if r == 1 { 4.0e6 } else { 1.0e5 }, 0.0);
        }
        assert!(ui.peak.0 < 1.0e6, "台阶峰值应已回落:{}", ui.peak.0);
        let lines = draw_at(120, 30, &view, &mut ui);
        let head = lines.iter().find(|l| l.contains("▼ RX")).expect("rx 行头");
        assert!(
            head.contains(&format!("peak {}", fmt_speed(4.0e6))),
            "标签应报窗口最大值 4e6:{head}"
        );
        // 流量整体低于 GRAPH_FLOOR(64KiB/s):图按下限画,标签也必须报
        // 下限——报 1KiB/s 的话,照着标签换算高度会差 64 倍
        let idle = hist_view(|_| 1024.0, |i| 1000 + i as u64, 60, 1);
        let mut ui = UiState::new();
        ui.update_peaks(1, 1024.0, 0.0);
        let lines = draw_at(120, 30, &idle, &mut ui);
        let head = lines.iter().find(|l| l.contains("▼ RX")).expect("rx 行头");
        assert!(
            head.contains(&format!("peak {}", fmt_speed(GRAPH_FLOOR))),
            "低于下限时刻度就是下限,标签应报 {}:{head}",
            fmt_speed(GRAPH_FLOOR)
        );
        // 没有历史:不报峰值(1B/s 的下限不是数据)
        let empty = hist_view(|_| 0.0, |i| 1000 + i as u64, 0, 2);
        let mut ui = UiState::new();
        let lines = draw_at(120, 30, &empty, &mut ui);
        assert!(
            lines.iter().all(|l| !l.contains("peak")),
            "首轮未回不该报峰值"
        );
    }

    #[test]
    fn bands_and_sigma_line_agree_column_by_column() {
        // 同一份起伏的历史:stack 的色带总高与 line 的 Σ 高逐列一致。
        // 色带与 Σ 线是两条管线(Σ 走 sum_hist、色带走 node_hist),任何一条
        // 的朝向、截尾、中断折叠或刻度规则出错,这里立刻对不上
        let view = hist_view(
            |i| 4.0e5 * (1.0 + (i % 17) as f64),
            |i| 1000 + i as u64 * 2,
            120,
            2,
        );
        let mut ui = UiState::new();
        ui.sum_mode = SumMode::Stack;
        let bands = rx_graph_heights(&view, &mut ui);
        ui.sum_mode = SumMode::Line;
        ui.graph = GraphMode::Solid;
        let line = rx_graph_heights(&view, &mut ui);
        assert_eq!(bands.len(), line.len());
        let worst = bands
            .iter()
            .zip(&line)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(
            worst <= 6,
            "色带总高与 Σ 线逐列对不上(最大差 {worst} 点)\n色带 {bands:?}\nΣ 线 {line:?}"
        );
    }

    #[test]
    fn bands_follow_the_sigma_line_across_a_pause_gap() {
        // 中断表对 Σ 和每台节点是同一张(stack_bands 的 hist() 也走
        // chart_time_of)。色带那一路漏折的话,Σ 线把暂停折成一步、色带
        // 却按墙钟时间铺——同一个网格上两条管线逐列对不上。暂停前 40 拍
        // 4e6,停 680s,恢复后 20 拍 1e6
        let view = hist_view(
            |i| if i < 40 { 4.0e6 } else { 1.0e6 },
            |i| {
                if i < 40 {
                    1000 + i as u64 * 2
                } else {
                    1000 + 79 + 680 + (i - 40) as u64 * 2
                }
            },
            60,
            2,
        );
        let mut ui = UiState::new();
        ui.sum_mode = SumMode::Stack;
        let bands = rx_graph_heights(&view, &mut ui);
        ui.sum_mode = SumMode::Line;
        ui.graph = GraphMode::Solid;
        let line = rx_graph_heights(&view, &mut ui);
        assert_eq!(bands.len(), line.len());
        let worst = bands
            .iter()
            .zip(&line)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(
            worst <= 6,
            "跨暂停的色带总高与 Σ 线逐列对不上(最大差 {worst} 点)\n色带 {bands:?}\nΣ 线 {line:?}"
        );
        // 暂停前后两段都是平台,接缝是一步到位的(没有横跨空洞的斜坡)
        let top = bands.iter().copied().max().unwrap();
        let high = bands.iter().filter(|&&h| h >= top - 6).count();
        let low = bands.iter().filter(|&&h| h > 0 && h <= top / 3).count();
        assert!(high >= 15 && low >= 8, "两段平台都该在窗口里:{bands:?}");
    }

    #[test]
    fn damp_rises_instantly_steps_down_in_halves() {
        let mut p = 10.0;
        p = damp(p, 100.0);
        assert_eq!(p, 100.0, "尖峰立即跟涨");
        // 安静样本跌破半刻度:砍半一次(台阶,不是连续衰减)
        p = damp(p, 0.0);
        assert_eq!(p, 50.0);
        // 半刻度带内的噪声(25..=50):刻度不动——图稳定的关键
        p = damp(p, 30.0);
        assert_eq!(p, 50.0, "带内样本不得动刻度: {p}");
        // 跌破 25:再砍半
        p = damp(p, 10.0);
        assert_eq!(p, 25.0);
        let z = damp(0.0, 0.0);
        assert!(z >= 1.0, "下限防零除: {z}");
    }

    #[test]
    fn peaks_advance_only_on_round_change() {
        let mut ui = UiState::new();
        ui.update_peaks(1, 100.0, 50.0);
        assert_eq!(ui.peak, (100.0, 50.0));
        ui.update_peaks(1, 100.0, 50.0);
        assert_eq!(ui.peak, (100.0, 50.0), "同轮重复调用不得继续衰减");
        ui.update_peaks(2, 10.0, 5.0);
        assert!(ui.peak.0 < 100.0, "新轮次才衰减");
    }

    #[test]
    fn sort_orders_descending_and_keeps_cfg_order() {
        let view = mk_view(6, 0);
        let rx = sorted_order(&view.order, &view.samples, SortMode::Rx);
        assert_eq!(&rx[..4], ["node4", "node3", "node1", "node0"]);
        assert_eq!(
            sorted_order(&view.order, &view.samples, SortMode::Cfg),
            view.order,
            "cfg 模式保持声明序"
        );
        for m in [SortMode::Tx, SortMode::Procs, SortMode::Conns] {
            let mut v = sorted_order(&view.order, &view.samples, m);
            v.sort();
            let mut cfg = view.order.clone();
            cfg.sort();
            assert_eq!(v, cfg, "排序不丢不重");
        }
    }

    #[test]
    fn selection_moves_within_displayed_order() {
        let mut ui = UiState::new();
        let displayed = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        ui.sel_target = "a".into();
        ui.move_selection(&displayed, 1);
        assert_eq!(ui.sel_target, "b");
        ui.move_selection(&displayed, 1);
        ui.move_selection(&displayed, 1);
        assert_eq!(ui.sel_target, "a", "向下环回");
        ui.move_selection(&displayed, -1);
        assert_eq!(ui.sel_target, "c", "向上环回");
        ui.sel_target = "zz".into();
        ui.move_selection(&displayed, 1);
        assert!(displayed.contains(&ui.sel_target));
        ui.move_selection(&[], 1);
        assert!(ui.sel_target.is_empty(), "空表清空选中");
    }

    #[test]
    fn kill_cmd_builds_and_requires_pid() {
        assert_eq!(
            kill_cmd("fedora", Some(1234)).as_deref(),
            Some("ssh fedora 'kill 1234'")
        );
        assert_eq!(kill_cmd("fedora", None), None, "无 pid 不给命令");
        assert!(kill_cmd("\x1bhost", Some(1)).is_some());
    }

    #[test]
    fn split_key_keeps_at_signs_in_the_target() {
        assert_eq!(
            split_key("alert node-down@user@host"),
            ("alert node-down".to_string(), "user@host".to_string())
        );
        assert_eq!(split_key("norule"), ("norule".to_string(), String::new()));
    }

    #[test]
    fn alert_rows_group_by_node_then_rule() {
        let mk = |key: &str, rule: &str, target: &str| crate::fleet::alerts::AlertActive {
            key: key.to_string(),
            rule: rule.to_string(),
            target: target.to_string(),
            message: String::new(),
            since: 0,
            refires: 0,
            last_sent: None,
        };
        let mut view = UiView::empty();
        // 生产路径 active() 已按 (target, rule) 排好序:夹具按同序放入
        view.alerts = vec![
            mk("alert node-down@a", "alert node-down", "a"),
            mk("alert node rx > 1@b", "alert node rx > 1", "b"),
            mk("alert node tx > 2@b", "alert node tx > 2", "b"),
        ];
        let rows = alert_rows(&view);
        let targets: Vec<&str> = rows.iter().map(|a| a.target.as_str()).collect();
        assert_eq!(targets, ["a", "b", "b"], "同一节点的告警挨在一起");
        assert!(rows[1].rule < rows[2].rule, "节点内按规则排");
    }

    /// 构造鼠标事件(左键按下/滚轮)
    fn mouse_down(col: u16, row: u16) -> crossterm::event::MouseEvent {
        crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: col,
            row,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }
    }

    fn wheel(col: u16, row: u16, up: bool) -> crossterm::event::MouseEvent {
        crossterm::event::MouseEvent {
            kind: if up {
                crossterm::event::MouseEventKind::ScrollUp
            } else {
                crossterm::event::MouseEventKind::ScrollDown
            },
            column: col,
            row,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }
    }

    #[test]
    fn alert_row_shows_the_state_tail_and_selection_highlight() {
        let view = mk_view(2, 2);
        let mut ui = UiState::new();
        ui.focus = BOX_ALERTS;
        let rows = draw_at_lang(200, 50, &view, &mut ui, false);
        let joined: String = rows.join("\n");
        assert!(joined.contains("(down 3 beats)"), "行内现状话术: {joined}");
        // 持焦时第一行自动选中(选中底 + 加粗)
        assert_eq!(ui.sel_alert.as_deref(), Some("alert node-down@node0"));
    }

    #[test]
    fn mouse_click_selects_rows_and_double_click_opens_details() {
        let view = mk_view(3, 2);
        let mut ui = UiState::new();
        draw_at_lang(200, 50, &view, &mut ui, false);
        // boxes 已由 draw 写入;classic 布局:nodes 在右列,alerts 贴底
        let alerts_y = ui.boxes[BOX_ALERTS].unwrap().y + 1;
        // 点 alerts 第一行:焦点与选中
        on_mouse(&mut ui, &view, &mouse_down(6, alerts_y));
        assert_eq!(ui.focus, BOX_ALERTS);
        assert_eq!(ui.sel_alert.as_deref(), Some("alert node-down@node0"));
        // 双击同一行:告警详情弹窗打开
        on_mouse(&mut ui, &view, &mouse_down(6, alerts_y));
        assert_eq!(ui.alert_detail.as_deref(), Some("alert node-down@node0"));
        // 真实应用每帧重画:画一帧让弹窗矩形落进 UiState,弹窗外点击才
        // 走"关闭"分支
        draw_at_lang(200, 50, &view, &mut ui, false);
        // 点弹窗外(第一击只关弹窗,不做盒子命中)
        let nodes_x = ui.boxes[BOX_NODES].unwrap().x + 4;
        let nodes_y = ui.boxes[BOX_NODES].unwrap().y + 2; // inner.y+1 = 首数据行
        on_mouse(&mut ui, &view, &mouse_down(nodes_x, nodes_y));
        assert!(ui.alert_detail.is_none(), "弹窗外点击关闭告警详情");
        assert_eq!(ui.focus, BOX_ALERTS, "关弹窗的那一击不换焦点");
        // 再点 nodes 表第一个数据行:焦点与选中
        on_mouse(&mut ui, &view, &mouse_down(nodes_x, nodes_y));
        assert_eq!(ui.focus, BOX_NODES);
        assert_eq!(ui.sel_target, "node0");
        // 双击:节点详情弹窗(告警弹窗先被关闭)
        on_mouse(&mut ui, &view, &mouse_down(nodes_x, nodes_y));
        assert!(ui.alert_detail.is_none());
        assert_eq!(ui.detail.as_deref(), Some("node0"));
    }

    #[test]
    fn mouse_wheel_moves_the_selection_and_outside_click_closes_popups() {
        let view = mk_view(50, 2);
        let mut ui = UiState::new();
        draw_at_lang(200, 50, &view, &mut ui, false);
        // 滚轮在 nodes 盒上 = 移动选中(锚定视口);旧版只改偏移,下一帧
        // 被 follow 弹回,选中在首行时滚轮完全无效
        let nodes_x = ui.boxes[BOX_NODES].unwrap().x + 4;
        let nodes_y = ui.boxes[BOX_NODES].unwrap().y + 4;
        for _ in 0..15 {
            on_mouse(&mut ui, &view, &wheel(nodes_x, nodes_y, false));
        }
        assert_eq!(ui.sel_target, "node45", "滚轮向下 ×15 = 选中走 45 行");
        draw_at_lang(200, 50, &view, &mut ui, false);
        assert!(ui.scroll[BOX_NODES] > 0, "下一帧视口必须跟进,不许弹回");
        // 打开告警详情 → 画一帧记录弹窗矩形 → 点外面关闭
        ui.focus = BOX_ALERTS;
        ui.sel_alert = view.alerts.first().map(|a| a.key.clone());
        ui.alert_detail = ui.sel_alert.clone();
        draw_at_lang(200, 50, &view, &mut ui, false);
        assert!(ui.popup_rect.is_some(), "弹窗矩形已记录");
        on_mouse(&mut ui, &view, &mouse_down(199, 49));
        assert!(ui.alert_detail.is_none(), "弹窗外点击关闭");
    }

    #[test]
    fn move_alert_sel_walks_rows_and_anchors_by_key() {
        let view = mk_view(2, 2);
        let mut ui = UiState::new();
        assert_eq!(ui.sel_alert, None);
        ui.move_alert_sel(&view, 1); // 未选:向下 = 选第一行
        assert_eq!(ui.sel_alert.as_deref(), Some("alert node-down@node0"));
        ui.move_alert_sel(&view, 1);
        assert_eq!(ui.sel_alert.as_deref(), Some("alert node-down@node1"));
        ui.move_alert_sel(&view, 1);
        assert_eq!(
            ui.sel_alert.as_deref(),
            Some("alert node-down@node1"),
            "到底不再动"
        );
        ui.move_alert_sel(&view, -5);
        assert_eq!(ui.sel_alert.as_deref(), Some("alert node-down@node0"));
    }

    #[test]
    fn interval_steps_through_the_ladder() {
        assert_eq!(step_interval(2, 1), 5);
        assert_eq!(step_interval(2, -1), 1);
        assert_eq!(step_interval(1, -1), 1, "到底不环绕");
        assert_eq!(step_interval(60, 1), 60);
        assert_eq!(step_interval(3, 1), 5, "非档位值向上一档不跳档");
        assert_eq!(step_interval(3, -1), 2);
        assert_eq!(step_interval(90, 1), 90, "高于最高档再 + 保持不动");
        assert_eq!(step_interval(90, -1), 60, "高于最高档往回落到顶档");
    }

    #[test]
    fn boxes_toggle_focus_and_zoom() {
        let mut ui = UiState::new();
        ui.toggle_box(BOX_ALERTS);
        ui.move_focus(1);
        assert_eq!(ui.focus, BOX_FLEET, "焦点跳过隐藏的盒子");
        ui.move_focus(-1);
        assert_eq!(ui.focus, BOX_NODES);
        ui.toggle_zoom();
        assert_eq!(ui.zoom, Some(BOX_NODES));
        assert!(ui.is_focused(BOX_NODES) && !ui.is_focused(BOX_FLEET));
        ui.move_focus(1);
        assert_eq!(ui.focus, BOX_NODES, "放大态焦点钉住");
        ui.toggle_box(BOX_NODES);
        assert_eq!(ui.zoom, None, "藏掉被放大的盒子 → 解除放大");
        assert_eq!(ui.focus, BOX_FLEET, "焦点顺延到下一个可见盒子");
        assert!(!ui.visible[BOX_NODES]);
        // 最后一个可见的不许藏
        ui.toggle_box(BOX_FLEET);
        assert!(ui.visible[BOX_FLEET]);
        // 藏了的盒子再按同一个数字回来(真开关,焦点不动)
        ui.toggle_box(BOX_ALERTS);
        ui.toggle_box(BOX_NODES);
        assert!(ui.visible[BOX_NODES] && ui.visible[BOX_ALERTS]);
        assert_eq!(ui.focus, BOX_FLEET, "重新显示不改焦点");
        assert!(ui.visible.iter().all(|v| *v));
        // 放大后再按 z 还原
        ui.toggle_zoom();
        ui.toggle_zoom();
        assert_eq!(ui.zoom, None);
    }

    fn inside(inner: Rect, outer: Rect) -> bool {
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.right() <= outer.right()
            && inner.bottom() <= outer.bottom()
    }

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    const VIS: [[bool; BOX_COUNT]; 7] = [
        [true, true, true],
        [true, false, false],
        [false, true, false],
        [false, false, true],
        [true, true, false],
        [true, false, true],
        [false, true, true],
    ];

    #[test]
    fn place_mirrors_the_main_tui_layouts() {
        let area = Rect::new(0, 0, 120, 40);
        let r = place(area, &UiState::new(), 2);
        let (fl, no, al) = (r[0].unwrap(), r[1].unwrap(), r[2].unwrap());
        // 顶排:走线在左、表在右,两盒齐顶齐底——竖线从顶边贯通到 alerts 的横线
        assert_eq!((fl.x, fl.y), (0, 0));
        assert_eq!(no.x, fl.right(), "classic:走线在左,表在右");
        assert_eq!((no.y, no.bottom()), (fl.y, fl.bottom()), "顶排两盒齐高");
        // alerts:贴底通栏,横线从窗口左缘画到右缘
        assert_eq!((al.x, al.width), (0, area.width), "通栏");
        assert_eq!(al.y, fl.bottom(), "紧贴顶排之下,线不留缝");
        assert_eq!(al.bottom(), area.bottom(), "贴底");
        assert_eq!(al.height, 4, "两条告警 = 边框两行 + 两行内容");

        // wide:走线带横贯在上、表通栏居中,alerts 仍贴底通栏
        let mut wide = UiState::new();
        wide.layout = FleetLayout::Wide;
        let r = place(area, &wide, 0);
        let (fl, no, al) = (r[0].unwrap(), r[1].unwrap(), r[2].unwrap());
        assert_eq!((fl.x, fl.y, fl.width), (0, 0, area.width), "走线带通栏");
        assert_eq!(
            (no.y, no.width),
            (fl.bottom(), area.width),
            "表在走线下方,通栏"
        );
        assert_eq!(
            (al.y, al.bottom(), al.width),
            (no.bottom(), area.bottom(), area.width)
        );
        assert_eq!(al.height, 3, "没有告警 = 边框两行 + 一行说明");

        // 藏掉 alerts:走线 | 表 两列,竖线从顶贯到底
        let mut two = UiState::new();
        two.toggle_box(BOX_ALERTS);
        let r = place(area, &two, 0);
        assert_eq!(r[2], None);
        let (fl, no) = (r[0].unwrap(), r[1].unwrap());
        assert_eq!((fl.height, no.height), (area.height, area.height));
        assert_eq!(no.x, fl.right());

        // 单盒独占
        let mut one = UiState::new();
        one.toggle_box(BOX_NODES);
        one.toggle_box(BOX_ALERTS);
        assert_eq!(place(area, &one, 0)[0], Some(area), "单盒独占");
        assert_eq!(place(area, &one, 0)[1], None);

        let mut z = UiState::new();
        z.focus = BOX_FLEET;
        z.toggle_zoom();
        assert_eq!(place(area, &z, 3)[0], Some(area), "放大:独占主区");
        assert_eq!(place(area, &z, 3)[1], None);
        assert!(z.is_focused(BOX_FLEET) && !z.is_focused(BOX_NODES));
    }

    /// 渲染后逐格核对:每个可见盒子的四条边都是完整的线(四角 + 边框
    /// 字符),通栏的 alerts 横线从窗口左缘画到右缘
    fn assert_frames_closed(w: u16, h: u16, rows: &[String], ui: &UiState, n_alerts: usize) {
        // 与 draw 同一块主区:最后一行是 footer
        let area = Rect::new(0, 0, w, h.saturating_sub(1));
        for r in place(area, ui, n_alerts).into_iter().flatten() {
            if r.width < 2 || r.height < 2 {
                continue; // 太小画不下框
            }
            let cell = |x: u16, y: u16| rows[y as usize].chars().nth(x as usize).unwrap();
            let (x0, y0) = (r.x, r.y);
            let (x1, y1) = (r.right() - 1, r.bottom() - 1);
            let show = format!("{w}x{h} {:?} rect {r:?}\n{}", ui.layout, rows.join("\n"));
            assert_eq!(cell(x0, y0), '╭', "左上角:{show}");
            assert_eq!(cell(x1, y0), '╮', "右上角:{show}");
            assert_eq!(cell(x0, y1), '╰', "左下角:{show}");
            assert_eq!(cell(x1, y1), '╯', "右下角:{show}");
            for y in r.y + 1..r.bottom() - 1 {
                assert_eq!(cell(x0, y), '│', "左边框:{show}");
                assert_eq!(cell(x1, y), '│', "右边框:{show}");
            }
            for x in r.x + 1..r.right() - 1 {
                assert_eq!(cell(x, y1), '─', "底边框要是一条不断的线:{show}");
            }
        }
    }

    #[test]
    fn frames_are_closed_lines_at_every_size() {
        for w in (8..=40u16).chain([44, 60, 100]).step_by(2) {
            for h in (3..=10u16).chain([14, 24]).step_by(2) {
                for vis in VIS {
                    for (layout, zh) in [
                        (FleetLayout::Classic, false),
                        (FleetLayout::Classic, true),
                        (FleetLayout::Wide, false),
                        (FleetLayout::Wide, true),
                    ] {
                        // 两位数的节点数与告警数:标题件最长、告警条最高
                        let n = 12;
                        let view = mk_view(12, n);
                        let mut ui = UiState::new();
                        ui.visible = vis;
                        ui.layout = layout;
                        ui.focus = (0..BOX_COUNT).find(|&i| vis[i]).unwrap();
                        let rows = draw_at_lang(w, h, &view, &mut ui, zh);
                        assert_frames_closed(w, h, &rows, &ui, n);
                        // 通栏的 alerts:横线贯穿整个窗口
                        if ui.visible[BOX_ALERTS]
                            && vis.iter().filter(|v| **v).count() >= 2
                            && h >= 7
                        {
                            let al = place(Rect::new(0, 0, w, h - 1), &ui, n)[BOX_ALERTS].unwrap();
                            assert_eq!((al.x, al.width, al.bottom()), (0, w, h - 1), "{w}x{h}");
                        }
                    }
                }
            }
        }
        // 没有告警(说明行)、弹窗关着、最常见的尺寸再过一遍
        for (w, h) in [(80u16, 24u16), (120, 30), (200, 50)] {
            let mut ui = UiState::new();
            let rows = draw_at_lang(w, h, &mk_view(3, 0), &mut ui, true);
            assert_frames_closed(w, h, &rows, &ui, 0);
        }
        // 放大态:单盒独占主区,框同样闭合
        for (w, h) in [(30u16, 8u16), (80, 24), (200, 50)] {
            for z in 0..BOX_COUNT {
                let mut ui = UiState::new();
                ui.focus = z;
                ui.toggle_zoom();
                let rows = draw_at(w, h, &mk_view(5, 2), &mut ui);
                assert_frames_closed(w, h, &rows, &ui, 2);
            }
        }
    }

    #[test]
    fn place_never_overlaps_or_escapes_at_any_size() {
        for w in (1..=24u16).chain([40, 60, 79, 80, 100, 121, 160]) {
            for h in (1..=10u16).chain([14, 24, 50]) {
                let area = Rect::new(0, 0, w, h);
                for layout in [FleetLayout::Classic, FleetLayout::Wide] {
                    for vis in VIS {
                        for zoom in [false, true] {
                            for n in [0usize, 1, 5] {
                                let mut ui = UiState::new();
                                ui.layout = layout;
                                ui.visible = vis;
                                ui.focus = (0..BOX_COUNT).find(|&i| vis[i]).unwrap();
                                if zoom {
                                    ui.toggle_zoom();
                                }
                                let shown = vis.iter().filter(|v| **v).count();
                                let r: Vec<Rect> =
                                    place(area, &ui, n).into_iter().flatten().collect();
                                assert_eq!(
                                    r.len(),
                                    if shown == 1 || zoom { 1 } else { shown },
                                    "{w}x{h} {vis:?} zoom={zoom}"
                                );
                                for (i, a) in r.iter().enumerate() {
                                    assert!(
                                        inside(*a, area),
                                        "{w}x{h} {vis:?} zoom={zoom}: box {i} 越界 {a:?}"
                                    );
                                    for b in &r[..i] {
                                        assert!(
                                            !overlaps(*a, *b),
                                            "{w}x{h} {vis:?} zoom={zoom}: {a:?} 与 {b:?} 重叠"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn follow_keeps_the_two_line_selection_on_screen() {
        assert_eq!(follow(0, Some(3), 10, 5), 0, "已可见不动");
        assert_eq!(follow(0, Some(4), 10, 5), 1, "选中行要两行 → 窗口下移");
        assert_eq!(follow(1, Some(4), 10, 5), 1);
        assert_eq!(follow(3, Some(1), 10, 5), 1, "往上越界 → 选中行贴顶");
        assert_eq!(follow(3, None, 10, 5), 3, "未持焦保持偏移");
        assert_eq!(follow(0, None, 4, 5), 0, "列表放得下就回到顶");
        assert_eq!(follow(0, Some(7), 10, 2), 7, "cap ≤ 2 只放选中行");
        // rows_end 与 follow 配套:预算 ≥ 1 行时选中行一定被画出来
        for len in 0..12usize {
            for cap in 1..8usize {
                for si in 0..len {
                    let off = follow(0, Some(si), len, cap);
                    let end = rows_end(off, Some(si), len, cap);
                    assert!(
                        si >= off && si < end,
                        "len={len} cap={cap} si={si} off={off} end={end}"
                    );
                }
            }
        }
        assert_eq!(rows_end(0, Some(0), 5, 0), 0, "零预算什么都不画");
    }

    #[test]
    fn footer_leads_with_the_keys_that_matter() {
        let text =
            |spans: Vec<Span>| -> String { spans.iter().map(|x| x.content.to_string()).collect() };
        let all = |ui: &UiState| text(footer_spans(ui, false, usize::MAX));
        let s = all(&UiState::new());
        let pos = |needle: &str| s.find(needle).unwrap_or(usize::MAX);
        // q 置顶、m 菜单紧随(主 TUI 同款惯例)
        assert!(pos("[q] quit") < pos("[m] menu"), "q 置顶: {s}");
        assert!(pos("[m] menu") < pos("[enter] detail"), "menu 紧随其后");
        // 方向键约定俗成不显示;help/graph/排序/布局收进 m 菜单
        assert_eq!(pos("[↑↓]"), usize::MAX, "方向键不上页脚");
        assert_eq!(pos("[←→]"), usize::MAX, "方向键不上页脚");
        assert_eq!(pos("[h]"), usize::MAX, "帮助收进 m 菜单");
        assert_eq!(pos("[n]"), usize::MAX, "图形态收进 m 菜单");
        assert!(
            pos("[q] quit") < pos("[1-3] boxes"),
            "窄终端从右裁,quit 排在冷门键前面"
        );
        // 窄终端:放不下的键整键丢弃,标签不留半截;暂停徽标永远在最前。
        // spans = 前导空格、徽标,此后每两段是一把键([键]、标签)
        let mut ui = UiState::new();
        ui.paused = true;
        let spans = footer_spans(&ui, false, usize::MAX);
        let keys = spans.len() / 2 - 1;
        let expect = |n: usize| -> String {
            spans
                .iter()
                .take(2 + 2 * n)
                .map(|x| x.content.to_string())
                .collect()
        };
        for n in 0..keys {
            let w: usize = spans
                .iter()
                .take(2 + 2 * n)
                .map(|x| disp_w(&x.content))
                .sum();
            assert_eq!(text(footer_spans(&ui, false, w)), expect(n), "余量 {w} 列");
            assert_eq!(
                text(footer_spans(&ui, false, w + 1)),
                expect(n),
                "余量 {} 列:下一把键放不下,整键掉",
                w + 1
            );
        }
        assert!(s.contains("[space] pause") && !s.contains("paused"));
        let mut ui = UiState::new();
        ui.paused = true;
        assert!(all(&ui).contains("paused"));
        ui.toggle_zoom();
        let z = all(&ui);
        assert!(z.contains("[z] exit zoom") && z.contains("[q] quit"), "{z}");
    }

    #[test]
    fn menu_rows_cycle_and_close_modal_covers_the_menu() {
        let mut ui = UiState::new();
        assert_eq!(ui.menu, None, "默认关闭");
        ui.menu = Some(0);
        assert_eq!(menu_rows(&ui, false).len(), super::menu_len());
        // 图行循环
        assert_eq!(ui.sum_mode.label(), "stack");
        menu_cycle(&mut ui, false);
        assert_eq!(ui.sum_mode.label(), "hybrid");
        // 排序/布局行
        ui.menu = Some(1);
        menu_cycle(&mut ui, false);
        assert_eq!(ui.sort.label(), "rx");
        ui.menu = Some(2);
        menu_cycle(&mut ui, false);
        assert_eq!(ui.layout.label(), "wide");
        // 帮助行:开帮助、关菜单
        ui.menu = Some(3);
        menu_cycle(&mut ui, false);
        assert!(ui.help && ui.menu.is_none());
        // ← 的反方向循环:每一行都回到上一个取值
        ui.menu = Some(MENU_GRAPH);
        menu_cycle(&mut ui, false);
        assert_eq!(ui.sum_mode.label(), "line");
        menu_cycle(&mut ui, true);
        assert_eq!(ui.sum_mode.label(), "hybrid");
        ui.menu = Some(MENU_ORDER);
        menu_cycle(&mut ui, true);
        assert_eq!(ui.sort.label(), "cfg", "排序反循环回到 cfg");
        ui.menu = Some(MENU_LAYOUT);
        menu_cycle(&mut ui, true);
        assert_eq!(ui.layout.label(), "classic");
        ui.menu = Some(MENU_HELP);
        menu_cycle(&mut ui, true);
        assert!(ui.help && ui.menu.is_none(), "帮助行两个方向都是开帮助");
        // close_modal 收敛路径覆盖菜单
        ui.menu = Some(2);
        super::close_modal(&mut ui);
        assert_eq!(ui.menu, None);
        // ↑↓ 夹紧边界由 menu_len 把关
        assert!(super::menu_len() >= 1);
    }

    fn mouse(
        kind: crossterm::event::MouseEventKind,
        col: u16,
        row: u16,
    ) -> crossterm::event::MouseEvent {
        crossterm::event::MouseEvent {
            kind,
            column: col,
            row,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }
    }

    #[test]
    fn menu_keeps_its_popup_rect_and_blocks_what_is_underneath() {
        use crossterm::event::{MouseButton, MouseEventKind};
        // 菜单开着一帧之后命中矩形必须还在:帧尾的「没有弹窗在画」判定
        // 曾漏掉 menu,popup() 刚记下的矩形同帧被抹——鼠标看不见菜单,
        // 点外面关不掉、点击/滚轮穿透到底下的盒子
        let view = mk_view(3, 0);
        let mut ui = UiState::new();
        ui.menu = Some(0);
        let _ = draw_at(120, 30, &view, &mut ui);
        ui.popup_rect.expect("菜单开着时命中矩形必须保留");
        // 点弹窗外面(左上角的 ¹fleet 区域):关菜单,焦点不动
        on_mouse(
            &mut ui,
            &view,
            &mouse(MouseEventKind::Down(MouseButton::Left), 3, 3),
        );
        assert!(ui.menu.is_none(), "点弹窗外面应当关掉菜单");
        assert_eq!(ui.focus, BOX_NODES, "关弹窗的点击不穿透到底下的盒子");
    }

    #[test]
    fn menu_rows_respond_to_their_own_key_hints() {
        // 行上写着 `[n] graph` / `[s] order` / `[Tab] layout` / `[h] help`:
        // 这四个键在菜单里必须真管用(第一版只有 h 直通,其余是死键)
        use crossterm::event::KeyCode;
        let mut ui = UiState::new();
        ui.menu = Some(0);
        assert!(on_menu_key(&mut ui, KeyCode::Char('n')));
        assert_eq!((ui.menu, ui.sum_mode.label()), (Some(MENU_GRAPH), "hybrid"));
        assert!(on_menu_key(&mut ui, KeyCode::Char('s')));
        assert_eq!((ui.menu, ui.sort.label()), (Some(MENU_ORDER), "rx"));
        assert!(on_menu_key(&mut ui, KeyCode::Tab));
        assert_eq!((ui.menu, ui.layout.label()), (Some(MENU_LAYOUT), "wide"));
        assert!(on_menu_key(&mut ui, KeyCode::Char('h')));
        assert!(ui.help && ui.menu.is_none(), "h 直通帮助行");

        // 主监视器菜单同款:j/k 上下、← 反循环、enter/→/l/space 正循环
        let mut ui = UiState::new();
        ui.menu = Some(0);
        on_menu_key(&mut ui, KeyCode::Char('j'));
        assert_eq!(ui.menu, Some(1));
        on_menu_key(&mut ui, KeyCode::Char('j'));
        assert_eq!(ui.menu, Some(2));
        on_menu_key(&mut ui, KeyCode::Char('j'));
        assert_eq!(ui.menu, Some(3));
        on_menu_key(&mut ui, KeyCode::Char('j'));
        assert_eq!(ui.menu, Some(3), "末行夹住");
        on_menu_key(&mut ui, KeyCode::Char('k'));
        assert_eq!(ui.menu, Some(2));
        // 布局只有两个取值:← 和 → 都是翻转(反循环在图形态/排序行才分方向)
        assert_eq!(ui.layout.label(), "classic");
        on_menu_key(&mut ui, KeyCode::Left);
        assert_eq!(ui.layout.label(), "wide");
        on_menu_key(&mut ui, KeyCode::Right);
        assert_eq!(ui.layout.label(), "classic");
        on_menu_key(&mut ui, KeyCode::Enter);
        assert_eq!(ui.layout.label(), "wide");
        on_menu_key(&mut ui, KeyCode::Char('l'));
        assert_eq!(ui.layout.label(), "classic");
        on_menu_key(&mut ui, KeyCode::Char(' '));
        assert_eq!(ui.layout.label(), "wide");
        // 没绑定的键不处理;esc/m 关闭
        assert!(
            !on_menu_key(&mut ui, KeyCode::Char('z')),
            "z 在菜单里不响应"
        );
        assert_eq!(ui.menu, Some(2));
        assert!(on_menu_key(&mut ui, KeyCode::Char('m')));
        assert!(ui.menu.is_none());
        ui.menu = Some(1);
        assert!(on_menu_key(&mut ui, KeyCode::Esc));
        assert!(ui.menu.is_none());
    }

    #[test]
    fn menu_wheel_and_click_select_rows() {
        use crossterm::event::{MouseButton, MouseEventKind};
        let view = mk_view(3, 0);
        let mut ui = UiState::new();
        ui.menu = Some(0);
        let _ = draw_at(120, 30, &view, &mut ui);
        let rect = ui.popup_rect.unwrap();
        let at = |kind| mouse(kind, rect.x + 2, rect.y + 1);
        // 滚轮 = 上下移动选中行(首末夹住)
        on_mouse(&mut ui, &view, &at(MouseEventKind::ScrollDown));
        assert_eq!(ui.menu, Some(1));
        on_mouse(&mut ui, &view, &at(MouseEventKind::ScrollUp));
        assert_eq!(ui.menu, Some(0));
        on_mouse(&mut ui, &view, &at(MouseEventKind::ScrollUp));
        assert_eq!(ui.menu, Some(0), "首行夹住");
        // 点第 3 行 = 选中第 3 项;同一行紧接着再点(双击窗口内)= 循环该项
        let row2 = rect.y + 1 + 2;
        let click = || mouse(MouseEventKind::Down(MouseButton::Left), rect.x + 4, row2);
        on_mouse(&mut ui, &view, &click());
        assert_eq!(ui.menu, Some(2));
        assert_eq!(ui.layout.label(), "classic");
        on_mouse(&mut ui, &view, &click());
        assert_eq!(ui.layout.label(), "wide", "双击菜单行 = enter");
        assert_eq!(ui.menu, Some(2), "循环之后菜单仍开着");
        // 点标题行 / 提示行:不改选中
        let edge = |row| mouse(MouseEventKind::Down(MouseButton::Left), rect.x + 4, row);
        on_mouse(&mut ui, &view, &edge(rect.y));
        assert_eq!(ui.menu, Some(2));
        on_mouse(&mut ui, &view, &edge(rect.y + 5));
        assert_eq!(ui.menu, Some(2));
    }

    #[test]
    fn menu_values_line_up_in_both_languages() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        // 标签按显示宽度补位(中文标签是双宽字符):四行的值必须从同一列
        // 开始。按单元格量——拼接成字符串再量会被中文的续格(缓冲区里
        // 也是空格符号)带歪
        for zh in [false, true] {
            crate::theme::init();
            let view = mk_view(3, 0);
            let mut ui = UiState::new();
            ui.menu = Some(0);
            let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
            term.draw(|f| draw(f, &view, &mut ui, zh)).unwrap();
            let rect = ui.popup_rect.expect("菜单矩形");
            let buf = term.backend().buffer();
            for r in rect.y + 1..rect.y + 5 {
                // 行内布局:`▸ [n  ] ` 8 列 + 标签补到 6 列 + 1 格分隔 + 值
                let (sep, val) = (rect.x + 1 + 14, rect.x + 1 + 15);
                let cells: Vec<String> = (rect.x..rect.right())
                    .map(|x| buf[(x, r)].symbol().to_string())
                    .collect();
                assert_eq!(
                    buf[(sep, r)].symbol(),
                    " ",
                    "zh={zh} 第 {} 行:标签补位不足,值提前了 {cells:?}",
                    r - rect.y,
                );
                assert_ne!(
                    buf[(val, r)].symbol(),
                    " ",
                    "zh={zh} 第 {} 行:值没有从第 15 列开始 {cells:?}",
                    r - rect.y,
                );
            }
        }
    }

    #[test]
    fn menu_state_footer_lists_only_keys_that_still_work() {
        // 菜单态下 enter/space 是「循环选中项」,r/c/z/1-3 不响应:页脚
        // 不能再照常宣传 [enter] detail / [space] pause / …
        let flat = |ui: &UiState| {
            footer_spans(ui, false, usize::MAX)
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        let mut ui = UiState::new();
        ui.menu = Some(0);
        let s = flat(&ui);
        assert!(
            s.contains("[q] close") && s.contains("[enter] cycle"),
            "{s}"
        );
        for gone in [
            "[enter] detail",
            "[space] pause",
            "[m] menu",
            "[r] refresh",
            "[c] copy kill",
            "[z] zoom",
            "[1-3]",
        ] {
            assert!(!s.contains(gone), "菜单态页脚不该再出现 {gone}:{s}");
        }
        ui.menu = None;
        let s = flat(&ui);
        assert!(
            s.contains("[enter] detail") && s.contains("[space] pause"),
            "菜单关了回到常驻页脚:{s}"
        );
    }

    #[test]
    fn title_reports_the_graph_that_is_actually_drawn() {
        // >8 台存活时渲染回落成纯 Σ 线:标题必须如实写 line(曾照旧写
        // stack/hybrid);键与标签之间留一格(曾拼成 "ngraph stack")
        crate::theme::init();
        let all_alive = |n: usize| {
            let mut view = mk_view(n, 0);
            for (i, t) in view.order.iter().enumerate() {
                let raw = model::fixture::snap("h", i as f64, 5.0);
                view.samples.insert(t.clone(), model::aggregate(t, &raw, 7));
            }
            view
        };
        let mut ui = UiState::new();
        assert_eq!(ui.sum_mode, SumMode::Stack);
        let lines = draw_at(200, 40, &all_alive(9), &mut ui);
        assert!(lines[0].contains("n graph line"), "{}", lines[0]);
        // 8 台及以内:标题跟着 n 选的形态走
        let mut ui = UiState::new();
        let lines = draw_at(200, 40, &all_alive(8), &mut ui);
        assert!(lines[0].contains("n graph stack"), "{}", lines[0]);
        ui.sum_mode = SumMode::Hybrid;
        let lines = draw_at(200, 40, &all_alive(8), &mut ui);
        assert!(lines[0].contains("n graph hybrid"), "{}", lines[0]);
    }

    #[test]
    fn help_rows_lead_with_q_and_skip_arrow_keys() {
        let rows = help_rows(false);
        assert_eq!(rows[0].0, "q", "帮助表 q 置顶");
        let keys: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert!(
            !keys.iter().any(|k| k.contains("↑") || k.contains("←")),
            "方向键约定俗成不列"
        );
        assert!(keys.contains(&"n"), "图形态在帮助表里");
        assert!(keys.contains(&"m"), "菜单键在帮助表里");
    }

    #[test]
    fn pad_pads_and_truncates_by_display_width() {
        assert_eq!(pad("ab", 4), "ab  ");
        assert_eq!(pad("abcdef", 3), "abc");
        assert_eq!(pad("节点abc", 5), "节点a");
        assert_eq!(pad("节点", 3), "节 ", "双宽字符不会溢出");
    }

    #[test]
    fn detail_lists_busy_interfaces_first_and_counts_the_idle_ones() {
        let mut raw = model::fixture::snap("mac", 0.0, 0.0);
        let base = raw.net.interfaces[0].clone();
        raw.net.interfaces.clear();
        fn add(raw: &mut Snapshot, base: &crate::snapshot::IfaceSnapshot, name: String, rx: f64) {
            let mut i = base.clone();
            i.name = name;
            i.rx_bps = rx;
            i.tx_bps = 0.0;
            raw.net.interfaces.push(i);
        }
        // 12 个空闲接口 + 3 个有流量的;选中的 en0 自己零流量
        for i in 0..12 {
            add(&mut raw, &base, format!("utun{i}"), 0.0);
        }
        for (name, rx) in [("en7", 900.0), ("en5", 300.0), ("en6", 10.0)] {
            add(&mut raw, &base, name.into(), rx);
        }
        add(&mut raw, &base, "en0".into(), 0.0);
        let text = |raw: &Snapshot| {
            detail_lines("n", Some(raw), None, false)
                .iter()
                .map(text_of)
                .collect::<Vec<_>>()
        };
        let l = text(&raw);
        let joined = l.join("\n");
        let first = l.iter().position(|l| l.contains("en0")).unwrap();
        assert!(l[first].contains("←"), "选中的接口必列且带标记");
        assert!(
            l[first + 1].contains("en7") && l[first + 2].contains("en5"),
            "其余按流量降序:\n{joined}"
        );
        assert!(!joined.contains("utun"), "空闲接口不列:\n{joined}");
        assert!(joined.contains("+12 idle"), "{joined}");

        // 有流量的超过上限:多出来的与空闲的分别报数
        for i in 0..10 {
            add(&mut raw, &base, format!("veth{i}"), 100.0 - i as f64);
        }
        let joined = text(&raw).join("\n");
        assert!(joined.contains("+6 · +12 idle"), "{joined}");
        assert!(!joined.contains("veth7"), "第 8 行之后的不列:\n{joined}");
    }

    #[test]
    fn cut_and_fit_keep_whole_spans_then_ellipsize() {
        assert_eq!(cut("节点abc", 5), "节点a");
        assert_eq!(cut("节点", 3), "节", "双宽字符不会溢出");
        assert_eq!(pad("节点", 3), "节 ", "补齐只补到列宽");
        // 全放得下:原样
        let l = fit(vec![Span::raw("abc"), Span::raw("de")], 5);
        assert_eq!(text_of(&l), "abcde");
        // 第一个放不下的 span 截到余宽 + 省略号,其后的丢弃
        let l = fit(
            vec![Span::raw("abc"), Span::raw("defgh"), Span::raw("zzz")],
            7,
        );
        assert_eq!(text_of(&l), "abcdef…", "3 + 余 4 列 = 3 字 + 省略号");
        // 余宽不足 2 列(1 列内容 + 1 列省略号):直接丢
        let l = fit(vec![Span::raw("abcde"), Span::raw("zz")], 6);
        assert_eq!(text_of(&l), "abcde");
        assert_eq!(text_of(&fit(vec![Span::raw("abc")], 0)), "");
    }

    #[test]
    fn clip_groups_keep_columns_whole() {
        let g = vec![
            vec![Span::raw("node")],
            vec![Span::raw(" "), Span::raw("rx")],
            vec![Span::raw(" "), Span::raw("tx")],
            vec![Span::raw(" "), Span::raw("net procs")],
        ];
        assert_eq!(text_of(&clip_groups(g.clone(), 40)), "node rx tx net procs");
        // 末列放不下:整列丢,不出半截 "net"
        assert_eq!(text_of(&clip_groups(g.clone(), 12)), "node rx tx");
        assert_eq!(text_of(&clip_groups(g.clone(), 9)), "node rx");
        // 第一列自己就放不下:硬切,不留空行
        assert_eq!(text_of(&clip_groups(g, 2)), "no");
        assert_eq!(text_of(&clip_groups(Vec::new(), 9)), "");
    }

    #[test]
    fn fit_groups_drop_a_fact_whole() {
        // 标签 + 值是一组:整组放得下才留,不留孤儿片段
        let g = vec![
            vec![Span::raw("a")],
            vec![Span::raw("bbbb"), Span::raw("cc")],
            vec![Span::raw("dd")],
        ];
        assert_eq!(text_of(&fit_groups(g.clone(), 20)), "abbbbccdd");
        assert_eq!(text_of(&fit_groups(g.clone(), 7)), "abbbbcc");
        assert_eq!(
            text_of(&fit_groups(g.clone(), 6)),
            "a",
            "第二组放不下 → 整组丢,后面的也不留"
        );
        // 第一组放不下:截断 + 省略号,行不空
        let g = vec![vec![Span::raw("abcdef")], vec![Span::raw("z")]];
        assert_eq!(text_of(&fit_groups(g, 4)), "abc…");
        assert_eq!(text_of(&fit_groups(Vec::new(), 9)), "");
    }

    #[test]
    fn node_cols_give_the_slack_to_name_then_top_talker() {
        // 97 列:数字列 40 + 间隔 6,余 51 → 名称封顶 18,其余全归 TOP TALKER
        assert_eq!(node_cols(97), [18, 10, 10, 9, 6, 5, 33]);
        assert_eq!(node_cols(200), [18, 10, 10, 9, 6, 5, 136]);
        // 余量刚好够名称保底 + 末列保底
        assert_eq!(node_cols(76), [12, 10, 10, 9, 6, 5, 18]);
        // 余量再宽一点:名称一路吃到封顶
        assert_eq!(node_cols(80), [16, 10, 10, 9, 6, 5, 18]);
        assert_eq!(node_cols(82), [18, 10, 10, 9, 6, 5, 18]);
        assert_eq!(node_cols(86), [18, 10, 10, 9, 6, 5, 22]);
        // 更窄:名称保底,末列按余量收缩
        assert_eq!(node_cols(70), [12, 10, 10, 9, 6, 5, 12]);
        assert_eq!(node_cols(58), [12, 10, 10, 9, 6, 5, 0]);
        assert_eq!(node_cols(40), [NAME_MIN, 10, 10, 9, 6, 5, 0]);
        // 名称 + 数字列放得下时总宽守恒(再窄由 clip_groups 整列丢)
        for w in [58u16, 70, 76, 80, 97, 140, 200] {
            let c = node_cols(w);
            assert_eq!(c.iter().sum::<usize>() + 6, usize::from(w), "{w}");
        }
    }

    #[test]
    fn node_lines_are_sanitized_and_failed_rows_carry_the_hint() {
        let mut raw = model::fixture::snap("\x1b]0;evil\x07host", 100.0, 50.0);
        if let Some(p) = raw.procs.first_mut() {
            p.name = "\x1b[31msneaky\x1b[0m".into();
        }
        let ok = model::aggregate("\x1bhost", &raw, 5);
        let cols = node_cols(120);
        let t = text_of(&node_line(Some(&ok), "\x1bhost", &cols, 120));
        assert!(!t.contains('\x1b'), "控制符必须剥除: {t:?}");
        assert!(t.contains("sneaky"));

        // 失败行:整行给原因 + 可操作提示(不再挤在末列里被截断)
        let bad = model::failed_parts(
            "nas",
            model::fail_parts(false, model::FailKind::NeedKey, "nas", ""),
        );
        let t = text_of(&node_line(Some(&bad), "nas", &node_cols(120), 120));
        assert!(t.contains("⚠ no SSH key configured"), "{t}");
        assert!(t.contains("`ltop fleet setup nas`"), "{t}");
        // 窄盒:提示放不下 → 截到余宽 + 省略号
        let t = text_of(&node_line(Some(&bad), "nas", &node_cols(56), 56));
        assert!(t.ends_with('…') && !t.contains("fleet setup"), "{t}");
        // 更窄:连省略号都放不下 → 提示整段丢弃,原因完整
        let t = text_of(&node_line(Some(&bad), "nas", &node_cols(36), 36));
        assert_eq!(
            t,
            format!("{}⚠ no SSH key configured", pad("nas", NAME_MIN))
        );

        // 首轮未回:名称 + …
        let t = text_of(&node_line(None, "nas", &node_cols(80), 80));
        assert!(t.starts_with("nas") && t.contains('…'), "{t}");
    }

    #[test]
    fn selected_lines_keep_the_row_and_explain_failures() {
        let view = mk_view(3, 0);
        let l = selected_lines(&view, "node2", &node_cols(96), 96, false);
        assert_eq!(l.len(), 2);
        let t = text_of(&l[0]);
        assert!(t.contains("node2") && t.contains("pull timed out"), "{t}");
        let t = text_of(&l[1]);
        assert!(t.contains("last ok 5s ago"), "{t}");

        // 第一行仍是表格行本身:选中哪台,哪台的数字就还在各自的表头下。
        // 对齐方式 = 浮层的名称列比表行窄 1(锚点竖条占掉内 x 那一格),
        // 浮层整体画在 x+1 → 后续数字字段与表头逐列对齐
        let cols = node_cols(96);
        let l = selected_lines(&view, "node1", &cols, 96, false);
        let w0 = |ln: &Line| disp_w(&ln.spans[0].content);
        let row = node_line(view.samples.get("node1"), "node1", &cols, 96);
        assert_eq!(
            w0(&l[0]) + 1,
            w0(&row),
            "浮层名称列窄 1(竖条占位),数字列才能落在表头下"
        );
        // 除宽度外,同一份数据、同一列序
        let over = text_of(&l[0]);
        let row_t = text_of(&row);
        for f in over.split_whitespace() {
            assert!(row_t.contains(f), "浮层字段 {f:?} 不在表行里");
        }
        assert!(!over.contains('…'), "{over:?}");
        // 宽盒:表里放不下的事实全在
        let l = selected_lines(&view, "node1", &node_cols(200), 200, false);
        let all = format!("{}\n{}", text_of(&l[0]), text_of(&l[1]));
        for needle in [
            "node1",
            "(host-1)",
            "ltop 0.2.13",
            "iface",
            "lan 0 subnets",
            "disk Σ",
            "udp off",
        ] {
            assert!(all.contains(needle), "缺 {needle}:\n{all}");
        }
        assert!(!all.contains('…') && !all.contains('\x1b'), "{all:?}");
        // 窄盒:放不下的整段丢弃,行宽不越界
        let l = selected_lines(&view, "node1", &node_cols(60), 60, false);
        let t = text_of(&l[1]);
        assert_eq!(
            t, "(host-1)  linux · aarch64 · ltop 0.2.13   iface en0",
            "放不下的组整组丢"
        );
        assert_eq!(selected_lines(&view, "ghost", &cols, 96, false).len(), 2);
    }

    #[test]
    fn detail_lines_group_facts_sanitized() {
        let mut view = mk_view(3, 0);
        if let Some(r) = view.raws.get_mut("node1") {
            r.meta.os = "\x1bmacos".into();
        }
        let l = detail_lines(
            "node1",
            view.raws.get("node1"),
            view.samples.get("node1"),
            false,
        );
        let all = l.iter().map(text_of).collect::<Vec<_>>().join("\n");
        assert!(!all.contains('\x1b'));
        for needle in [
            "node1",
            "host-1",
            "macos",
            "subnets",
            "gateways",
            "session",
            "top processes",
            "udp helper",
        ] {
            assert!(all.contains(needle), "缺 {needle}:\n{all}");
        }
        // 本轮失败但留有上次成功的快照:首行说明
        let l = detail_lines(
            "node2",
            view.raws.get("node2"),
            view.samples.get("node2"),
            false,
        );
        assert!(
            text_of(&l[0]).contains("last good snapshot"),
            "{:?}",
            text_of(&l[0])
        );
        assert!(text_of(&l[0]).contains("pull timed out"));
        // 从未成功过
        assert_eq!(detail_lines("x", None, None, false).len(), 1);
        assert_eq!(
            detail_lines("x", None, Some(&model::failed("x", "boom".into())), false).len(),
            1
        );
    }

    #[test]
    fn help_lists_the_ltop_key_habits() {
        for zh in [true, false] {
            let keys: Vec<String> = help_rows(zh).into_iter().map(|(k, _)| k).collect();
            for k in ["Tab", "1-3", "z", "space", "h / ?", "q", "esc", "- / +"] {
                assert!(keys.iter().any(|x| x == k), "{k} 缺失");
            }
            assert_eq!(help_notes(zh).len(), 5);
        }
    }

    #[test]
    fn classic_frame_has_the_three_boxes() {
        let view = mk_view(4, 2);
        let mut ui = UiState::new();
        let rows = draw_at(120, 30, &view, &mut ui);
        let joined = rows.join("\n");
        assert!(joined.contains("fleet"), "¹fleet 盒标题");
        assert!(
            joined.contains("nodes") && joined.contains("alerts"),
            "²³ 盒标题"
        );
        assert!(joined.contains("NET PROCS"), "表头:\n{joined}");
        assert!(joined.contains("alert node-down — node0"), "告警行");
        assert!(joined.contains("2 active"));
        assert!(
            joined.contains("[q] quit") && joined.contains("[m] menu"),
            "footer(q 置顶、菜单紧随)"
        );
        assert!(joined.contains('╭') && joined.contains('╯'), "圆角盒框");
        assert!(rows.last().unwrap().contains(':'), "右下角时钟");
        assert_eq!(ui.sel_target, "node0", "首帧取展示序第一个");

        // 表放不下 → 标题带 +N 隐藏行提示
        let long = mk_view(40, 0);
        let rows = draw_at(120, 14, &long, &mut ui);
        assert!(
            rows.iter().any(|r| r.contains('+')),
            "+N 提示:\n{}",
            rows.join("\n")
        );
    }

    #[test]
    fn draw_survives_tiny_terminals() {
        let view = mk_view(7, 3);
        for w in (1..=14u16).chain([20, 40, 79, 120]) {
            for h in (1..=6u16).chain([9, 15, 30]) {
                for vis in VIS {
                    for (layout, popup) in [
                        (FleetLayout::Classic, 0),
                        (FleetLayout::Wide, 1),
                        (FleetLayout::Classic, 2),
                        (FleetLayout::Wide, 3),
                        (FleetLayout::Wide, 2),
                    ] {
                        let mut ui = UiState::new();
                        ui.layout = layout;
                        ui.visible = vis;
                        ui.focus = (0..BOX_COUNT).find(|&i| vis[i]).unwrap();
                        match popup {
                            1 => ui.help = true,
                            2 => ui.detail = Some("node1".into()),
                            3 => ui.toggle_zoom(),
                            _ => {}
                        }
                        let rows = draw_at(w, h, &view, &mut ui);
                        assert_eq!(rows.len(), h as usize);
                        assert!(view.order.contains(&ui.sel_target), "选中必须留在表里");
                    }
                }
            }
        }
    }

    fn mouse_kind(
        kind: crossterm::event::MouseEventKind,
        col: u16,
        row: u16,
    ) -> crossterm::event::MouseEvent {
        crossterm::event::MouseEvent {
            kind,
            column: col,
            row,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }
    }

    /// 评审实证(120×30,3 条告警挤在 2 行的条内):选中最后一行时
    /// 旧版按"选中占两行"的 follow 多滚一行——第一行被藏掉、底部留空,
    /// 且点击命中的换算与绘制分叉,点可见的行会选到被藏起来的那条
    #[test]
    fn alerts_strip_stays_aligned_when_the_last_row_is_selected() {
        crate::theme::init();
        let view = mk_view(6, 30);
        let mut ui = UiState::new();
        ui.focus = BOX_ALERTS;
        draw_at(80, 22, &view, &mut ui); // 首行自动选中
        let al = ui.boxes[BOX_ALERTS].unwrap();
        let inner_y = al.y + 1;
        let vis = (al.height - 2) as usize;
        let n = 30;
        assert!(vis < n, "前提:条必须放不下全部告警(实测 vis={vis})");
        for _ in 0..n {
            ui.move_alert_sel(&view, 1);
        }
        assert_eq!(
            ui.sel_alert.as_deref(),
            Some("alert node-down@node29"),
            "选到最后一行"
        );
        let rows = draw_at(80, 22, &view, &mut ui);
        // 行形如 "⚠ alert node-down — node22 (down 3 beats)";用带分隔的
        // 模式匹配,"node2" 才不会撞上 "node22" 的前缀
        let shown: Vec<Option<usize>> = (0..vis)
            .map(|k| {
                (0..n)
                    .find(|i| rows[(inner_y + k as u16) as usize].contains(&format!("— node{i} (")))
            })
            .collect();
        assert!(
            shown.iter().all(|s| s.is_some()),
            "条内不许出现空行: {shown:?}"
        );
        assert_eq!(
            shown.last().copied().flatten(),
            Some(29),
            "选中行必须可见: {shown:?}"
        );
        // 点击"画出来的"第一行(被推挤后显示的是 node{30-vis})→ 必须选它
        on_mouse(&mut ui, &view, &mouse_down(6, inner_y));
        assert_eq!(
            ui.sel_alert.as_deref(),
            Some(format!("alert node-down@node{}", 30 - vis).as_str()),
            "点击哪行选哪行(旧版与绘制分叉,会选到被藏起的行)"
        );
    }

    /// 评审实证(tmux 真鼠标):nodes 未持焦时整表单行高绘制,命中换算
    /// 却按"选中行两行"算——点 n3 选中 n2。修后命中与绘制同源
    #[test]
    fn nodes_click_matches_drawing_when_the_box_is_unfocused() {
        crate::theme::init();
        let view = mk_view(10, 0);
        let mut ui = UiState::new();
        ui.focus = BOX_FLEET; // nodes 未持焦
        ui.sel_target = "node0".into();
        let rows = draw_at(200, 50, &view, &mut ui);
        let nd = ui.boxes[BOX_NODES].unwrap();
        let mut row_node2 = None;
        for (y, r) in rows.iter().enumerate() {
            let after: String = r.chars().skip((nd.x + 1) as usize).take(7).collect();
            if after.starts_with("node2 ") {
                row_node2 = Some(y as u16);
            }
        }
        let y = row_node2.expect("node2 行已画出");
        on_mouse(&mut ui, &view, &mouse_down(nd.x + 4, y));
        assert_eq!(ui.sel_target, "node2", "点哪行选哪行");
    }

    /// 评审实证:滚轮/滑块拖拽只改偏移,下一帧被 follow 按选中位置弹回
    /// (选中在首行时完全无效)。修后滚轮移动选中、拖拽带动选中,都能站稳
    #[test]
    fn wheel_and_thumb_drag_move_the_view_and_survive_the_next_frame() {
        crate::theme::init();
        let view = mk_view(40, 0);
        let mut ui = UiState::new(); // nodes 持焦,draw 后选中首行
        draw_at(120, 30, &view, &mut ui);
        let nd = ui.boxes[BOX_NODES].unwrap();
        // 滚 8 次(×3 = 24 行):选中离开视口顶部后,下一帧必须把视口带过去
        for _ in 0..8 {
            on_mouse(&mut ui, &view, &wheel(nd.x + 4, nd.y + 3, false));
        }
        assert_eq!(ui.sel_target, "node24", "滚轮 = 移动选中");
        draw_at(120, 30, &view, &mut ui);
        assert!(ui.scroll[BOX_NODES] > 0, "下一帧视口必须跟进");
        // 滑块拖到底(Down 抓住 → Drag 到轨道末端)同样要在下一帧站得住
        let (_, off, visible, bar) = nodes_geom(&ui, &view, nd);
        let bar = bar.expect("40 行的表必有滚动条");
        let thumb0 = crate::ui::scrollbar_thumb_row(bar, 40, off, visible);
        on_mouse(
            &mut ui,
            &view,
            &mouse_kind(
                crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
                bar.x,
                thumb0,
            ),
        );
        on_mouse(
            &mut ui,
            &view,
            &mouse_kind(
                crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
                bar.x,
                bar.bottom() - 2,
            ),
        );
        assert!(ui.scroll[BOX_NODES] > 0, "拖拽要推进偏移");
        draw_at(120, 30, &view, &mut ui);
        assert!(ui.scroll[BOX_NODES] > 0, "拖拽一帧后不许被选中锚点弹回");
    }

    /// 评审实证:身份色按存活列表下标分配,前面一台掉线、后面全体换色。
    /// 修后按全表声明序取色,任何存活变化都不换色
    #[test]
    fn band_colors_follow_declaration_order_across_liveness() {
        crate::theme::init();
        let mut view = mk_view(6, 0); // node2/node5 失败,存活 = 0/1/3/4
        let (_, _, c_all) = stack_bands(&view, &[0], &[]).expect("4 台存活可堆叠");
        view.samples
            .insert("node0".into(), model::failed("node0", "down".into()));
        let (_, _, c_after) = stack_bands(&view, &[0], &[]).expect("仍有 3 台存活");
        assert_eq!(c_after["node1"], c_all["node1"], "node1 不许换色");
        assert_eq!(c_after["node3"], c_all["node3"], "node3 不许换色");
    }

    /// ³alerts 的滚动钳制(一行一告警)与两行选中浮层的 follow 不同
    #[test]
    fn alert_follow_anchors_one_line_selections() {
        assert_eq!(
            alert_follow(0, Some(2), 3, 2),
            1,
            "选最后一行:露出 1/2 两行"
        );
        assert_eq!(alert_follow(0, Some(0), 3, 2), 0);
        assert_eq!(alert_follow(0, None, 3, 2), 0);
        assert_eq!(alert_follow(5, None, 3, 2), 1, "无选中只夹界");
        assert_eq!(alert_follow(4, Some(4), 8, 2), 4);
        assert_eq!(alert_follow(0, Some(0), 0, 2), 0);
    }

    /// 第三轮评审:告警解除把详情弹窗自动关掉之后,上一帧的命中矩形
    /// 必须作废——残留的 popup_rect 会让 on_mouse 把那片屏幕继续当弹窗
    /// (点里面没反应、滚轮被吞,直到一次多余的框外点击)
    #[test]
    fn alert_detail_autoclose_invalidates_the_popup_rect() {
        crate::theme::init();
        let view = mk_view(6, 3);
        let mut ui = UiState::new();
        ui.focus = BOX_ALERTS;
        draw_at(120, 30, &view, &mut ui);
        ui.alert_detail = Some(view.alerts[0].key.clone());
        draw_at(120, 30, &view, &mut ui);
        assert!(ui.popup_rect.is_some(), "弹窗开着时 rect 已记录");
        // 告警全解除:弹窗自动关,rect 必须同帧作废
        let v2 = mk_view(6, 0);
        draw_at(120, 30, &v2, &mut ui);
        assert!(ui.alert_detail.is_none(), "弹窗自动关闭");
        assert!(ui.popup_rect.is_none(), "自动关闭必须清掉命中矩形");
        // 随后的滚轮/点击恢复正常语义(不再被旧矩形吞掉)
        let nd = ui.boxes[BOX_NODES].unwrap();
        ui.sel_target = "node0".into();
        on_mouse(&mut ui, &v2, &wheel(nd.right() - 3, nd.y + 3, false));
        assert_eq!(ui.sel_target, "node3", "滚轮照常移动选中");
    }

    /// 第三轮评审:两行选中浮层在场时,滚动条翻页/拖拽也必须能到最底
    /// (浮层多占一行预算,视口允许多滚一格;旧行为到底差一行且翻页
    /// 写入下一帧被弹回)
    #[test]
    fn scrollbar_reaches_the_bottom_while_the_overlay_is_up() {
        crate::theme::init();
        let view = mk_view(40, 0);
        let mut ui = UiState::new();
        draw_at(120, 30, &view, &mut ui);
        let nd = ui.boxes[BOX_NODES].unwrap();
        let cap = rows_capacity(nd.height);
        assert!(cap < 40, "前提:40 行的表在 120x30 里必然溢出(cap={cap})");
        // 盒内画出的最大节点号
        let max_seen = |rows: &[String], nd: Rect| -> usize {
            let mut m = 0usize;
            for yy in (nd.y + 1)..nd.bottom() {
                let after: String = rows[yy as usize]
                    .chars()
                    .skip((nd.x + 1) as usize)
                    .take(6)
                    .collect();
                if let Ok(i) = after.trim_start_matches("node").parse::<usize>() {
                    m = m.max(i);
                }
            }
            m
        };
        // 滑块拖到底:最后一行必须可见
        let (_, off, visible, bar) = nodes_geom(&ui, &view, nd);
        let bar = bar.expect("40 行必有滚动条");
        let thumb0 = crate::ui::scrollbar_thumb_row(bar, 40, off, visible);
        on_mouse(
            &mut ui,
            &view,
            &mouse_kind(
                crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
                bar.x,
                thumb0,
            ),
        );
        on_mouse(
            &mut ui,
            &view,
            &mouse_kind(
                crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
                bar.x,
                bar.bottom() - 2,
            ),
        );
        let rows = draw_at(120, 30, &view, &mut ui);
        assert_eq!(
            max_seen(&rows, nd),
            39,
            "拖到底最后一行必须可见(浮层只许多占的那一行)"
        );
        // 下箭头翻页到底:偏移在下一帧必须站得住(不再被钳回差一行)
        let (_, _, visible2, bar2) = nodes_geom(&ui, &view, nd);
        let _ = (visible2, bar2);
        on_mouse(&mut ui, &view, &mouse_down(bar.x, bar.bottom() - 1));
        draw_at(120, 30, &view, &mut ui);
        let rows = draw_at(120, 30, &view, &mut ui);
        assert_eq!(max_seen(&rows, nd), 39, "翻页到底最后一行必须可见");
        assert!(
            ui.scroll[BOX_NODES] >= 40usize.saturating_sub(cap),
            "到底的偏移必须站得住(scroll={})",
            ui.scroll[BOX_NODES]
        );
    }

    /// 第三轮评审:³alerts 没有溢出(无滚动条)时,最右内容列不许是
    /// 点击死区——那一列只属于真画出来的滚动条
    #[test]
    fn alerts_rightmost_column_is_clickable_without_a_scrollbar() {
        crate::theme::init();
        let view = mk_view(6, 2);
        let mut ui = UiState::new();
        ui.focus = BOX_FLEET;
        draw_at(120, 30, &view, &mut ui);
        let al = ui.boxes[BOX_ALERTS].unwrap();
        let inner_y = al.y + 1;
        let cx = al.right() - 2; // inner.right()-1
        on_mouse(&mut ui, &view, &mouse_down(cx, inner_y));
        assert_eq!(
            ui.sel_alert.as_deref(),
            Some("alert node-down@node0"),
            "无滚动条时最右内容列照常命中"
        );
    }
}
