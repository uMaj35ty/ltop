//! ²lan 盒:邻居表。

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Paragraph, Row, Table};
use ratatui::Frame;

use crate::app::{App, BOX_LAN};
use crate::collect::lan::Neighbor;
use crate::config::Lang;

use super::*;
pub(crate) fn draw_lan(f: &mut Frame, area: Rect, app: &App, focused: bool) {
    let list = app.lan.sorted_neighbors();
    let subnets = app
        .lan
        .subnets
        .iter()
        .map(|(_, n, p)| format!("{n}/{p}"))
        .collect::<Vec<_>>()
        .join(" ");
    let sweep = if app.lan.sweeping {
        "scanning…"
    } else if app.lan.sweep_enabled {
        "on"
    } else {
        "off"
    };
    let per_remote = app.conn.per_remote_v4();
    let visible = area.height.saturating_sub(3).max(1) as usize;
    let off = clamped_offset(app, BOX_LAN, visible);
    let sel = if focused { app.sel[BOX_LAN] } else { None };
    let mut rest = vec![
        vec![text_s(subnets)],
        vec![text_s(format!("{} hosts", list.len()))],
        fword('s', "sweep", sweep),
        fword('e', "order", app.lan.sort.label()),
    ];
    let sh = scroll_hint(list.len(), off, area);
    if !sh.is_empty() {
        rest.push(vec![text_s(sh)]);
    }
    let inner = boxed(
        f,
        area,
        title_line(BOX_LAN + 1, "lan", 'l', rest, border_lan(), focused),
        border_lan(),
        BOX_LAN + 1,
        focused,
    );
    if inner.width < 10 || inner.height < 2 {
        return;
    }

    let headers = ["IP", "MAC", "HOSTNAME", "IF"];
    // 滚动窗口:一页 = 表头之下的全部行(inner 已不含边框,只减表头 1 行;
    // 旧写法 -2 把表头算两次,6 行高的盒子只渲染出 2 台设备)
    // mac:隐私门控提示(0.2.11 口径:给可执行的修复动作,而不是只描述限制)。
    // 列表空=整屏提示;非空(rt_scan 已填出无 MAC 行)=盒底一行不挤数据
    let mac_hint = if app.lan.arp_blocked {
        Some(if app.lang == Lang::Zh {
            "macOS 对未签名程序隐藏邻居 MAC —— 运行 ltop lan-setup 恢复真实 MAC(免 root)"
        } else {
            "macOS hides neighbour MACs from unsigned apps — run ltop lan-setup for real MACs (no root)"
        })
    } else {
        None
    };
    if list.is_empty() {
        if let Some(tip) = mac_hint {
            f.render_widget(
                Paragraph::new(vec![Line::from(vec![Span::styled(tip, dim())])]),
                inner,
            );
        }
        return;
    }
    let (table_area, hint_area) = match mac_hint {
        Some(tip) if inner.height >= 3 => {
            let chunks = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).split(inner);
            (chunks[0], Some((tip, chunks[1])))
        }
        _ => (inner, None),
    };
    let visible = table_area.height.saturating_sub(1) as usize;
    // mac 隐私提示占了一行:off 必须按切完的表区重钳,否则最后一台
    // 邻居永远滚不出来
    let off = clamped_offset(app, BOX_LAN, visible);
    let rows: Vec<Row> = list
        .iter()
        .enumerate()
        .skip(off)
        .take(visible)
        .map(|(i, nb)| {
            let pinned = app.lan.tracked.contains(&nb.ip);
            let selected = sel == Some(i);
            let alt = (i - off) % 2 == 1;
            neighbor_row(
                nb,
                &app.lan.resolve_failures,
                per_remote.get(&nb.ip),
                pinned,
                selected,
                alt,
            )
        })
        .collect();
    let header = Row::new(headers).style(dim().add_modifier(Modifier::BOLD));
    // IP/MAC/IF have fixed formats; the hostname column takes the spare width
    let cols = fit_columns(&[16, 17, 0, 8], 2, 8, 30, table_area.width, 1);
    let table = Table::new(rows, cols).header(header).column_spacing(1);
    f.render_widget(table, table_area);
    if let Some((tip, area)) = hint_area {
        f.render_widget(
            Paragraph::new(vec![Line::from(vec![Span::styled(tip, dim())])]),
            area,
        );
    }
}

pub(crate) fn neighbor_row(
    nb: &Neighbor,
    resolve_failures: &std::collections::HashSet<std::net::Ipv4Addr>,
    conns: Option<&(usize, f64, f64, u64, u64)>,
    pinned: bool,
    selected: bool,
    alt: bool,
) -> Row<'static> {
    let (marker, color) = if nb.is_gateway {
        ("✦", hi())
    } else if nb.is_self {
        ("·", accent())
    } else {
        (" ", palette().text)
    };
    let host = match &nb.hostname {
        Some(h) => (h.clone(), palette().text),
        None if resolve_failures.contains(&nb.ip) => ("—".to_string(), palette().dim),
        None => ("resolving…".to_string(), palette().dim),
    };
    let host_text = host.0.clone();
    // 置顶行:高亮主色底(红);选中行:复色高亮(隔行双底色)。
    // 底色铺在 row 级 style 上,整行(含列间空隙)一体化,而非分散到列
    let (bg, base_fg) = if pinned {
        (Some(track_bg(0)), readable_fg(track_bg(0)))
    } else if selected {
        let selt = track_bg(alt as usize);
        (Some(selt), readable_fg(selt))
    } else {
        (None, palette().text)
    };
    let fg = |col: Color| if bg.is_some() { base_fg } else { col };
    let mut host_cell = Line::from(Span::styled(host_text.clone(), fg(host.1)));
    if let Some((n, r, _, tr, _)) = conns {
        if *n > 0 {
            let extra = format!(" ·{n}conn {}", fmt_speed(*r));
            let sum = if *tr > 0 {
                format!(" Σ{}", fmt_bytes(*tr as f64))
            } else {
                String::new()
            };
            host_cell = Line::from(vec![
                Span::styled(host_text, fg(host.1)),
                Span::styled(extra, fg(hi())),
                Span::styled(sum, fg(hi())),
            ]);
        }
    }
    // 普通行不设 bg:保留主题 main_bg(Reset 会盖掉主题底色,与 conn_row 同规)
    let style = match bg {
        Some(c) => Style::new().fg(base_fg).bg(c),
        None => Style::new().fg(base_fg),
    };
    let mac_plain = if nb.mac_hidden {
        "—".to_string()
    } else {
        nb.mac.clone().unwrap_or_else(|| "expired".into())
    };
    Row::new([
        Cell::from(Line::from(vec![
            Span::styled(marker.to_string(), fg(color)),
            Span::styled(nb.ip.to_string(), fg(color)),
        ])),
        Cell::from(Span::styled(mac_plain, fg(palette().text))),
        Cell::from(host_cell),
        Cell::from(Span::styled(nb.iface.clone(), fg(palette().text))),
    ])
    .style(style)
}
