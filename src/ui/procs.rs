//! ⁶procs 盒:进程行、树行、进程详情。

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row, Table};
use ratatui::Frame;

use crate::app::{fmt_dur, App, BOX_PROCS};
use crate::collect::disk::TreeNode;

use super::*;
pub(crate) fn draw_procs(f: &mut Frame, area: Rect, app: &App, focused: bool) {
    let list = procs_display(app);
    let visible = area.height.saturating_sub(3).max(1) as usize;
    let off = clamped_offset(app, BOX_PROCS, visible);
    // the two-line selection overlay only makes sense while the box holds
    // focus — otherwise it lingers after p/c unfocus and reads as a stuck
    // highlight
    let sel = if focused { app.sel[BOX_PROCS] } else { None };
    let mut rest = vec![
        vec![text_s(format!("{} procs", app.proc.procs.len()))],
        fword('r', "order", app.proc.sort.label()),
    ];
    if app.proc.is_root {
        rest.push(vec![text_s("root".to_string())]);
    }
    if app.log.enabled {
        rest.push(vec![Span::styled("● rec", bold(hi()))]);
    } else if let Some(e) = &app.log.last_error {
        // 录制自动停(盘满封顶/写失败/目录建不了):页脚的 ● 灯熄了
        // 不够——「按了键没反应/灯还亮着其实早停了」都说不清。原因就地
        // 挂在 PROCS 标题上(与 CONNS 的降级徽标同款句式;超宽被标题
        // 裁剪,完整原因在设置弹窗的 recording 行)
        rest.push(vec![Span::styled(
            format!("⚠ rec stopped: {e}"),
            bold(alert_end()),
        )]);
    }
    // eBPF UDP accounting is live: the ltop-bpf daemon snapshot is fresh
    if app.udp.fresh {
        rest.push(vec![Span::styled("udp", bold(hi()))]);
    }
    let sh = scroll_hint(list.len(), off, area);
    if !sh.is_empty() {
        rest.push(vec![text_s(sh)]);
    }
    let inner = boxed(
        f,
        area,
        title_line(BOX_PROCS + 1, "procs", 'p', rest, border_lan(), focused),
        border_lan(),
        BOX_PROCS + 1,
        focused,
    );
    if inner.width < 16 || inner.height < 2 {
        return;
    }

    let headers = [
        "NAME",
        "PID",
        "Σ NET↓",
        "Σ NET↑",
        "↓/s",
        "↑/s",
        "DISK ΣR",
        "DISK ΣW",
    ];
    let mut rows: Vec<Row> = Vec::new();
    let mut sel_y = None;
    // rows AND the selection overlay must read the same list: procs_display
    // is reordered (tracked first), so indexing into the raw procs vec shows
    // the overlay of whichever process sat at that position before pinning
    let list = procs_display(app);
    for (i, p) in list.iter().enumerate().skip(off).take(visible) {
        let slot = app.tracked.proc_slot(p.pid);
        let paint = |col: Color| slot.map(track_fg).unwrap_or(col);
        let cells = [
            p.name.clone(),
            p.pid.to_string(),
            fmt_bytes(p.net_recv as f64),
            fmt_bytes(p.net_sent as f64),
            fmt_speed(p.net_rr),
            fmt_speed(p.net_sr),
            fmt_bytes(p.disk_r as f64),
            fmt_bytes(p.disk_w as f64),
        ];
        let mut row = Row::new([
            Cell::from(Span::styled(
                cells[0].clone(),
                Style::new().fg(paint(if p.alive {
                    palette().text
                } else {
                    palette().dim
                })),
            )),
            Cell::from(Span::styled(
                cells[1].clone(),
                Style::new().fg(paint(palette().text)),
            )),
            Cell::from(Span::styled(
                cells[2].clone(),
                Style::new().fg(paint(download().at(0.5))),
            )),
            Cell::from(Span::styled(
                cells[3].clone(),
                Style::new().fg(paint(upload().at(0.5))),
            )),
            Cell::from(Span::styled(
                cells[4].clone(),
                Style::new().fg(paint(download().at(0.5))),
            )),
            Cell::from(Span::styled(
                cells[5].clone(),
                Style::new().fg(paint(upload().at(0.5))),
            )),
            Cell::from(Span::styled(
                cells[6].clone(),
                Style::new().fg(paint(download().at(1.0))),
            )),
            Cell::from(Span::styled(
                cells[7].clone(),
                Style::new().fg(paint(upload().at(1.0))),
            )),
        ])
        .style(match slot {
            Some(sl) => Style::new().bg(track_bg(sl)),
            None => Style::new(),
        });
        if sel == Some(i) {
            row = row.height(2);
            sel_y = Some(inner.y + 1 + (i - off) as u16);
        }
        rows.push(row);
    }
    let header = Row::new(headers).style(dim().add_modifier(Modifier::BOLD));
    // every numeric column is exact; only the process name stretches
    let cols = fit_columns(&[0, 7, 7, 7, 9, 9, 7, 7], 0, 8, 24, inner.width, 1);
    let table = Table::new(rows, cols).header(header).column_spacing(1);
    f.render_widget(table, inner);
    if let (Some(y), Some(si)) = (sel_y, sel) {
        if let Some(p) = list.get(si) {
            if let Some(rect) = overlay_rect(inner, y) {
                draw_selected(f, rect, proc_detail(p, app.lang));
            }
        }
    }
}

/// 进程身份 cmdline:账本优先(linux 起始 /proc、mac proc_pidpath,两侧
/// 同源,与死进程分支一致);账本没有时 linux 再试 /proc 现值。直接读
/// /proc 的旧写法在 mac 上(无 /proc)恒 "-",是跨平台盲区
pub(crate) fn detail_cmd(p: &crate::collect::proc::ProcRow) -> String {
    if let Some(v) = &p.cmdline {
        let s = v.join(" ");
        if !s.is_empty() {
            return s;
        }
    }
    #[cfg(target_os = "linux")]
    if let Ok(b) = std::fs::read(format!("/proc/{}/cmdline", p.pid)) {
        let s: String = b
            .split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        if !s.is_empty() {
            return s;
        }
    }
    "-".to_string()
}

/// two overlay lines for a selected process
pub(crate) fn proc_detail(
    p: &crate::collect::proc::ProcRow,
    lang: crate::config::Lang,
) -> Vec<Line<'static>> {
    let cmd = detail_cmd(p);
    let k = Style::new().fg(palette().dim);
    let dl = download().at(0.5);
    let up = upload().at(0.5);
    let arrows = ['\u{2193}', '\u{2191}'];
    vec![
        Line::from(vec![
            Span::styled(format!(" {} ", p.name), bold(accent())),
            Span::styled(format!("(pid {})   ", p.pid), dim()),
            Span::styled(
                match p.uptime_s {
                    Some(s) => format!("{} {}   ", lang.tr("uptime"), fmt_dur(s)),
                    None => String::new(),
                },
                dim(),
            ),
            Span::styled("net ", k),
            Span::styled(
                format!("{}{}  ", arrows[0], fmt_bytes(p.net_recv as f64)),
                Style::new().fg(dl),
            ),
            Span::styled(
                format!("{}{}   ", arrows[1], fmt_bytes(p.net_sent as f64)),
                Style::new().fg(up),
            ),
            Span::styled("rate ", k),
            Span::styled(
                format!("{}{} ", arrows[0], fmt_speed(p.net_rr)),
                Style::new().fg(dl),
            ),
            Span::styled(
                format!("{}{}", arrows[1], fmt_speed(p.net_sr)),
                Style::new().fg(up),
            ),
            Span::styled("  udp ", k),
            Span::styled(
                format!(
                    "{}Σ{} {}{} ",
                    arrows[0],
                    fmt_bytes(p.udp_recv as f64),
                    arrows[1],
                    fmt_bytes(p.udp_sent as f64)
                ),
                Style::new().fg(dl),
            ),
            Span::styled(
                format!(
                    "{}{}/s {}{}/s",
                    arrows[0],
                    fmt_speed(p.udp_rr),
                    arrows[1],
                    fmt_speed(p.udp_sr)
                ),
                Style::new().fg(up),
            ),
        ]),
        Line::from(vec![
            Span::styled("disk ", k),
            Span::styled(
                format!("\u{3a3}R{} ", fmt_bytes(p.disk_r as f64)),
                Style::new().fg(dl),
            ),
            Span::styled(
                format!("\u{3a3}W{}   ", fmt_bytes(p.disk_w as f64)),
                Style::new().fg(up),
            ),
            Span::styled("rate ", k),
            Span::styled(format!("R{} ", fmt_speed(p.disk_rr)), Style::new().fg(dl)),
            Span::styled(format!("W{}", fmt_speed(p.disk_wr)), Style::new().fg(up)),
            Span::styled("   cmd ", k),
            Span::styled(cmd, text()),
        ]),
    ]
}

pub(crate) fn emit_tree_rows<'a>(
    nodes: &'a [TreeNode],
    prefix: &str,
    depth: usize,
    out: &mut Vec<(&'a TreeNode, String)>,
) {
    let n = nodes.len();
    for (i, node) in nodes.iter().enumerate() {
        let last = i + 1 == n;
        let glyph = if depth == 0 {
            String::new()
        } else if last {
            "└ ".to_string()
        } else {
            "├ ".to_string()
        };
        out.push((node, format!("{prefix}{glyph}{}", node.name)));
        let branch = if last { "  " } else { "│ " };
        let child_prefix = if depth == 0 {
            String::new()
        } else {
            format!("{prefix}{branch}")
        };
        emit_tree_rows(&node.children, &child_prefix, depth + 1, out);
    }
}
