//! ¹net 盒:双段走线 + 速率行。

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::{fmt_interval, App, BOX_NET};

use super::graph::braille_graph;

use super::*;
pub(crate) fn draw_net(f: &mut Frame, area: Rect, app: &App, focused: bool) {
    let name = app.net.selected.clone().unwrap_or_else(|| "-".to_string());
    // hostname and refresh interval live in the title (no separate top bar)
    let rest = vec![
        vec![text_s(app.hostname.clone())],
        vec![text_s(name.clone())],
        vec![
            key_span("-"),
            text_s("refresh ".to_string()),
            text_s(fmt_interval(app.tick)),
            key_span("+"),
        ],
    ];
    let inner = boxed(
        f,
        area,
        title_line(BOX_NET + 1, "net", 'n', rest, border_net(), focused),
        border_net(),
        BOX_NET + 1,
        focused,
    );
    if inner.width < 10 || inner.height < 4 {
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Min(3),
    ])
    .split(inner);

    // interface info line
    let mut info: Vec<Span> = vec![Span::styled(" ", dim())];
    if let Some(i) = app.net.ifaces.get(&name) {
        let (mark, col) = if i.operstate == "up" {
            ("▲ up", hi())
        } else {
            ("▼ down", alert_end())
        };
        info.push(Span::styled(format!("{mark} "), Style::new().fg(col)));
        if let Some(s) = i.speed_mbps {
            info.push(Span::styled(format!("{s}Mb/s "), Style::new().fg(accent())));
        }
        if let Some(d) = &i.duplex {
            info.push(Span::styled(
                format!("{} ", if d == "full" { "FD" } else { "HD" }),
                dim(),
            ));
        }
        if let Some(m) = i.mtu {
            info.push(Span::styled(format!("mtu {m} "), dim()));
        }
        if let Some(a) = i.addrs.first() {
            info.push(Span::styled(a.clone(), Style::new().fg(accent())));
        }
        if i.addrs.len() > 1 {
            info.push(Span::styled(format!(" +{}", i.addrs.len() - 1), dim()));
        }
    }
    f.render_widget(Paragraph::new(Line::from(info)), chunks[0]);

    let rates = app.net.selected_rates();
    let (hrx, htx) = app.net.selected_hist();
    // 阻尼缩放峰值:即时跟涨、慢速回落——单帧尖峰不再把整窗波形压扁
    let (prx, ptx) = app.net.selected_peaks();
    // coupled scaling (opt-in): when one direction dwarfs the other, draw the
    // small side at its true fraction of the chart height instead of letting
    // auto-scale blow a tiny waveform up to full height
    let rows = chunks[2].height;
    let (rx_frac, tx_frac) = if app.net_graph_coupled {
        let f = graph::coupled_frac(ptx, prx, rows, app.net_graph_scale_ratio);
        if ptx < prx {
            (1.0, f)
        } else {
            (f, 1.0)
        }
    } else {
        (1.0, 1.0)
    };

    // 头行标签随列宽分级:≥52 全称,≥40 缩写,≥30 紧凑(Σa 无留白),
    // 更窄只留 session——alive Σ 是头行主指标,能塞下就不静默消失
    let head_w = chunks[1].width as usize;
    let sess_lbl = if head_w >= 52 {
        "  session Σ "
    } else {
        " Σs "
    };
    let (alive_lbl, _show_alive) = if head_w >= 52 {
        ("  alive Σ ", true)
    } else if head_w >= 40 {
        (" Σa ", true)
    } else if head_w >= 30 {
        ("Σa", true)
    } else {
        ("", false)
    };

    let alive = app.net.selected_alive();

    let rx_head = Line::from(vec![
        Span::styled(" ▼ RX ", bold(download().at(0.5))),
        Span::styled(
            rates.map(|r| fmt_speed(r.rx)).unwrap_or_else(|| "…".into()),
            bold(download().at(0.5)),
        ),
        Span::styled(sess_lbl, dim()),
        Span::styled(
            rates
                .map(|r| fmt_bytes(r.rx_total as f64))
                .unwrap_or_default(),
            text(),
        ),
        Span::styled(alive_lbl, dim()),
        Span::styled(
            if alive_lbl.is_empty() {
                String::new()
            } else {
                alive.map(|(a, _)| fmt_bytes(a as f64)).unwrap_or_default()
            },
            dim(),
        ),
    ]);
    let tx_head = Line::from(vec![
        Span::styled(" ▲ TX ", bold(upload().at(0.5))),
        Span::styled(
            rates.map(|r| fmt_speed(r.tx)).unwrap_or_else(|| "…".into()),
            bold(upload().at(0.5)),
        ),
        Span::styled(sess_lbl, dim()),
        Span::styled(
            rates
                .map(|r| fmt_bytes(r.tx_total as f64))
                .unwrap_or_default(),
            text(),
        ),
        Span::styled(alive_lbl, dim()),
        Span::styled(
            if alive_lbl.is_empty() {
                String::new()
            } else {
                alive.map(|(_, a)| fmt_bytes(a as f64)).unwrap_or_default()
            },
            dim(),
        ),
    ]);
    let tx_head = if tx_frac < 1.0 {
        let mut spans = tx_head.spans;
        spans.push(Span::styled(format!("  ×{tx_frac:.2}"), dim()));
        Line::from(spans)
    } else {
        tx_head
    };
    f.render_widget(Paragraph::new(rx_head), chunks[1]);
    f.render_widget(
        Paragraph::new(braille_graph(
            &hrx,
            chunks[2].width as usize,
            chunks[2].height as usize,
            GRAPH_FLOOR.max(prx),
            download(),
            app.graph_net,
            rx_frac,
        )),
        chunks[2],
    );
    f.render_widget(Paragraph::new(tx_head), chunks[3]);
    f.render_widget(
        Paragraph::new(braille_graph(
            &htx,
            chunks[4].width as usize,
            chunks[4].height as usize,
            GRAPH_FLOOR.max(ptx),
            upload(),
            app.graph_net,
            tx_frac,
        )),
        chunks[4],
    );
}

/// zoom 态 = zoom 里的盒是三张可全屏的表之一且仍可见(被数字键隐藏
/// 后 zoom 无对象):页脚与 draw 必须用同一判定
pub(crate) fn zoom_active(app: &App) -> bool {
    app.zoom.is_some_and(|b| {
        matches!(
            b,
            crate::app::BOX_LAN | crate::app::BOX_CONNS | crate::app::BOX_PROCS
        ) && app.visible[b]
    })
}
