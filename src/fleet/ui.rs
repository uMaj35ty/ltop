//! fleet TUI 渲染层(自包含,不碰主 TUI 的 ui/mod.rs)。
//!
//! 画面语法是"节点为行"的表 + Σ 速率阻尼峰值走线,与六盒布局无关;
//! 复用的只有 palette 语义色、fmt_human、sanitize_text。所有会落屏的
//! 远端字符串(主机名/进程名/错误行)都先 sanitize;选中态用 hi/accent
//! 派生(ui/mod.rs 的 selection 助手是私有的,不为此打开它)。

use std::collections::HashMap;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::symbols;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Row, Sparkline, Table, Widget};
use ratatui::Frame;

use super::model::NodeSample;
use crate::snapshot::Snapshot;

/// UI 侧交互状态(选中/弹窗/阻尼峰值/排序),事件循环持有。
/// 选中锚定 target 字符串而非下标:排序重排后选中跟着节点走,不跳行。
pub struct UiState {
    /// 当前选中节点(空串 = 尚未初始化,首帧取展示序第一个)
    pub sel_target: String,
    pub help: bool,
    /// 活跃告警列表弹窗(a 键)
    pub alerts_popup: bool,
    /// 打开的详情弹窗(节点 target;None=关闭)
    pub detail: Option<String>,
    pub detail_scroll: u16,
    pub sort: SortMode,
    pub paused: bool,
    /// Σrx/Σtx 阻尼峰值(只在轮次推进时更新,见 update_peaks)
    pub peak: (f64, f64),
    last_round: u64,
}

impl UiState {
    pub fn new() -> Self {
        UiState {
            sel_target: String::new(),
            help: false,
            alerts_popup: false,
            detail: None,
            detail_scroll: 0,
            sort: SortMode::Cfg,
            paused: false,
            peak: (1.0, 1.0),
            last_round: 0,
        }
    }

    /// 轮次推进才更新阻尼峰值:瞬时跟涨、×0.97/轮缓落(0.2.8 教训:
    /// 取窗口 max 会尖峰压扁全窗,这里跟涨即时、衰减按轮不按帧)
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
    /// 详情弹窗正打开的那个节点的最近一次成功快照
    pub raws: HashMap<String, Snapshot>,
    pub round: u64,
    pub sum_hist: Vec<(f64, f64)>,
    /// 当前活跃告警(键+规则原文)
    pub alerts: Vec<(String, String)>,
}

/// 阻尼峰值(纯函数;1.0 下限防零除)
pub fn damp(old: f64, new: f64) -> f64 {
    if new > old {
        new
    } else {
        (old * 0.97).max(1.0)
    }
}

/// Σ 走线数据(纯函数):只取最近 `width` 个样本按峰值归一。
/// Sparkline 只渲染数据的前 width 个点,240 轮全量喂进去会把最新
/// 样本截在屏外(120 列终端缺最新 144 轮 ≈ 12 分钟)。
pub fn spark_bars(hist: &[(f64, f64)], idx: usize, peak: f64, width: usize) -> Vec<u64> {
    let start = hist.len().saturating_sub(width);
    hist[start..]
        .iter()
        .map(|s| {
            let v = if idx == 0 { s.0 } else { s.1 };
            ((v / peak.max(1.0)) * 100.0).clamp(0.0, 100.0) as u64
        })
        .collect()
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

    pub fn label(self, zh: bool) -> &'static str {
        let _ = zh;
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
    let key = |_t: &str, s: &NodeSample| match mode {
        SortMode::Cfg => 0.0f64,
        SortMode::Rx => s.rx,
        SortMode::Tx => s.tx,
        SortMode::Procs => s.procs as f64,
        SortMode::Conns => s.conns as f64,
    };
    let mut v: Vec<String> = order.to_vec();
    if mode != SortMode::Cfg {
        v.sort_by(|a, b| {
            let va = samples.get(a).map(|s| key(a, s)).unwrap_or(0.0);
            let vb = samples.get(b).map(|s| key(b, s)).unwrap_or(0.0);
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

/// 头行文本(纯函数)
pub fn header_text(nodes: usize, up: usize, round: u64, zh: bool) -> String {
    if zh {
        format!(" fleet — {nodes} 节点 · {up} 在线 · 第 {round} 轮 ")
    } else {
        format!(" fleet — {nodes} nodes · {up} up · round {round} ")
    }
}

/// 尾行键位提示(纯函数;带当前排序与暂停态)
pub fn footer_text(zh: bool, sort: SortMode, paused: bool) -> String {
    let pause = if paused {
        crate::pick_s(zh, "[p] resume", "[p] 恢复")
    } else {
        crate::pick_s(zh, "[p] pause", "[p] 暂停")
    };
    let sort_label = sort.label(zh);
    if zh {
        format!(
            " [↑↓] 选择 · [enter] 详情 · [s] 排序:{sort_label} · {pause} · [r] 刷新 · [c] 复制 kill 命令 · [a] 告警 · [h] 帮助 · [q] 退出 "
        )
    } else {
        format!(
            " [↑↓] select · [enter] detail · [s] sort:{sort_label} · {pause} · [r] refresh · [c] copy kill cmd · [a] alerts · [h] help · [q] quit "
        )
    }
}

/// 帮助弹窗行(纯函数,双语)
pub fn help_lines(zh: bool) -> Vec<String> {
    if zh {
        vec![
            "ltop fleet — SSH 多机聚合".into(),
            "".into(),
            "↑/↓        选择节点".into(),
            "enter      单节点详情(来自最近一次成功快照)".into(),
            "s          排序循环:声明序 → rx → tx → procs → conns".into(),
            "p          暂停/恢复后台轮询".into(),
            "r          立即拉一轮".into(),
            "c          复制 `ssh <节点> 'kill <最活跃进程 pid>'`(OSC52)".into(),
            "a          活跃告警列表".into(),
            "esc        关闭弹窗".into(),
            "h / ?      本帮助".into(),
            "q / ctrl+c 退出".into(),
            "".into(),
            "节点表来自 ~/.config/ltop/fleet.conf 或 --host;".into(),
            "配置新节点: ltop fleet setup <目标>".into(),
            "失败行数字置空,⚠ + 一句话给原因;enter 详情仍看".into(),
            "得到上一轮成功快照".into(),
            "net procs = 本轮采样窗内有网络 I/O 的进程数(非总数)".into(),
            "命令只是复制到剪贴板,由你检查后执行;ltop 永不远程执行".into(),
            "".into(),
            "告警: fleet.conf 里 `alert node rx > 50M` 等规则触发时推".into(),
            "系统通知;头行 ⚠ N 为当前活跃告警数,a 键看明细".into(),
        ]
    } else {
        vec![
            "ltop fleet — SSH multi-node aggregation".into(),
            "".into(),
            "↑/↓        select node".into(),
            "enter      node detail (from the last good snapshot)".into(),
            "s          cycle sort: config → rx → tx → procs → conns".into(),
            "p          pause/resume background polling".into(),
            "r          pull one round now".into(),
            "c          copy `ssh <node> 'kill <top-proc pid>'` (OSC52)".into(),
            "a          list active alerts".into(),
            "esc        close popup".into(),
            "h / ?      this help".into(),
            "q / ctrl+c quit".into(),
            "".into(),
            "Nodes come from ~/.config/ltop/fleet.conf or --host;".into(),
            "set up a node: ltop fleet setup <target>".into(),
            "A failed row blanks the numbers and explains itself (⚠ +".into(),
            "reason); enter still shows the last good snapshot.".into(),
            "net procs = processes with network I/O in this round's".into(),
            "sampling window (not the total process count).".into(),
            "".into(),
            "Alerts: rules like `alert node rx > 50M` in fleet.conf push".into(),
            "system notifications; header ⚠ N counts them, `a` lists them.".into(),
        ]
    }
}

/// 活跃告警弹窗行(纯函数;alerts = (规则@target, 规则原文))
pub fn alerts_lines(alerts: &[(String, String)], zh: bool) -> Vec<String> {
    if alerts.is_empty() {
        return vec![crate::pick_s(
            zh,
            "no active alerts — rules from fleet.conf fire here",
            "没有活跃告警——fleet.conf 里的规则触发后显示在这里",
        )];
    }
    let mut v = vec![crate::pick_s(
        zh,
        &format!("active alerts: {}", alerts.len()),
        &format!("活跃告警:{}", alerts.len()),
    )];
    for (k, _) in alerts {
        // 键 = "{规则}@{target}",规则永不含 @:取第一个 @ 的后段才是
        // 完整 target(rsplit 会把 user@host 这类 target 砍半)
        let (rule, target) = k.split_once('@').unwrap_or((k.as_str(), ""));
        v.push(format!(
            "⚠ {} — {}",
            crate::sanitize_text(rule),
            crate::sanitize_text(target)
        ));
    }
    v
}

/// 单节点详情行(纯函数,全部 sanitize;无 raw 时给空态提示)
pub fn detail_lines(target: &str, snap: Option<&Snapshot>, zh: bool) -> Vec<String> {
    let Some(s) = snap else {
        return vec![crate::pick_s(
            zh,
            "no successful round yet — waiting for the first good snapshot",
            "还没有成功轮次 — 等待第一份快照",
        )];
    };
    let mut v = Vec::new();
    v.push(format!(
        "node      {} ({})",
        crate::sanitize_text(&s.meta.hostname),
        crate::sanitize_text(target)
    ));
    v.push(format!(
        "system    {} · {} · ltop {} · udp_helper {}",
        crate::sanitize_text(&s.meta.os),
        crate::sanitize_text(&s.meta.arch),
        crate::sanitize_text(&s.meta.version),
        if s.meta.udp_helper { "on" } else { "off" },
    ));
    let sel = crate::sanitize_text(&s.net.selected);
    for (i, iface) in s.net.interfaces.iter().enumerate() {
        let name = crate::sanitize_text(&iface.name);
        let tag = if iface.name == sel { " ←" } else { "" };
        if i == 0 {
            v.push(format!(
                "net       {name}  rx {}  tx {}{tag}",
                crate::fmt_human(iface.rx_bps),
                crate::fmt_human(iface.tx_bps),
            ));
        } else {
            v.push(format!(
                "          {name}  rx {}  tx {}{tag}",
                crate::fmt_human(iface.rx_bps),
                crate::fmt_human(iface.tx_bps),
            ));
        }
    }
    v.push(format!(
        "lan       {} subnets · {} gateways · {} neighbours",
        s.lan.subnets.len(),
        s.lan.gateways.len(),
        s.lan.neighbours.len(),
    ));
    v.push(format!(
        "disk      session read {} · write {} · {} devices",
        crate::fmt_human(s.disk.session_read as f64),
        crate::fmt_human(s.disk.session_write as f64),
        s.disk.devices.len(),
    ));
    v.push(format!("conns     {} tracked", s.conns.len()));
    // top 5 进程按 net_bps 收发合计
    let mut procs: Vec<(&String, f64)> = s
        .procs
        .iter()
        .map(|p| (&p.name, p.net_bps_recv + p.net_bps_sent))
        .collect();
    procs.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (i, (name, vbps)) in procs.iter().take(5).enumerate() {
        let head = if i == 0 { "top procs " } else { "          " };
        v.push(format!(
            "{head}{}  {}/s",
            crate::sanitize_text(name),
            crate::fmt_human(*vbps)
        ));
    }
    v
}

/// 弹窗居中矩形
fn popup_rect(area: Rect, pct_x: u16, pct_y: u16) -> Rect {
    let v = Layout::vertical([
        Constraint::Percentage((100 - pct_y) / 2),
        Constraint::Percentage(pct_y),
        Constraint::Percentage((100 - pct_y) / 2),
    ])
    .split(area);
    let h = Layout::horizontal([
        Constraint::Percentage((100 - pct_x) / 2),
        Constraint::Percentage(pct_x),
        Constraint::Percentage((100 - pct_x) / 2),
    ])
    .split(v[1]);
    h[1]
}

/// 表的一行单元格(纯函数,测试钉住 sanitize/错误行布局/选中态)
/// 返回 (单元格文本, dim 样式)
pub fn row_cells(r: &NodeSample, selected: bool, zh: bool) -> (Vec<String>, bool) {
    let _ = zh;
    match &r.error {
        Some(_) => (
            vec![
                r.target.clone(),
                "⚠".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                r.error.clone().unwrap_or_default(),
            ],
            true,
        ),
        None => {
            let tn = r
                .top
                .as_ref()
                .map(|t| crate::sanitize_text(&t.name))
                .unwrap_or_else(|| "-".into());
            let host = crate::sanitize_text(&r.hostname);
            (
                vec![
                    if selected {
                        format!("❯ {host}")
                    } else {
                        host
                    },
                    crate::fmt_human(r.rx),
                    crate::fmt_human(r.tx),
                    r.procs.to_string(),
                    r.conns.to_string(),
                    r.latency_ms
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "-".into()),
                    tn,
                ],
                false,
            )
        }
    }
}

/// 首轮前的占位行(纯函数):节点已在表上但还没有任何样本,
/// 与 CLI 形态的 `…` 一致,启动即见全部节点
pub fn pending_cells(target: &str, selected: bool) -> (Vec<String>, bool) {
    let name = crate::sanitize_text(target);
    (
        vec![
            if selected {
                format!("❯ {name}")
            } else {
                name
            },
            "…".into(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ],
        true,
    )
}

/// 把 rect 夹进 `bounds`(纯函数):极小终端下硬编码几何会伸出
/// buffer,ratatui 的 Buffer 索引越界直接 panic——每段渲染前先裁
fn clip_to(bounds: Rect, r: Rect) -> Rect {
    let right = r.x.saturating_add(r.width).min(bounds.right());
    let bottom = r.y.saturating_add(r.height).min(bounds.bottom());
    let x = r.x.max(bounds.x).min(right);
    let y = r.y.max(bounds.y).min(bottom);
    Rect {
        x,
        y,
        width: right.saturating_sub(x),
        height: bottom.saturating_sub(y),
    }
}

/// 每帧绘制。调用方已持主题(palette 全局)。
pub fn draw(f: &mut Frame, view: &UiView, ui: &mut UiState, zh: bool) {
    let area = f.area();
    let pal = crate::theme::palette();
    let text = Style::new().fg(pal.text);
    let dim = crate::theme::dim();
    let title_st = Style::new().fg(pal.title).add_modifier(Modifier::BOLD);
    let accent_st = Style::new().fg(pal.accent).add_modifier(Modifier::BOLD);
    let hi_st = Style::new().fg(pal.hi);

    let up = view
        .order
        .iter()
        .filter(|t| {
            view.samples
                .get(*t)
                .map(|s| s.error.is_none())
                .unwrap_or(false)
        })
        .count();

    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .split(area);

    // 头行(+活跃告警计数,红)
    let mut header_spans = vec![Span::styled(
        header_text(view.order.len(), up, view.round, zh),
        title_st,
    )];
    if !view.alerts.is_empty() {
        header_spans.push(Span::styled(
            format!(" ⚠ {} ", view.alerts.len()),
            Style::new().fg(pal.alert.0[2]).add_modifier(Modifier::BOLD),
        ));
    }
    Paragraph::new(Line::from(header_spans)).render(chunks[0], f.buffer_mut());

    // Σ 两行走线:label + sparkline + 当前值;峰值归一到 0..=100。
    // 三段 rect 都是硬编码几何,窄终端下会越界(ratatui Buffer 索引
    // 直接 panic),逐段裁进所在行
    ui.update_peaks(
        view.round,
        view.sum_hist.last().map(|s| s.0).unwrap_or(0.0),
        view.sum_hist.last().map(|s| s.1).unwrap_or(0.0),
    );
    let spark_w = (chunks[1].width.saturating_sub(24)).max(8) as usize;
    for (row, idx, grad) in [(1usize, 0usize, pal.download.0[0]), (2, 1, pal.upload.0[2])] {
        let (label, cur) = if idx == 0 {
            ("Σ rx ", view.sum_hist.last().map(|s| s.0).unwrap_or(0.0))
        } else {
            ("Σ tx ", view.sum_hist.last().map(|s| s.1).unwrap_or(0.0))
        };
        let peak = if idx == 0 { ui.peak.0 } else { ui.peak.1 };
        let bars = spark_bars(&view.sum_hist, idx, peak, spark_w);
        let row_r = chunks[row];
        Paragraph::new(Line::from(Span::styled(label.to_string(), dim))).render(
            clip_to(
                row_r,
                Rect {
                    x: row_r.x,
                    y: row_r.y,
                    width: 5,
                    height: 1,
                },
            ),
            f.buffer_mut(),
        );
        // sparkline 画在中段:用内嵌 rect
        let inner = clip_to(
            row_r,
            Rect {
                x: row_r.x + 5,
                y: row_r.y,
                width: spark_w as u16,
                height: 1,
            },
        );
        Sparkline::default()
            .data(&bars)
            .style(Style::new().fg(grad))
            .render(inner, f.buffer_mut());
        let val_x = inner.x + inner.width + 1;
        let val = Span::styled(
            format!("{}/s", crate::fmt_human(cur)),
            if idx == 0 { accent_st } else { hi_st },
        );
        Paragraph::new(Line::from(val)).render(
            clip_to(
                row_r,
                Rect {
                    x: val_x,
                    y: row_r.y,
                    width: row_r.width.saturating_sub((val_x - row_r.x) + 1),
                    height: 1,
                },
            ),
            f.buffer_mut(),
        );
    }

    // 表(展示序 = 排序模式作用后的序;选中按 target 锚定)
    let displayed = sorted_order(&view.order, &view.samples, ui.sort);
    if ui.sel_target.is_empty() {
        if let Some(first) = displayed.first() {
            ui.sel_target = first.clone();
        }
    }
    let header_cells = ["node", "rx", "tx", "net procs", "conns", "ms", "top talker"]
        .iter()
        .map(|h| Span::styled((*h).to_string(), dim))
        .collect::<Vec<_>>();
    let widths = [
        Constraint::Min(12),
        Constraint::Length(9),
        Constraint::Length(9),
        Constraint::Length(10),
        Constraint::Length(6),
        Constraint::Length(6),
        Constraint::Min(8),
    ];
    let mut rows: Vec<Row> = Vec::new();
    for target in &displayed {
        // 首轮前的节点也占一行(省略号占位):启动即见全部节点,
        // 与 CLI 形态的 `…` 一致
        let Some(s) = view.samples.get(target) else {
            let sel = *target == ui.sel_target;
            let (cells, _) = pending_cells(target, sel);
            rows.push(Row::new(cells.into_iter().map(|c| Span::styled(c, dim))));
            continue;
        };
        let sel = *target == ui.sel_target;
        let (cells, is_dim) = row_cells(s, sel, zh);
        let style = if is_dim {
            dim
        } else if sel {
            accent_st
        } else {
            text
        };
        rows.push(Row::new(cells.into_iter().map(|c| Span::styled(c, style))));
    }
    let table = Table::new(rows, widths)
        .header(Row::new(header_cells))
        .block(Block::default().borders(Borders::TOP));
    table.render(chunks[3], f.buffer_mut());

    // 尾行
    Paragraph::new(Line::from(Span::styled(
        footer_text(zh, ui.sort, ui.paused),
        dim,
    )))
    .render(chunks[4], f.buffer_mut());

    // 弹窗(帮助 / 详情)
    if ui.help {
        let rect = popup_rect(area, 60, 60);
        let lines: Vec<Line> = help_lines(zh)
            .into_iter()
            .map(|l| Line::from(Span::styled(l, text)))
            .collect();
        Clear.render(rect, f.buffer_mut());
        Paragraph::new(lines)
            .block(popup_block(&crate::pick_s(zh, "help", "帮助")))
            .render(rect, f.buffer_mut());
    } else if let Some(target) = &ui.detail {
        let rect = popup_rect(area, 70, 70);
        let lines: Vec<Line> = detail_lines(target, view.raws.get(target), zh)
            .into_iter()
            .map(|l| Line::from(Span::styled(l, text)))
            .collect();
        let title = view
            .raws
            .get(target)
            .map(|s| crate::sanitize_text(&s.meta.hostname))
            .unwrap_or_else(|| crate::sanitize_text(target));
        Clear.render(rect, f.buffer_mut());
        Paragraph::new(lines)
            .scroll((ui.detail_scroll, 0))
            .block(popup_block(&title))
            .render(rect, f.buffer_mut());
    }
    // 告警列表画在最上层(可与帮助/详情叠加)
    if ui.alerts_popup {
        let rect = popup_rect(area, 60, 60);
        let lines: Vec<Line> = alerts_lines(&view.alerts, zh)
            .into_iter()
            .map(|l| Line::from(Span::styled(l, text)))
            .collect();
        Clear.render(rect, f.buffer_mut());
        Paragraph::new(lines)
            .block(popup_block(&crate::pick_s(zh, "alerts", "告警")))
            .render(rect, f.buffer_mut());
    }
}

fn popup_block(title: &str) -> Block<'static> {
    let pal = crate::theme::palette();
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::new().fg(pal.dim))
        .border_set(symbols::border::ROUNDED)
        .title(Span::styled(
            format!(" {title} "),
            Style::new().fg(pal.title).add_modifier(Modifier::BOLD),
        ))
        .style(Style::new().bg(pal.bg.unwrap_or(ratatui::style::Color::Reset)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::*;

    fn snap_with_host(host: &str, proc_name: &str) -> Snapshot {
        let mut s = super::super::model::fixture::snap(host, 100.0, 50.0);
        if let Some(p) = s.procs.first_mut() {
            p.name = proc_name.to_string();
        }
        s
    }

    #[test]
    fn damp_rises_instantly_decays_slowly() {
        let mut p = 10.0;
        p = damp(p, 100.0);
        assert_eq!(p, 100.0, "尖峰立即跟涨");
        for _ in 0..10 {
            p = damp(p, 0.0);
        }
        assert!(p < 100.0 && p > 60.0, "×0.97/轮缓落,10 轮 ≈ 74: {p}");
        let z = damp(0.0, 0.0);
        assert!(z >= 1.0, "下限防零除: {z}");
    }

    #[test]
    fn header_and_footer_bilingual() {
        assert_eq!(
            header_text(3, 2, 7, false),
            " fleet — 3 nodes · 2 up · round 7 "
        );
        assert!(header_text(3, 2, 7, true).contains("3 节点"));
        assert!(footer_text(true, SortMode::Cfg, false).contains("退出"));
        assert!(footer_text(false, SortMode::Cfg, false).contains("quit"));
    }

    #[test]
    fn row_cells_sanitizes_and_shapes_error_rows() {
        let mut s = snap_with_host("\x1b]0;evil\x07node", "\x1b[31msneaky\x1b[0m");
        if let Some(p) = s.procs.first_mut() {
            p.name = "\x1b[31msneaky\x1b[0m".into();
        }
        let n = super::super::model::aggregate("t", &s, 5);
        let (cells, dim) = row_cells(&n, false, false);
        assert!(!dim);
        let joined = cells.join(" ");
        assert!(!joined.contains('\x1b'), "控制符必须剥除: {joined:?}");
        assert!(cells[0].contains("evilnode"));

        let bad = super::super::model::failed("nas", "pull timed out".into());
        let (cells, dim) = row_cells(&bad, false, false);
        assert!(dim, "错误行走 dim");
        assert_eq!(cells[1], "⚠");
        assert_eq!(cells[6], "pull timed out", "错误话术落在 top talker 列");

        let (cells, _) = row_cells(&n, true, false);
        assert!(cells[0].starts_with("❯ "), "选中行加标记");
    }

    #[test]
    fn detail_lines_show_snapshot_facts_sanitized() {
        let mut s = snap_with_host("air", "chrome");
        s.meta.os = "\x1bmacos".into();
        let lines = detail_lines("192.168.1.2", Some(&s), false);
        let all = lines.join("\n");
        assert!(!all.contains('\x1b'));
        assert!(all.contains("air"));
        assert!(all.contains("192.168.1.2"));
        assert!(all.contains("chrome"));
        assert!(all.contains("subnets"));
        assert!(all.contains("session read"));

        let empty = detail_lines("nas", None, true);
        assert!(empty[0].contains("成功轮次") || empty[0].contains("waiting"));
    }

    #[test]
    fn help_lines_cover_keys() {
        for zh in [true, false] {
            let l = help_lines(zh);
            let all = l.join("\n");
            assert!(all.contains('q'));
            assert!(all.contains("fleet setup"));
            assert!(all.contains('a'), "a 键(告警列表)要写进帮助");
        }
    }

    #[test]
    fn alerts_lines_list_rule_and_target() {
        let empty = alerts_lines(&[], true);
        assert_eq!(empty.len(), 1, "空态给一行提示");
        let alerts = vec![(
            "alert node-down@fedora".to_string(),
            "alert node-down".to_string(),
        )];
        let lines = alerts_lines(&alerts, false);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].contains("alert node-down"), "规则原文: {lines:?}");
        assert!(
            lines[1].ends_with("— fedora"),
            "目标是键的后半段: {lines:?}"
        );
        // 远端可控的 target 也要过 sanitize
        let evil = vec![("x@".to_string(), String::new())];
        let lines = alerts_lines(&evil, false);
        assert!(!lines[1].contains('\x1b'));
    }

    #[test]
    fn pending_cells_show_ellipsis_and_selection() {
        let (cells, dim) = pending_cells("nas", false);
        assert!(dim);
        assert_eq!(cells[0], "nas");
        assert_eq!(cells[1], "…");
        let (cells, _) = pending_cells("nas", true);
        assert!(cells[0].starts_with("❯ "));
        // target 过 sanitize(纵深防御)
        let (cells, _) = pending_cells("\x1bhost", false);
        assert!(!cells[0].contains('\x1b'));
    }

    #[test]
    fn footer_carries_alerts_key() {
        assert!(footer_text(false, SortMode::Cfg, false).contains("[a] alerts"));
        assert!(footer_text(true, SortMode::Cfg, false).contains("[a] 告警"));
    }

    #[test]
    fn clip_to_bounds_math() {
        let bounds = Rect::new(0, 0, 10, 1);
        let r = clip_to(bounds, Rect::new(8, 0, 5, 1));
        assert_eq!(r, Rect::new(8, 0, 2, 1), "右侧裁进界内");
        let r = clip_to(bounds, Rect::new(20, 0, 5, 1));
        assert_eq!(r.width, 0, "完全出界 → 空 rect");
        let r = clip_to(Rect::new(5, 0, 5, 1), Rect::new(0, 0, 3, 1));
        assert_eq!(r.width, 0, "在界左侧之外 → 空 rect");
        let r = clip_to(bounds, Rect::new(2, 0, 5, 1));
        assert_eq!(r, Rect::new(2, 0, 5, 1), "界内原样保留");
    }

    /// 极小终端不许 panic(实测宽 ≤5 列必炸):裸表 + 三个弹窗
    /// 状态全组合,宽 1..=60 × 高 1..=15 逐格扫
    #[test]
    fn draw_survives_tiny_terminals() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let snap = super::super::model::fixture::snap("host-a", 10.0, 5.0);
        let s = super::super::model::aggregate("a", &snap, 7);
        let mut samples = HashMap::new();
        samples.insert("a".to_string(), s.clone());
        let v = UiView {
            order: vec!["a".to_string()],
            samples,
            raws: HashMap::new(),
            round: 1,
            sum_hist: vec![(10.0, 5.0)],
            alerts: vec![("r@a".to_string(), "r".to_string())],
        };
        for w in 1..=60u16 {
            for h in 1..=15u16 {
                for (help, popup, detail) in [
                    (false, false, None),
                    (true, false, None),
                    (false, true, None),
                    (false, false, Some("a".to_string())),
                ] {
                    let mut ui = UiState::new();
                    ui.help = help;
                    ui.alerts_popup = popup;
                    ui.detail = detail.clone();
                    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                    let _ = term.draw(|f| draw(f, &v, &mut ui, false)).unwrap();
                }
            }
        }
    }

    #[test]
    fn popup_rect_stays_inside() {
        let area = Rect::new(0, 0, 100, 40);
        let r = popup_rect(area, 70, 70);
        assert!(r.x > 0 && r.width < area.width);
        assert!(r.y > 0 && r.height < area.height);
        assert!(r.right() <= area.right());
    }

    #[test]
    fn spark_bars_carry_the_newest_samples() {
        // 300 轮逐轮涨到峰值:走线只吃最后 width 个,最新样本必须在末端
        let hist: Vec<(f64, f64)> = (0..300).map(|i| (i as f64, 0.0)).collect();
        let bars = spark_bars(&hist, 0, 299.0, 100);
        assert_eq!(bars.len(), 100);
        assert_eq!(bars[99], 100, "最新样本(峰值)必须在窗口末端");
        assert_eq!(
            bars[0],
            ((200.0 / 299.0) * 100.0) as u64,
            "窗口头是第 200 轮"
        );
        // 终端比历史还宽:全量保留,不丢样本
        let bars = spark_bars(&hist, 0, 299.0, 10_000);
        assert_eq!(bars.len(), 300);
        assert_eq!(bars[299], 100);
        // 峰值下限:peak=0(空窗)时归一不炸
        let bars = spark_bars(&[(0.0, 0.0)], 1, 0.0, 8);
        assert_eq!(bars, vec![0]);
    }

    #[test]
    fn ui_state_peaks_advance_only_on_round_change() {
        let mut ui = UiState::new();
        ui.update_peaks(1, 100.0, 50.0);
        assert_eq!(ui.peak, (100.0, 50.0));
        // 同轮重复调用不得继续衰减(每帧绘制不衰减,只按轮)
        ui.update_peaks(1, 100.0, 50.0);
        assert_eq!(ui.peak, (100.0, 50.0));
        ui.update_peaks(2, 10.0, 5.0);
        assert!(ui.peak.0 < 100.0, "新轮次才衰减");
    }

    #[test]
    fn footer_carries_sort_and_pause_state() {
        let f = footer_text(false, SortMode::Rx, false);
        assert!(f.contains("sort:rx") && f.contains("[p] pause"));
        let f2 = footer_text(true, SortMode::Conns, true);
        assert!(f2.contains("排序:conns") && f2.contains("[p] 恢复"));
    }

    #[test]
    fn sort_mode_cycles_and_orders() {
        let mut m = SortMode::Cfg;
        for _ in 0..5 {
            m = m.next();
        }
        assert_eq!(m, SortMode::Cfg, "五档循环回位");

        let order = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let mut samples = HashMap::new();
        for (t, rx, conns) in [("a", 10.0, 5usize), ("b", 90.0, 1), ("c", 50.0, 9)] {
            let mut s = super::super::model::fixture::snap(t, rx, 0.0);
            s.conns.clear();
            for _ in 0..conns {
                s.conns.push(ConnSnapshot {
                    proto: "tcp".into(),
                    local: "1".into(),
                    remote: "2".into(),
                    state: "ESTAB".into(),
                    process: None,
                    pid: None,
                    user: "u".into(),
                    inode: 1,
                    bytes_recv: 0,
                    bytes_sent: 0,
                    bps_recv: 0.0,
                    bps_sent: 0.0,
                });
            }
            samples.insert(t.to_string(), super::super::model::aggregate(t, &s, 1));
        }
        assert_eq!(
            sorted_order(&order, &samples, SortMode::Cfg),
            vec!["a", "b", "c"],
            "cfg 模式保持声明序"
        );
        assert_eq!(
            sorted_order(&order, &samples, SortMode::Rx),
            vec!["b", "c", "a"],
            "rx 降序"
        );
        assert_eq!(
            sorted_order(&order, &samples, SortMode::Conns),
            vec!["c", "a", "b"],
            "conns 降序"
        );
        // 错误样本按 0 沉底
        samples.insert(
            "d".to_string(),
            super::super::model::failed("d", "x".into()),
        );
        let order4 = vec!["a".to_string(), "d".to_string()];
        assert_eq!(
            sorted_order(&order4, &samples, SortMode::Rx)[1],
            "d",
            "错误节点沉底"
        );
    }

    #[test]
    fn kill_cmd_builds_and_requires_pid() {
        assert_eq!(
            kill_cmd("fedora", Some(1234)).as_deref(),
            Some("ssh fedora 'kill 1234'")
        );
        assert_eq!(kill_cmd("fedora", None), None, "无 pid 不给命令");
        // target 过 sanitize(纵深防御;正常来源是用户自己的配置)
        assert!(kill_cmd("\x1bhost", Some(1)).is_some());
    }

    #[test]
    fn selection_moves_within_displayed_order() {
        let mut ui = UiState::new();
        let displayed = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        ui.sel_target = "a".into();
        ui.move_selection(&displayed, 1);
        assert_eq!(ui.sel_target, "b");
        ui.move_selection(&displayed, 1);
        assert_eq!(ui.sel_target, "c");
        ui.move_selection(&displayed, 1);
        assert_eq!(ui.sel_target, "a", "向下环回");
        ui.move_selection(&displayed, -1);
        assert_eq!(ui.sel_target, "c", "向上环回");
        // 选中项不在展示序(如排序后样本缺失)回落第一个
        ui.sel_target = "zz".into();
        ui.move_selection(&displayed, 1);
        assert!(displayed.contains(&ui.sel_target));
        ui.move_selection(&[], 1);
        assert!(ui.sel_target.is_empty(), "空表清空选中");
    }
}
