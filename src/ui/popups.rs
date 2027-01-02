//! 弹窗:图表选择、重置、设置、kill 确认、帮助、主题。

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;

use crate::app::{fmt_interval, App};
use crate::config::{Config, Lang};

use super::*;
/// graphs 面板:与 settings 同款风格(居中弹窗、label: value 行列表)
pub(crate) fn draw_graphs_popup(f: &mut Frame, area: Rect, app: &App, sel: usize) {
    let lang = app.lang;
    let ratio_label = |r: u32| format!("{r}×");
    let rows: [(&str, &str, String); 5] = [
        ("n", "net", app.graph_net.label().to_string()),
        ("d", "disk i/o", app.graph_disk.label().to_string()),
        ("a", "all", lang.tr("set_both").to_string()),
        (
            "c",
            "coupled scaling",
            if app.net_graph_coupled {
                format!("on ({})", ratio_label(app.net_graph_scale_ratio))
            } else {
                lang.tr("off").to_string()
            },
        ),
        ("r", "scale ratio", ratio_label(app.net_graph_scale_ratio)),
    ];
    let (w, h) = (60.min(area.width), 9.min(area.height));
    let popup = centered(area, w, h);
    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .style(Style::new().bg(bg().unwrap_or(Color::Reset)))
        .border_style(Style::new().fg(hi()))
        .title(title_line(0, "graphs", '\0', vec![], hi(), false));
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    let mut lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .map(|(i, (k, word, value))| {
            let sel_style = Style::new()
                .fg(bg().unwrap_or(Color::Reset))
                .bg(hi())
                .add_modifier(Modifier::BOLD);
            let (ks, ls, vs) = if i == sel {
                (sel_style, sel_style, sel_style)
            } else {
                (
                    Style::new().fg(palette().title),
                    text(),
                    Style::new().fg(palette().dim),
                )
            };
            Line::from(vec![
                Span::styled(" [", dim()),
                Span::styled(k.to_string(), ks),
                Span::styled(format!("] {word}"), ls),
                Span::styled(format!("  {value}"), vs),
            ])
        })
        .collect();
    lines.push(Line::from(Span::styled(lang.tr("letters_hint"), dim())));
    f.render_widget(Paragraph::new(lines), inner);
}

pub(crate) fn draw_reset_popup(f: &mut Frame, area: Rect, sel: usize, lang: Lang) {
    let items = [
        ("n", "net", lang.tr("reset_net")),
        ("d", "disk", lang.tr("reset_disk")),
        ("a", "all", lang.tr("reset_all")),
    ];
    let (w, h) = (34.min(area.width), 5.min(area.height));
    let popup = centered(area, w, h);
    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .style(Style::new().bg(bg().unwrap_or(Color::Reset)))
        .border_style(Style::new().fg(hi()))
        .title(title_line(0, "reset", '\0', vec![], hi(), false));
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    let lines = items
        .iter()
        .enumerate()
        .map(|(i, (k, word, desc))| {
            let style = if i == sel {
                Style::new()
                    .fg(bg().unwrap_or(Color::Reset))
                    .bg(hi())
                    .add_modifier(Modifier::BOLD)
            } else {
                text()
            };
            Line::from(vec![
                Span::styled(" [", dim()),
                Span::styled(
                    k.to_string(),
                    Style::new().fg(if i == sel {
                        bg().unwrap_or(Color::Reset)
                    } else {
                        hi()
                    }),
                ),
                Span::styled(format!("] {word}"), style),
                Span::styled(format!("  {desc}"), dim()),
            ])
        })
        .collect::<Vec<_>>();
    f.render_widget(Paragraph::new(lines), inner);
}

pub(crate) fn draw_settings_popup(f: &mut Frame, area: Rect, app: &App, sel: usize) {
    let lang = app.lang;
    let retention = if app.log.retention_days == 0 {
        lang.tr("never").to_string()
    } else {
        format!("{}d", app.log.retention_days)
    };
    let toggle = |v: bool| lang.tr(if v { "on" } else { "off" }).to_string();
    // 分组显示:行序即 cycle_setting 的 sel 索引(测试
    // settings_rows_map_to_their_values 钉住映射)
    let sections: Vec<(&str, Vec<(&str, String)>)> = vec![
        (
            "group_general",
            vec![
                ("language", lang.label().to_string()),
                ("refresh", fmt_interval(app.tick)),
                ("layout", app.layout.label().to_string()),
            ],
        ),
        (
            "group_graphs",
            vec![
                ("net", app.graph_net.label().to_string()),
                ("disk", app.graph_disk.label().to_string()),
            ],
        ),
        (
            "group_recording",
            vec![
                (
                    "recording",
                    match app.log.last_error.as_deref() {
                        // 录制失败(启动不了/盘满自动停):行内给原因,
                        // 不许"按了键没反应"或"灯还亮着其实早停了"
                        Some(e) if !app.log.enabled => format!("error: {e}"),
                        _ => toggle(app.log.enabled),
                    },
                ),
                ("global_log", toggle(app.allow_global_log)),
                ("log_interval", fmt_interval(app.log.interval)),
                ("log_retention", retention),
                ("tracked_only", toggle(app.log_tracked_only)),
            ],
        ),
        (
            "group_lan",
            vec![
                ("sweep_interval", fmt_interval(app.lan.sweep_interval)),
                ("sweep", toggle(app.lan.sweep_enabled)),
            ],
        ),
        (
            "group_procs",
            vec![
                (
                    "tombstone",
                    if app.conn.tombstone_ttl.is_zero() {
                        lang.tr("off").to_string()
                    } else {
                        fmt_interval(app.conn.tombstone_ttl)
                    },
                ),
                (
                    "proc_groups",
                    lang.tr(if app.proc_expand_default {
                        "expanded"
                    } else {
                        "collapsed"
                    })
                    .to_string(),
                ),
                ("global_kill", toggle(app.allow_global_kill)),
            ],
        ),
    ];
    // 高度=内容行数(5 分组头+15 行+提示行)±配置路径行,收紧不留空洞
    let (w, h) = (60.min(area.width), 24.min(area.height));
    let popup = centered(area, w, h);
    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .style(Style::new().bg(bg().unwrap_or(Color::Reset)))
        .border_style(Style::new().fg(hi()))
        .title(title_line(0, "settings", '\0', vec![], hi(), false));
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    let mut lines: Vec<Line> = Vec::new();
    let mut sel_row = 0usize;
    for (gkey, rows) in &sections {
        lines.push(Line::from(Span::styled(
            format!(" ── {} ──", lang.tr(gkey)),
            dim(),
        )));
        for (label, value) in rows {
            let selected = sel_row == sel;
            let (ls, vs) = if selected {
                (
                    Style::new()
                        .fg(bg().unwrap_or(Color::Reset))
                        .bg(hi())
                        .add_modifier(Modifier::BOLD),
                    Style::new()
                        .fg(bg().unwrap_or(Color::Reset))
                        .bg(hi())
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                (Style::new().fg(palette().title), text())
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {}: ", lang.tr(label)), ls),
                Span::styled(value.clone(), vs),
            ]));
            sel_row += 1;
        }
    }
    lines.push(Line::from(Span::styled(lang.tr("hint"), dim())));
    if let Some(p) = Config::path() {
        let mut path = p.display().to_string();
        let prefix = format!(" {}: ", lang.tr("config_path"));
        // 中文标签双宽:前缀宽度与截断都按显示宽度算,否则路径溢出弹窗
        let room = (inner.width.saturating_sub(disp_w(&prefix) as u16)) as usize;
        if disp_w(&path) > room {
            let mut s = path.as_str();
            let mut w = disp_w(s);
            while w > room.saturating_sub(1) {
                let mut it = s.chars();
                let c = it.next().unwrap_or('\0');
                if c == '\0' {
                    break;
                }
                s = it.as_str();
                w -= disp_w(c.to_string().as_str());
            }
            path = format!("…{s}");
        }
        lines.push(Line::from(Span::styled(format!("{prefix}{path}"), dim())));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// extra /proc fields for the detail panel
/// structured field for the detail popup: (label, value)
pub(crate) type Field = (&'static str, String);

pub(crate) fn draw_confirm_popup(f: &mut Frame, area: Rect, app: &App, pid: u32, restart: bool) {
    let name = app
        .proc
        .procs
        .iter()
        .find(|p| p.pid == pid)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "?".into());
    let (w, h) = (52.min(area.width), 7.min(area.height));
    let popup = centered(area, w, h);
    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .style(Style::new().bg(bg().unwrap_or(Color::Reset)))
        .border_style(Style::new().fg(alert_end()))
        .title(title_line(
            0,
            if restart { "restart" } else { "kill" },
            '\0',
            vec![],
            alert_end(),
            true,
        ));
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    let tpl = app.lang.tr(if restart {
        "confirm_restart"
    } else {
        "confirm_kill"
    });
    let question = tpl
        .replace("{name}", &name)
        .replace("{pid}", &pid.to_string());
    let lines = vec![
        Line::from(question),
        Line::from(""),
        Line::from(vec![
            Span::styled(" [y] ", bold(hi())),
            Span::styled(format!("{}    ", app.lang.tr("yes")), text()),
            Span::styled("[n] ", bold(hi())),
            Span::styled(app.lang.tr("no").to_string(), text()),
        ]),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

/// (key, description) rows for the help panel
pub(crate) fn help_rows(lang: Lang) -> Vec<(String, String)> {
    let t = |k: &str| lang.tr(k);
    vec![
        (
            "1-6".into(),
            format!("{} / {}", t("boxes"), t("hint_close_short")),
        ),
        ("Tab".into(), t("layout").to_string()),
        ("enter".into(), t("detail_desc").to_string()),
        ("p / c / l".into(), t("focus_desc").to_string()),
        ("r".into(), t("order_desc").to_string()),
        ("d".into(), t("expand_desc").to_string()),
        ("f".into(), t("filter_desc").to_string()),
        ("o".into(), t("conn_order_desc").to_string()),
        ("e".into(), t("lan_order_desc").to_string()),
        ("n / i".into(), t("net_io_desc").to_string()),
        ("space".into(), t("track_desc").to_string()),
        ("k".into(), t("kill_desc").to_string()),
        ("L".into(), t("log_desc").to_string()),
        ("s".into(), t("sweep_desc").to_string()),
        ("+ / -".into(), t("refresh_desc").to_string()),
        (
            "\u{2191}\u{2193} / wheel".into(),
            t("sel_scroll_desc").to_string(),
        ),
        ("z".into(), t("zoom_desc").to_string()),
        ("q / esc / m".into(), t("quit_menu_desc").to_string()),
    ]
}

/// merged help + about panel
pub(crate) fn draw_help_popup(f: &mut Frame, area: Rect, app: &App) {
    let rows = help_rows(app.lang);
    // 双列键位把总高从 ~33 行压到 ~23 行:旧版 h 估算 (+8) 低估头部开销
    // 且撞终端高度封顶后无滚动,底部(数据口径段/press any)固定被裁。
    // 宽度按内容精确计算(显示宽度,CJK 双宽):双列放不下自动回退单列
    let kw = rows.iter().map(|(k, _)| disp_w(k)).max().unwrap_or(0);
    let desc_w = |rs: &[(String, String)]| rs.iter().map(|(_, d)| disp_w(d)).max().unwrap_or(0);
    let dw_all = desc_w(&rows);
    let col_w = 3 + kw + 2 + dw_all + 3;
    let w_two = (2 + 2 * col_w) as u16;
    let w_one = (2 + 3 + kw + 2 + dw_all + 4) as u16;
    let two_col = area.width >= w_two;
    let half = rows.len().div_ceil(2);
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(
            format!(" ltop v{}", env!("CARGO_PKG_VERSION")),
            bold(accent()),
        ),
        Span::styled("  by uMaj35ty", dim()),
    ]));
    lines.push(Line::from(Span::styled(
        app.lang.tr("about_line").to_string(),
        dim(),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            " theme: {} \u{b7} {}",
            theme_name(),
            app.lang
                .tr(if app.udp.fresh { "udp_on" } else { "udp_off" })
        ),
        dim(),
    )));
    lines.push(Line::from(Span::styled(
        format!(" {}", app.lang.tr("caliber_head")),
        bold(hi()),
    )));
    for k in ["caliber_procs", "caliber_conns", "caliber_keys"] {
        lines.push(Line::from(Span::styled(app.lang.tr(k), dim())));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        app.lang.tr("keys_header"),
        bold(hi()),
    )));
    // 头部(数据口径段)通常是面板里最宽的行:弹窗宽度必须把它算进去,
    // 否则中文下整列被裁(help 面板"信息不全"的根因之一)
    let head_max = lines
        .iter()
        .map(|l| l.spans.iter().map(|s| disp_w(&s.content)).sum::<usize>())
        .max()
        .unwrap_or(0) as u16;
    let col_spans = |(k, d): &(String, String), dw: usize, kw: usize| -> Vec<Span<'static>> {
        let kpad = " ".repeat(kw.saturating_sub(disp_w(k)));
        let dpad = " ".repeat(dw.saturating_sub(disp_w(d)));
        vec![
            Span::styled(format!(" {k}{kpad}  "), bold(hi())),
            Span::styled(format!("{d}{dpad}   "), text()),
        ]
    };
    if two_col {
        let (left, right) = rows.split_at(half);
        let dw_l = desc_w(left);
        let dw_r = desc_w(right);
        for i in 0..half {
            let mut spans = match left.get(i) {
                Some(e) => col_spans(e, dw_l, kw),
                None => vec![Span::raw(" ".repeat(6 + kw + dw_l))],
            };
            spans.push(Span::raw("  "));
            if let Some(e) = right.get(i) {
                spans.extend(col_spans(e, dw_r, kw));
            }
            lines.push(Line::from(spans));
        }
    } else {
        let dw = desc_w(&rows);
        for e in &rows {
            lines.push(Line::from(col_spans(e, dw, kw)));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(app.lang.tr("press_any"), dim())));
    let w = if two_col {
        w_two.max(head_max + 4)
    } else {
        w_one.max(head_max + 4).min(area.width)
    };
    let h = (lines.len() as u16 + 2).min(area.height);
    let popup = centered(area, w, h);
    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .style(Style::new().bg(bg().unwrap_or(Color::Reset)))
        .border_style(Style::new().fg(hi()))
        .title(title_line(0, "help", '\0', vec![], hi(), false));
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    f.render_widget(Paragraph::new(lines), inner);
}

pub(crate) fn centered(area: Rect, w: u16, h: u16) -> Rect {
    Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    }
}

pub(crate) fn draw_theme_popup(f: &mut Frame, area: Rect, sel: usize, scroll: usize) {
    let count = builtin_count() + 1; // + omarchy
                                     // popup hugs its content: at most THEME_VISIBLE rows, never a half-empty box
    let visible = THEME_VISIBLE.min(area.height.saturating_sub(4).max(1) as usize);
    let height = visible as u16 + 2;
    let width = 30.min(area.width);
    let popup = Rect {
        x: area.x + 1,
        y: area.bottom().saturating_sub(height),
        width,
        height,
    };

    let current = theme_name();
    // clamp the window so the selection stays visible even on short terminals
    let mut lo = scroll.min(count.saturating_sub(visible));
    if sel < lo {
        lo = sel;
    }
    if sel >= lo + visible {
        lo = sel + 1 - visible;
    }
    let mut lines: Vec<Line> = Vec::new();
    for i in lo..count.min(lo + visible) {
        let name = if i == 0 {
            "omarchy (current)".to_string()
        } else {
            builtin_name(i - 1).to_string()
        };
        let is_current = current
            == if i == 0 {
                "omarchy"
            } else {
                builtin_name(i - 1)
            };
        let style = if i == sel {
            Style::new()
                .fg(bg().unwrap_or(Color::Reset))
                .bg(hi())
                .add_modifier(Modifier::BOLD)
        } else if is_current {
            Style::new().fg(hi())
        } else {
            text()
        };
        let marker = if is_current { "● " } else { "  " };
        lines.push(Line::from(Span::styled(format!("{marker}{name}"), style)));
    }

    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .style(Style::new().bg(bg().unwrap_or(Color::Reset)))
        .border_style(Style::new().fg(hi()))
        .title(title_line(0, "theme", '\0', vec![], hi(), false));
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    f.render_widget(Paragraph::new(lines), inner);
}
