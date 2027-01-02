//! ³disk i/o 与 ⁴disks 盒:走线、盘/卷行、用量条。

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Paragraph, Row, Table};
use ratatui::Frame;

use crate::app::{App, IoGraphMode, BOX_DISKIO, BOX_DISKS};
use crate::collect::disk::{DiskDev, TreeNode};

use super::graph::{braille_bar, braille_graph};
pub use graph::GraphMode;

use super::*;
pub(crate) fn draw_diskio(f: &mut Frame, area: Rect, app: &App, focused: bool) {
    let (tr, tw, ti, sr, sw) = app.disk.totals();
    // r/w rates already live in the READ/WRITE section headers; the title
    // keeps only what is not shown inside
    let rest = vec![
        vec![text_s(format!("{:.0} iop/s", ti))],
        vec![text_s(format!("mode {}", app.io_graph.label()))],
    ];
    let inner = boxed(
        f,
        area,
        title_line(
            BOX_DISKIO + 1,
            "disk i/o",
            'i',
            rest,
            border_disk(),
            focused,
        ),
        border_disk(),
        BOX_DISKIO + 1,
        focused,
    );
    if inner.width < 16 || inner.height < 4 {
        return;
    }
    let (hr, hw) = app.disk.hist();
    let (pr, pw) = app.disk.peaks();
    match app.io_graph {
        IoGraphMode::Both => {
            let g = Layout::vertical([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(inner);
            graph_section(
                f,
                g[0],
                " ▼ READ ",
                download(),
                &hr,
                tr,
                sr,
                app.graph_disk,
                pr,
            );
            graph_section(
                f,
                g[1],
                " ▲ WRITE ",
                upload(),
                &hw,
                tw,
                sw,
                app.graph_disk,
                pw,
            );
        }
        IoGraphMode::Read => graph_section(
            f,
            inner,
            " ▼ READ ",
            download(),
            &hr,
            tr,
            sr,
            app.graph_disk,
            pr,
        ),
        IoGraphMode::Write => graph_section(
            f,
            inner,
            " ▲ WRITE ",
            upload(),
            &hw,
            tw,
            sw,
            app.graph_disk,
            pw,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn graph_section(
    f: &mut Frame,
    area: Rect,
    label: &str,
    grad: Gradient,
    data: &[f64],
    total: f64,
    sum: u64,
    mode: GraphMode,
    peak: f64,
) {
    let g = Layout::vertical([Constraint::Length(1), Constraint::Min(2)]).split(area);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(label, bold(grad.at(0.5))),
            Span::styled(fmt_speed(total), bold(grad.at(0.5))),
            Span::styled("  Σ ", dim()),
            Span::styled(fmt_bytes(sum as f64), text()),
        ])),
        g[0],
    );
    f.render_widget(
        Paragraph::new(braille_graph(
            data,
            g[1].width as usize,
            g[1].height as usize,
            // 阻尼峰值做比例下限:单帧尖峰不压扁整窗波形
            GRAPH_FLOOR.max(peak),
            grad,
            mode,
            1.0,
        )),
        g[1],
    );
}

/// DISKS 行源:物理树(Linux,含未挂载结构行)或挂载卷平铺(mac——
/// build_block_tree 恒空,以及任何真无块设备的机器)。树的空/非空就是
/// 平台分叉,输入/滚动条/布局全部经这一个源头。
pub(crate) enum DiskRows<'a> {
    Tree(Vec<(&'a TreeNode, String)>),
    Vols(Vec<&'a DiskDev>),
}

impl DiskRows<'_> {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Tree(v) => v.len(),
            Self::Vols(v) => v.len(),
        }
    }

    pub(crate) fn rows(&self, app: &App, off: usize) -> Vec<Row<'static>> {
        match self {
            Self::Tree(v) => v
                .iter()
                .skip(off)
                .map(|(node, label)| disk_row(app, node, label.clone()))
                .collect(),
            Self::Vols(v) => v.iter().skip(off).map(|d| vol_row(app, d)).collect(),
        }
    }
}

pub(crate) fn disk_rows(app: &App) -> DiskRows<'_> {
    let mut flat: Vec<(&TreeNode, String)> = Vec::new();
    emit_tree_rows(&app.disk.tree, "", 0, &mut flat);
    if flat.is_empty() {
        DiskRows::Vols(
            app.disk
                .devices
                .iter()
                .filter(|d| !d.mounts.is_empty())
                .collect(),
        )
    } else {
        DiskRows::Tree(flat)
    }
}

pub(crate) fn draw_disks(f: &mut Frame, area: Rect, app: &App, focused: bool) {
    let src = disk_rows(app);
    let flat_len = src.len();
    // 表头之下的可视行数封顶:滚到底后停在完整最后一页,与 LAN/CONNS/PROCS
    // 的 clamped_offset 同语义;draw 与滚动条共用这一个偏移
    let visible = (area.height.saturating_sub(3)).max(1) as usize; // borders + header
    let off = app.scroll[BOX_DISKS].min(flat_len.saturating_sub(visible));
    // 口径 = 挂载卷数,不是数据面大小:mac 上 devices 还含恒零合成层与
    // 模拟器镜像(1 块物理盘能报 32 dev),dev 数会严重虚高;树的物理
    // 全貌照旧全画,标题只报用户语义上的"挂了多少卷"
    let vols = app
        .disk
        .devices
        .iter()
        .filter(|d| !d.mounts.is_empty())
        .count();
    let mut rest = vec![
        vec![text_s(format!("{vols} vol"))],
        vec![text_s(format!(
            "mounts: {}",
            if app.disks_expanded { "all" } else { "first" }
        ))],
    ];
    let sh = scroll_hint(flat_len, off, area);
    if !sh.is_empty() {
        rest.push(vec![text_s(sh)]);
    }
    let inner = boxed(
        f,
        area,
        title_line(BOX_DISKS + 1, "disks", 'd', rest, border_disk(), focused),
        border_disk(),
        BOX_DISKS + 1,
        focused,
    );
    if inner.width < 16 || inner.height < 2 {
        return;
    }

    let rows: Vec<Row> = src.rows(app, off);
    let headers = ["DEV", "USED", "R/S", "W/S"];
    let header = Row::new(headers).style(dim().add_modifier(Modifier::BOLD));
    // the scrollbar column takes the rightmost content column when active;
    // DEV absorbs the remaining slack, the bar and both rates are exact-width
    let bar = scrollbar_col(inner, flat_len, visible);
    let table_w = if bar.is_some() {
        inner.width - 1
    } else {
        inner.width
    };
    let cols = fit_columns(&[0, 21, 9, 9], 0, 10, 40, table_w, 1);
    let table = Table::new(rows, cols).header(header).column_spacing(1);
    f.render_widget(table, inner);
    if let Some(col) = bar {
        draw_scrollbar(f, col, flat_len, off, visible);
    }
}

pub(crate) fn disk_row(app: &App, node: &TreeNode, label: String) -> Row<'static> {
    let dev = app.disk.dev_by_name(&node.name);
    // everything after the device name (pretty alias, mounts) is truncatable
    // tail: it goes into its own span so the dim fstype tail keeps its place
    let mut rest = String::new();
    match dev {
        Some(d) => {
            if let Some(p) = &d.pretty {
                rest.push_str(&format!(" ({p})"));
            }
            mounts_tail(app, d, &mut rest);
        }
        // mapper alias is still useful for unmounted devices (e.g. closed LUKS)
        None => {
            if let Some(p) = &node.pretty {
                rest.push_str(&format!(" ({p})"));
            }
        }
    }
    // usage bars only for rows backed by a filesystem (one per dev);
    // structural nodes (whole disks, carrier partitions) show their size
    let (usage, fstype, rate_r, rate_w) = match dev {
        Some(d) => (
            usage_bar(
                if d.total > 0 {
                    d.used as f64 / d.total as f64
                } else {
                    0.0
                },
                d.used,
            ),
            Some(d.fstype.as_str()),
            fmt_speed(d.rate_r),
            fmt_speed(d.rate_w),
        ),
        None => match node.size {
            Some(sz) => (
                Line::from(Span::styled(fmt_bytes(sz as f64), text())),
                None,
                String::new(),
                String::new(),
            ),
            None => (
                Line::from(Span::styled("", dim())),
                None,
                String::new(),
                String::new(),
            ),
        },
    };
    disk_cells(label, rest, fstype, usage, rate_r, rate_w)
}

/// 挂载卷行(mac 平铺形态):与树行同四列,标签即设备名
pub(crate) fn vol_row(app: &App, d: &DiskDev) -> Row<'static> {
    let mut rest = String::new();
    if let Some(p) = &d.pretty {
        rest.push_str(&format!(" ({p})"));
    }
    mounts_tail(app, d, &mut rest);
    let frac = if d.total > 0 {
        d.used as f64 / d.total as f64
    } else {
        0.0
    };
    disk_cells(
        d.name.clone(),
        rest,
        Some(d.fstype.as_str()),
        usage_bar(frac, d.used),
        fmt_speed(d.rate_r),
        fmt_speed(d.rate_w),
    )
}

/// mounts 展开/折叠尾注(first +N / all),树行与卷行共用
pub(crate) fn mounts_tail(app: &App, d: &DiskDev, rest: &mut String) {
    if let Some(m) = d.mounts.first() {
        if app.disks_expanded {
            rest.push_str(&format!(" {}", d.mounts.join(" ")));
        } else {
            rest.push_str(&format!(" {m}"));
            if d.mounts.len() > 1 {
                rest.push_str(&format!(" +{}", d.mounts.len() - 1));
            }
        }
    }
}

/// 条 + 百分比 + 本卷已用量(APFS 容器内各卷的 total 同为容器容量,
/// 没有区分度;used 才是每卷自己的数字。0B 是真值,照画)
pub(crate) fn usage_bar(frac: f64, used: u64) -> Line<'static> {
    let mut spans = vec![
        braille_bar(frac, 10, palette().used.at(frac as f32)),
        Span::styled(format!(" {:>3.0}%", frac * 100.0), text()),
    ];
    spans.push(Span::styled(format!(" {}", fmt_bytes(used as f64)), dim()));
    Line::from(spans)
}

/// 四列单元格组装(树行/卷行共用)。fs type 是名字后的暗色尾巴:身份
/// 信息,窄终端下先截断的是 pretty/mount 尾,它仍在
pub(crate) fn disk_cells(
    label: String,
    rest: String,
    fstype: Option<&str>,
    usage: Line<'static>,
    rate_r: String,
    rate_w: String,
) -> Row<'static> {
    let mut dev_spans = vec![Span::styled(label, text())];
    if let Some(fs) = fstype.filter(|f| !f.is_empty()) {
        dev_spans.push(Span::styled(format!(" · {fs}"), dim()));
    }
    dev_spans.push(Span::styled(rest, text()));
    Row::new([
        Cell::from(Line::from(dev_spans)),
        Cell::from(usage),
        Cell::from(Span::styled(rate_r, Style::new().fg(download().at(0.5)))),
        Cell::from(Span::styled(rate_w, Style::new().fg(upload().at(0.5)))),
    ])
}
