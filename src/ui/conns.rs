//! ⁵conns 盒:聚合分组树、连接行、连接详情。

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row, Table};
use ratatui::Frame;

use crate::app::{fmt_dur, App, BOX_CONNS};
use crate::collect::conn::{sock_str, Conn, ConnSort};

use super::*;
/// 选中聚合行时的详情:组 Σ/速率 + 成员连接清单(最多 3 条,余者计数)
/// 选中聚合行时的详情:单行组摘要(Σ 与速率小计;子行细节展开后自见)
pub(crate) fn proc_group_detail(name: &str, info: GroupInfo) -> Vec<Line<'static>> {
    let k = dim();
    let line1 = vec![
        Span::styled(format!(" {} ×{} ", name, info.n), bold(accent())),
        Span::styled("  Σ ", k),
        Span::styled(
            format!(
                "{}{} {}{} ",
                '\u{2193}',
                fmt_bytes(info.rx as f64),
                '\u{2191}',
                fmt_bytes(info.tx as f64)
            ),
            text(),
        ),
        Span::styled("rate ", k),
        Span::styled(
            format!(
                "{}{}/s {}{}/s",
                '\u{2193}',
                fmt_speed(info.rr),
                '\u{2191}',
                fmt_speed(info.rs)
            ),
            text(),
        ),
    ];
    vec![Line::from(line1)]
}

/// proc 分组的聚合父行:进程级 Σ 与连接数(M1,无折叠——子行全部展开)
pub(crate) fn conn_row_aggregate(
    name: &str,
    n: usize,
    open: bool,
    rx: u64,
    tx: u64,
    slot: Option<usize>,
) -> Row<'static> {
    if open {
        // 展开态:高亮底色(主题下载渐变顶,亮度向主题 bg 缓动到 text
        // 可读;追踪行保留隔行底色),整行正文色
        let bg = readable_bg(match slot {
            Some(sl) => track_bg(sl % 2),
            None => track_bg(0),
        });
        let cell = |s: String| Cell::from(Span::styled(s, Style::new().fg(palette().text).bg(bg)));
        Row::new([
            cell(format!("\u{25be}{name} ×{n} Σ")),
            cell("-".into()),
            cell("-".into()),
            cell(format!("{n} conns")),
            cell(fmt_bytes(rx as f64)),
            cell(fmt_bytes(tx as f64)),
        ])
        .style(Style::new().bg(bg))
    } else {
        // 折叠态:无底色,常规配色(名字强调色 + Σ 标签 dim + 数值渐变色)
        let paint = |col: Color| slot.map(track_fg).unwrap_or(col);
        Row::new([
            Cell::from(Line::from(vec![
                Span::styled(
                    format!("\u{25b8}{name} ×{n}"),
                    Style::new().fg(paint(accent())),
                ),
                Span::styled(" Σ", Style::new().fg(paint(palette().dim))),
            ])),
            Cell::from(Span::styled("-", Style::new().fg(paint(palette().dim)))),
            Cell::from(Span::styled("-", Style::new().fg(paint(palette().dim)))),
            Cell::from(Span::styled(
                format!("{n} conns"),
                Style::new().fg(paint(accent())),
            )),
            Cell::from(Span::styled(
                fmt_bytes(rx as f64),
                Style::new().fg(paint(download().at(0.5))),
            )),
            Cell::from(Span::styled(
                fmt_bytes(tx as f64),
                Style::new().fg(paint(upload().at(0.5))),
            )),
        ])
    }
}

pub(crate) fn draw_conns(f: &mut Frame, area: Rect, app: &App, focused: bool) {
    let filter = app.conn.filter;
    let items = conn_items(app);
    // 滚动封顶 = 最后一页,而非最后一行(旧写法滚到底只剩 1 行且卡死)
    let visible = area.height.saturating_sub(3).max(1) as usize;
    let off = clamped_offset(app, BOX_CONNS, visible);
    // same as procs: the selection overlay follows focus, not persistence
    let sel = if focused { app.sel[BOX_CONNS] } else { None };
    let mut rest = vec![
        vec![text_s(format!("{}", items.len()))],
        fword('f', "filter", filter.label()),
        fword('o', "order", app.conn.sort.label()),
    ];
    // 采集降级徽标:netlink 被拒(linux)/nettop 失败(mac)时 CONNS 可能
    // 比实际少,明示而不是让用户以为"没有连接"
    #[cfg(target_os = "linux")]
    let degraded = app.conn.diag_error.clone();
    #[cfg(target_os = "macos")]
    let degraded = if app.nettop.stale {
        Some("nettop".to_string())
    } else {
        None
    };
    if let Some(e) = degraded {
        rest.push(vec![Span::styled(format!("⚠ {e}"), bold(alert_end()))]);
    }
    let sh = scroll_hint(items.len(), off, area);
    if !sh.is_empty() {
        rest.push(vec![text_s(sh)]);
    }
    let inner = boxed(
        f,
        area,
        title_line(BOX_CONNS + 1, "conns", 'c', rest, border_lan(), focused),
        border_lan(),
        BOX_CONNS + 1,
        focused,
    );
    if inner.width < 16 || inner.height < 2 {
        return;
    }

    // sum/proc 排序下这两列显示的都是合计量,表头如实标注
    let total_mode = matches!(app.conn.sort, ConnSort::Sum | ConnSort::Proc);
    let headers = if total_mode {
        ["NAME", "PID", "LOCAL", "REMOTE", "\u{3a3} RX", "\u{3a3} TX"]
    } else {
        ["NAME", "PID", "LOCAL", "REMOTE", "RX/S", "TX/S"]
    };
    let mut rows: Vec<Row> = Vec::new();
    let mut sel_y = None;
    for (i, item) in items.iter().enumerate().skip(off).take(visible) {
        let id = item.id();
        let slot = app.tracked.conn_slot(id);
        let mut row = match item {
            ConnItem::Agg { name, info, .. } => {
                // 展开态的聚合行 = 打开状态
                conn_row_aggregate(
                    name,
                    info.n,
                    group_is_open(app, name),
                    info.rx,
                    info.tx,
                    slot,
                )
            }
            ConnItem::Row { c, child } => conn_row(c, app, slot, *child),
        };
        if sel == Some(i) {
            row = row.height(2);
            sel_y = Some(inner.y + 1 + (i - off) as u16);
        }
        rows.push(row);
    }
    let header = Row::new(headers).style(dim().add_modifier(Modifier::BOLD));
    // squeeze the address columns first when the box is narrow; rates stay exact
    // name column min 12: it now carries the 3-4 char protocol label
    let cols = fit_columns(&[0, 7, 18, 18, 9, 9], 0, 12, 24, inner.width, 1);
    let table = Table::new(rows, cols).header(header).column_spacing(1);
    f.render_widget(table, inner);
    if let (Some(y), Some(si)) = (sel_y, sel) {
        if let Some(item) = items.get(si) {
            if let Some(rect) = overlay_rect(inner, y) {
                // 选中聚合父行:详情显示进程组摘要(Σ + 速率小计),
                // 子行细节展开后自见;选中普通行仍是该连接详情
                let lines = match item {
                    ConnItem::Agg { name, info, .. } => proc_group_detail(name, *info),
                    ConnItem::Row { c, .. } => conn_detail(c, app),
                };
                draw_selected(f, rect, lines);
            }
        }
    }
}

/// two overlay lines for a selected connection
pub(crate) fn conn_detail(c: &Conn, app: &App) -> Vec<Line<'static>> {
    let name = c.proc.clone().unwrap_or_else(|| app.conn.user_name(c.uid));
    let pid = c.pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into());
    // UDP has no LISTEN/ESTAB states; the plain label says everything
    let mut state = if c.is_listen() {
        "tcp LISTEN".to_string()
    } else if c.is_tcp() {
        "tcp ESTAB".to_string()
    } else {
        "udp".to_string()
    };
    if c.dead {
        state.push_str(" closed");
    }
    let k = Style::new().fg(palette().dim);
    let dl = download().at(0.5);
    let up = upload().at(0.5);
    let (local_s, remote_s) = if c.is_listen() {
        (sock_str(&c.local), "—".to_string())
    } else {
        (sock_str(&c.local), sock_str(&c.remote))
    };
    vec![
        Line::from(vec![
            Span::styled(format!(" {} ", name), bold(accent())),
            Span::styled(format!("(pid {})   ", pid), dim()),
            Span::styled(format!("{state}   ",), text()),
            Span::styled("inode ", k),
            Span::styled(c.inode.to_string(), text()),
            Span::styled(
                match c.first_seen {
                    Some(fs) => {
                        let end = c.dead_at.unwrap_or_else(std::time::Instant::now);
                        format!(
                            "   {} {}",
                            app.lang.tr("lifetime"),
                            fmt_dur(end.duration_since(fs).as_secs())
                        )
                    }
                    _ => String::new(),
                },
                dim(),
            ),
        ]),
        Line::from(vec![
            Span::styled(format!("{}  ", local_s), text()),
            Span::styled("→ ".to_string(), k),
            Span::styled(format!("{}   ", remote_s), text()),
            Span::styled("↓ ", Style::new().fg(dl)),
            Span::styled(
                format!("{} ", fmt_bytes(c.bytes_recv as f64)),
                Style::new().fg(dl),
            ),
            Span::styled(format!("({})   ", fmt_speed(c.rate_recv)), dim()),
            Span::styled("↑ ", Style::new().fg(up)),
            Span::styled(
                format!("{} ", fmt_bytes(c.bytes_sent as f64)),
                Style::new().fg(up),
            ),
            Span::styled(format!("({})", fmt_speed(c.rate_sent)), dim()),
        ]),
    ]
}

pub(crate) fn conn_row(c: &Conn, app: &App, slot: Option<usize>, child: bool) -> Row<'static> {
    // 墓碑行整体压暗(协议标签/远端一并),语义是"已关闭的余像"
    let dim_all = c.dead;
    let paint = |col: Color| {
        if dim_all {
            palette().dim
        } else {
            slot.map(track_fg).unwrap_or(col)
        }
    };
    // proc 档与 sum 同为合计口径:表头 Σ 对应的单元格显示字节数
    let sum_mode = matches!(app.conn.sort, ConnSort::Sum | ConnSort::Proc);
    let proc_str = match &c.proc {
        Some(n) => n.clone(),
        None => app.conn.user_name(c.uid),
    };
    let pid_str = c.pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into());
    let proc_color = if c.proc.is_some() {
        accent()
    } else {
        palette().dim
    };
    // protocol label replaces the old ▸/⋄ glyphs: explicit text needs no
    // legend. The ◦ listen marker merges into the label and survives the
    // narrow name column (the old "tcp listen" wording truncated there).
    let label = if c.is_listen() {
        "\u{25e6}tcp"
    } else if c.is_tcp() {
        "tcp"
    } else {
        "udp"
    };
    let (local_s, remote_s) = if c.is_listen() {
        (sock_str(&c.local), "—".to_string())
    } else {
        (sock_str(&c.local), sock_str(&c.remote))
    };
    let mark = "";
    let (r_cell, w_cell) = if sum_mode {
        (
            fmt_bytes(c.bytes_recv as f64),
            fmt_bytes(c.bytes_sent as f64),
        )
    } else {
        (fmt_speed(c.rate_recv), fmt_speed(c.rate_sent))
    };
    let rx = format!("{mark}{r_cell}");
    let tx = format!("{mark}{w_cell}");
    // 展开组的子行树形缩进两级,层次一眼分明
    let indent = if child { "  " } else { "" };
    Row::new([
        Cell::from(Line::from(vec![
            Span::styled(
                format!("{indent}{proc_str}"),
                Style::new().fg(paint(proc_color)),
            ),
            Span::styled(format!(" {label}"), Style::new().fg(paint(palette().dim))),
        ])),
        Cell::from(Span::styled(pid_str, Style::new().fg(paint(palette().dim)))),
        Cell::from(Span::styled(
            local_s,
            Style::new().fg(paint(palette().text)),
        )),
        Cell::from(Span::styled(
            remote_s,
            Style::new().fg(paint(palette().text)),
        )),
        Cell::from(Span::styled(rx, Style::new().fg(paint(download().at(0.5))))),
        Cell::from(Span::styled(tx, Style::new().fg(paint(upload().at(0.5))))),
    ])
    .style(match slot {
        Some(sl) => Style::new().bg(track_bg(sl)),
        None => Style::new(),
    })
}
