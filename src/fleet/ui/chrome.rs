//! fleet 框架件:footer、m 菜单、帮助、节点详情弹窗。

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;

use crate::app::local_time_str;
use crate::fleet::model::NodeSample;
use crate::snapshot::Snapshot;
use crate::ui::{centered, disp_w, footer_key, text_s, title_line};

use super::*;
pub(crate) fn draw_footer(f: &mut Frame, area: Rect, ui: &UiState, zh: bool) {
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
pub(crate) fn menu_rows(ui: &UiState, zh: bool) -> Vec<(&'static str, String, String)> {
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
pub(crate) fn draw_menu(f: &mut Frame, area: Rect, ui: &mut UiState, zh: bool) {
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
            "cycle order: cfg → rx → tx → procs → conns (within each group box)",
            "排序循环:cfg → rx → tx → procs → conns(组盒内生效)",
        ),
        (
            "groups",
            "fleet.conf `group NAME = member...` → one box per group; >12 members switch to compact columns",
            "fleet.conf `group 名字 = 成员...` → 每组一盒;成员 >12 台自动切紧凑列",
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
pub(crate) const IFACE_ROWS: usize = 8;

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
            "CLI tables take --top N (highest rx) and --node prefix",
            "CLI 表支持 --top N(rx 最高)与 --node 前缀过滤",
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
pub(crate) fn draw_help(f: &mut Frame, area: Rect, ui: &mut UiState, zh: bool) -> u16 {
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
pub(crate) fn draw_detail(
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

pub(crate) fn line_w(l: &Line) -> usize {
    l.spans.iter().map(|s| disp_w(&s.content)).sum()
}

/// ltop 同款弹窗:居中圆角盒、hi 色边框与标题;宽度按内容(显示宽度)
/// 精确计算,封顶 max_w,四周各留一格。内容放不下时标题带 ↓ / ↑ / ↑↓
/// 滚动标记。返回夹到内容范围内的滚动量——调用方要写回 UI 状态,否则
/// 一路按 ↓ 攒出来的超大滚动量得按同样多次 ↑ 才滚得回来
pub(crate) fn popup(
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
