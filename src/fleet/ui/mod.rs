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
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Block;
use ratatui::Frame;

use super::model::NodeSample;
use crate::config::Config;
use crate::snapshot::Snapshot;
use crate::theme::*;
use crate::ui::{title_line, GraphMode};

mod alerts;
mod chart;
mod chrome;
mod layout;
mod modes;
mod mouse;
mod nodes;

pub(crate) use alerts::*;
pub(crate) use chart::*;
pub(crate) use chrome::*;
pub(crate) use layout::*;
pub(crate) use modes::*;
pub(crate) use mouse::*;
pub(crate) use nodes::*;

/// 三个盒子的下标:数字键 1/2/3 = 显隐,标题左上角的上标同一个数
pub const BOX_FLEET: usize = 0;
pub const BOX_NODES: usize = 1;
pub const BOX_ALERTS: usize = 2;
pub const BOX_COUNT: usize = 3;

/// 轮询间隔档位(秒):fleet 标题的 `-poll 2s+`,- / + 键逐档走
pub const INTERVALS: [u64; 6] = [1, 2, 5, 10, 30, 60];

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
    /// 组网格的拖拽盒下标(None = 单表旧路径的拖拽)
    pub sb_drag_group: Option<usize>,
    /// 组盒的滚动偏移(与 view.groups 等长,draw 每帧同步)
    pub group_scroll: Vec<usize>,
    /// 组盒的一帧矩形与展示序(draw 每帧写入;鼠标命中用)
    pub group_boxes: Vec<GroupPane>,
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
            sb_drag_group: None,
            group_scroll: Vec::new(),
            group_boxes: Vec::new(),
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
/// 组盒的一帧快照(draw 每帧写入;鼠标命中与拖拽的几何事实源)
#[derive(Clone)]
pub struct GroupPane {
    /// 组名(渲染走 title 参数;这个字段给测试断言与将来鼠标提示用)
    #[allow(dead_code)]
    pub name: String,
    pub rect: Rect,
    /// 本盒展示序(组内排序后)
    pub targets: Vec<String>,
    pub off: usize,
}

pub struct UiView {
    pub order: Vec<String>,
    /// 归组(多盒网格与 Σ 组色带的依据;空 = 单表旧路径,每帧从共享态
    /// 原样克隆——节点表不变它就不变)
    pub groups: Vec<crate::fleet::cfg::Grouping>,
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

/// 键盘 ↑↓/翻页的扁平展示序:无组 = 全表排序;有组 = 组序拼接组内
/// 排序(选中跨盒移动的底表;draw 的组网格与它同源,不许两处各排)
pub(crate) fn display_order(view: &UiView, sort: SortMode) -> Vec<String> {
    if view.groups.is_empty() {
        sorted_order(&view.order, &view.samples, sort)
    } else {
        view.groups
            .iter()
            .flat_map(|g| sorted_order(&g.targets, &view.samples, sort))
            .collect()
    }
}

impl UiView {
    /// 共享态拿不到锁时的空视图(画空盒,不崩;测试也用它搭空视图)
    #[cfg(test)]
    pub fn empty() -> Self {
        UiView {
            order: Vec::new(),
            groups: Vec::new(),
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

#[cfg(test)]
mod tests {
    use crate::ui::{disp_w, GRAPH_FLOOR};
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
            groups: Vec::new(),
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

    /// 分组视图:mk_view 打底,再挂两组(web: 前半 / db: 后半)
    fn mk_grouped(n: usize) -> UiView {
        let mut v = mk_view(n, 0);
        let half = n / 2;
        v.groups = vec![
            crate::fleet::cfg::Grouping {
                name: "web".into(),
                targets: (0..half).map(|i| format!("node{i}")).collect(),
            },
            crate::fleet::cfg::Grouping {
                name: "db".into(),
                targets: (half..n).map(|i| format!("node{i}")).collect(),
            },
        ];
        v
    }

    #[test]
    fn group_grid_two_columns_when_wide_one_when_narrow() {
        let view = mk_grouped(4);
        // wide 布局:走线横贯在上,nodes 区吃满整窗宽——160 列下两盒并排
        let mut ui = UiState::new();
        ui.layout = FleetLayout::Wide;
        draw_at(160, 40, &view, &mut ui);
        assert_eq!(ui.group_boxes.len(), 2);
        let (a, b) = (&ui.group_boxes[0].rect, &ui.group_boxes[1].rect);
        assert_eq!(a.y, b.y, "宽窗口两列并排");
        assert!(a.x < b.x);
        // 60 列:不足两盒的最小宽(44×2),退单列纵排
        let mut ui = UiState::new();
        draw_at(60, 30, &view, &mut ui);
        let (a, b) = (&ui.group_boxes[0].rect, &ui.group_boxes[1].rect);
        assert!(a.y < b.y, "窄窗口单列纵排");
    }

    #[test]
    fn group_boxes_carry_group_names_and_split_members() {
        let view = mk_grouped(4);
        let mut ui = UiState::new();
        let screen = draw_at(120, 30, &view, &mut ui);
        assert_eq!(ui.group_boxes[0].name, "web");
        assert_eq!(ui.group_boxes[0].targets, ["node0", "node1"]);
        assert_eq!(ui.group_boxes[1].targets, ["node2", "node3"]);
        let joined = screen.join("\n");
        assert!(joined.contains("web"), "组名上标题");
        assert!(joined.contains("db"));
    }

    #[test]
    fn clicking_the_second_group_box_selects_inside_it() {
        let view = mk_grouped(4);
        let mut ui = UiState::new();
        draw_at(120, 30, &view, &mut ui);
        // 第二盒(node2/3)里的第一行:盒内 y+2(边框+表头)
        let p = &ui.group_boxes[1];
        let (x, y) = (p.rect.x + 2, p.rect.y + 2);
        on_mouse(&mut ui, &view, &mouse_down(x, y));
        assert_eq!(ui.focus, BOX_NODES);
        assert_eq!(ui.sel_target, "node2", "点第二盒选中第二盒的行");
    }

    #[test]
    fn keyboard_selection_crosses_group_boxes() {
        let view = mk_grouped(4);
        let mut ui = UiState::new();
        draw_at(120, 30, &view, &mut ui);
        ui.sel_target = "node1".into();
        let flat = display_order(&view, ui.sort);
        assert_eq!(
            flat,
            ["node0", "node1", "node2", "node3"],
            "组序拼接组内排序"
        );
        ui.move_selection(&flat, 1);
        assert_eq!(ui.sel_target, "node2", "选中跨过盒界");
        draw_at(120, 30, &view, &mut ui);
        // 选中落进第二盒:第一盒滚动不动,第二盒把选中锚在可见区
        assert_eq!(ui.group_scroll[0], 0);
    }

    #[test]
    fn compact_columns_activate_past_twelve_members() {
        let mut view = mk_view(15, 0);
        view.groups = vec![
            crate::fleet::cfg::Grouping {
                name: "big".into(),
                targets: (0..13).map(|i| format!("node{i}")).collect(),
            },
            crate::fleet::cfg::Grouping {
                name: "small".into(),
                targets: (13..15).map(|i| format!("node{i}")).collect(),
            },
        ];
        let mut ui = UiState::new();
        let screen = draw_at(120, 50, &view, &mut ui).join("\n");
        assert!(screen.contains("LOAD"), "13 台的盒切紧凑四列");
        assert!(
            ui.group_boxes
                .iter()
                .any(|p| p.targets.len() > COMPACT_ROWS),
            "大盒进紧凑档、小盒维持全列"
        );
    }

    #[test]
    fn wheel_scrolls_only_the_hovered_group_box() {
        let mut view = mk_grouped(4);
        // 给 node2(node4 太挤)造一个靠后位置:滚轮下滚第二盒时选中
        // 移动只发生在第二盒的成员里
        view.samples.get_mut("node2").unwrap().rx = 5.0;
        let mut ui = UiState::new();
        draw_at(120, 30, &view, &mut ui);
        ui.sel_target = "node2".into();
        let p = &ui.group_boxes[1];
        let (x, y) = (p.rect.x + 2, p.rect.y + 2);
        on_mouse(&mut ui, &view, &wheel(x, y, true));
        assert_eq!(ui.sel_target, "node3", "滚轮只在悬停盒内移动选中,不跨盒");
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
            groups: Vec::new(),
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

    #[test]
    fn group_bands_share_color_inside_a_group() {
        // 两台同组 → 同一段色;resolve 的 other 桶语义由 chart 侧消化
        let mut view = hist_view(|i| 100.0 + i as f64, |i| (1000 + i * 5) as u64, 6, 5);
        view.groups = vec![crate::fleet::cfg::Grouping {
            name: "pair".into(),
            targets: vec!["a".into(), "b".into()],
        }];
        let width = 20;
        let ts: Vec<u64> = view.sum_hist.iter().map(|s| s.2).collect();
        let cuts = gap_cuts(&ts, view.interval);
        let ts_c: Vec<u64> = ts.iter().map(|&t| chart_time_of(&cuts, t)).collect();
        let grid = time_grid(&ts_c, view.interval, width);
        let (_rx, _tx, colors) = stack_bands(&view, &grid, &cuts).unwrap();
        let (ca, cb) = (colors.get("a").unwrap(), colors.get("b").unwrap());
        assert_eq!(ca, cb, "同组同色(组的图例语义)");
        // 组Σ段 = 两成员逐列加总(与单表时代的"其他"段同构)
        let sum = _rx
            .iter()
            .map(|(v, _)| v.iter().sum::<f64>())
            .collect::<Vec<_>>();
        assert!(sum.iter().all(|&x| x > 0.0), "组段有量:组员走线相加");
    }

    #[test]
    fn nine_alive_nodes_fall_back_to_the_sigma_line() {
        // 无归组且 >8 台存活:回落纯 Σ 线(单表时代口径;P5 重构一度
        // 弄丢,评审轮钉死)。8 台正好在线上,不回落
        let mk = |n: usize| {
            let order: Vec<String> = (0..n).map(|i| format!("n{i}")).collect();
            let mut samples = HashMap::new();
            for name in &order {
                samples.insert(
                    name.clone(),
                    model::aggregate(name, &model::fixture::snap("h", 10.0, 5.0), 1),
                );
            }
            UiView {
                order,
                samples,
                ..UiView::empty()
            }
        };
        let width = 20;
        let grid = vec![0u64, 1];
        assert!(
            stack_bands(&mk(9), &grid, &[]).is_none(),
            ">8 台存活必须回落"
        );
        assert!(stack_bands(&mk(8), &grid, &[]).is_some(), "8 台仍在色带档");
        let _ = width;
    }

    #[test]
    fn group_box_scroll_survives_when_selection_lives_elsewhere() {
        // 大盒溢出(20 台 vs 盒内 ~11 行)滚到中部,选中切去小盒:再画
        // 一帧,大盒滚动位必须保住——旧实现每帧清零 group_scroll,非
        // 选中盒永远跳回盒顶(评审轮实指)
        let mut view = mk_view(22, 0);
        view.groups = vec![
            crate::fleet::cfg::Grouping {
                name: "big".into(),
                targets: (0..20).map(|i| format!("node{i}")).collect(),
            },
            crate::fleet::cfg::Grouping {
                name: "small".into(),
                targets: (20..22).map(|i| format!("node{i}")).collect(),
            },
        ];
        let mut ui = UiState::new();
        ui.layout = FleetLayout::Wide;
        draw_at(120, 26, &view, &mut ui);
        assert!(ui.group_scroll[0] == 0);
        // 滚动大盒:滚轮把选中带进大盒并下移,溢出建立
        // 选中直接钉到大盒视口之外(索引 13 > cap ~11):follow 会把
        // 滚动位带到 2+,这是「有滚动位」的确定性建立方式(滚轮要滚
        // 十几格才到,别在测试里数次数)
        ui.sel_target = "node13".into();
        draw_at(120, 26, &view, &mut ui);
        let scrolled = ui.group_scroll[0];
        assert!(scrolled > 0, "视口外的选中要先建立滚动位");
        // 选中切到小盒(点小盒)
        let (qx, qy) = (ui.group_boxes[1].rect.x + 2, ui.group_boxes[1].rect.y + 2);
        on_mouse(&mut ui, &view, &mouse_down(qx, qy));
        draw_at(120, 26, &view, &mut ui);
        assert_eq!(
            ui.group_scroll[0], scrolled,
            "选中去了别盒,本盒滚动位不许被清"
        );
    }

    #[test]
    fn group_bands_merge_overflow_into_dim() {
        // 7 组:前 5 具名取身份色,第 6/7 组合成 dim 段
        let mut view = hist_view(|i| 100.0 + i as f64, |i| (1000 + i * 5) as u64, 6, 5);
        view.groups = (0..7)
            .map(|g| crate::fleet::cfg::Grouping {
                name: format!("g{g}"),
                targets: vec!["a".into(), "b".into()],
            })
            .collect();
        let width = 20;
        let ts: Vec<u64> = view.sum_hist.iter().map(|s| s.2).collect();
        let cuts = gap_cuts(&ts, view.interval);
        let ts_c: Vec<u64> = ts.iter().map(|&t| chart_time_of(&cuts, t)).collect();
        let grid = time_grid(&ts_c, view.interval, width);
        let (rx, _tx, colors) = stack_bands(&view, &grid, &cuts).unwrap();
        assert_eq!(rx.len(), 6, "5 具名 + 1 合并段(7 组 > STACK_MAX_BANDS)");
        let dim = palette().dim;
        assert_eq!(colors.get("a").unwrap(), colors.get("b").unwrap());
        // 第 6 组起全部 dim
        let overflow_color = rx.last().unwrap().1;
        assert_eq!(overflow_color, dim, "溢出组合并段为 dim");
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
            assert_eq!(
                help_notes(zh).len(),
                6,
                "加了 --top/--node 提示,清单要跟着长"
            );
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
