//! 节点详情弹窗:字段抽取、布局、命中测试、换行打包。

use std::sync::atomic::{AtomicBool, AtomicU16};

use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;

use crate::app::{App, BOX_CONNS, BOX_PROCS};
use crate::collect::conn::sock_str;

use super::*;
/// detail 弹窗字段值的配色层级:Text=正文,Dl/Up=收发色(与 NET 盒图表
/// 同色彩语言),Accent=名字,Hi=状态徽章
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ValStyle {
    Text,
    Dl,
    Up,
    Accent,
    Hi,
}

/// detail 弹窗的字段分组:(组标题, 字段组);空标题 = 首组(无标题行)
pub(crate) type FieldGroup = (&'static str, Vec<(Field, ValStyle)>);

pub(crate) fn val_style(s: ValStyle) -> Style {
    match s {
        ValStyle::Text => text(),
        ValStyle::Dl => Style::new().fg(download().at(0.5)),
        ValStyle::Up => Style::new().fg(upload().at(0.5)),
        ValStyle::Accent => Style::new().fg(accent()),
        ValStyle::Hi => Style::new().fg(hi()),
    }
}

pub(crate) fn proc_status_fields(
    p: &crate::collect::proc::ProcRow,
    lang: crate::config::Lang,
) -> Vec<Field> {
    let mut out: Vec<Field> = Vec::new();
    let pid = p.pid;
    // explicit running/exited banner first — the whole point of the field
    out.push((
        "state",
        if p.alive {
            lang.tr("running").into()
        } else {
            lang.tr("exited").into()
        },
    ));
    if !p.alive {
        // the ledger keeps exited processes; say so instead of showing empty
        // live fields
        if let Some(cmd) = &p.cmdline {
            out.push(("cmd", cmd.join(" ")));
            out.push(("start", lang.tr("restarts_cmd").replace("{cmd}", &cmd[0])));
        }
        return out;
    }
    // uid/kstate/threads/VmRSS 来自 /proc/{pid}/status:linux 专属数据面
    // (mac 没有 procfs,macproc 也未提供等价)——与下面 exe/cwd 同款成
    // 对门控,mac 缺这几组是声明过的平台差,不是静默读失败
    #[cfg(target_os = "linux")]
    if let Ok(st) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
        let pick = |key: &str, label: &'static str| -> Option<Field> {
            st.lines()
                .find(|l| l.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1))
                .map(|v| (label, v.to_string()))
        };
        if let Some(f) = pick("Uid:", "uid") {
            out.push(f);
        }
        if let Some(f) = pick("State:", "kstate") {
            out.push(f);
        }
        if let Some(f) = pick("Threads:", "threads") {
            out.push(f);
        }
        if let Some(f) = pick("VmRSS:", "rss") {
            out.push((f.0, format!("{} kB", f.1)));
        }
    }
    // exe/cwd:linux 读 /proc 符号链接;mac 走 libproc(proc_pidpath 即
    // exe 路径,cwd 经 PROC_PIDVNODEPATHINFO)
    #[cfg(target_os = "linux")]
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "-".into());
    #[cfg(target_os = "macos")]
    let exe = crate::collect::macproc::cmdline(pid)
        .and_then(|v| v.into_iter().next())
        .unwrap_or_else(|| "-".into());
    out.push(("exe", exe));
    #[cfg(target_os = "linux")]
    let cwd = std::fs::read_link(format!("/proc/{pid}/cwd"))
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "-".into());
    #[cfg(target_os = "macos")]
    let cwd = crate::collect::macproc::proc_cwd(pid).unwrap_or_else(|| "-".into());
    out.push(("cwd", cwd));
    // 活进程 cmd:数据源同 detail_cmd(账本优先,mac 由 proc_pidpath 填
    // 充;旧写法直读 /proc 在 mac 恒失败,字段反而只有死进程有)
    let cmd = detail_cmd(p);
    if cmd != "-" {
        out.push(("cmd", cmd));
    }
    out
}

/// detail 弹窗的字段数据(渲染、游标计数、复制取值三处同源)
pub(crate) struct DetailData {
    groups: Vec<FieldGroup>,
    pid: Option<u32>,
    tracked: bool,
    gone: String,
    start_hint: bool,
}

pub(crate) fn detail_data(app: &App, box_idx: usize, id: u64) -> DetailData {
    let mut pid: Option<u32> = None;
    let mut tracked = false;
    let mut groups: Vec<FieldGroup> = Vec::new();
    let mut gone = String::new();
    let mut start_hint = false;
    match box_idx {
        BOX_PROCS => {
            if let Some(p) = app.proc.procs.iter().find(|p| p.pid as u64 == id) {
                pid = Some(p.pid);
                tracked = app.tracked.proc_slot(p.pid).is_some();
                // resident hint: s starts an exited process, restarts a live one
                start_hint = p.cmdline.is_some();
                let mut identity: Vec<(Field, ValStyle)> = vec![
                    (("name", p.name.clone()), ValStyle::Accent),
                    (("pid", p.pid.to_string()), ValStyle::Text),
                ];
                identity.extend(
                    proc_status_fields(p, app.lang)
                        .into_iter()
                        .map(|f| (f, ValStyle::Text)),
                );
                let traffic = vec![
                    (
                        ("net \u{3a3}\u{2193}", fmt_bytes(p.net_recv as f64)),
                        ValStyle::Dl,
                    ),
                    (
                        ("net \u{3a3}\u{2191}", fmt_bytes(p.net_sent as f64)),
                        ValStyle::Up,
                    ),
                    (("net \u{2193}/s", fmt_speed(p.net_rr)), ValStyle::Dl),
                    (("net \u{2191}/s", fmt_speed(p.net_sr)), ValStyle::Up),
                ];
                let disk = vec![
                    (
                        ("disk \u{3a3}R", fmt_bytes(p.disk_r as f64)),
                        ValStyle::Text,
                    ),
                    (
                        ("disk \u{3a3}W", fmt_bytes(p.disk_w as f64)),
                        ValStyle::Text,
                    ),
                    (("disk R/s", fmt_speed(p.disk_rr)), ValStyle::Text),
                    (("disk W/s", fmt_speed(p.disk_wr)), ValStyle::Text),
                ];
                groups = vec![("", identity), ("traffic", traffic), ("disk", disk)];
            } else {
                gone = format!("process {id} is gone");
            }
        }
        BOX_CONNS => {
            if let Some(c) = app.conn.conns.iter().find(|c| c.inode == id) {
                pid = c.pid;
                tracked = app.tracked.conn_slot(c.inode).is_some();
                let (state, state_st) = if c.is_listen() {
                    ("LISTEN", ValStyle::Hi)
                } else if c.is_tcp() {
                    ("ESTAB", ValStyle::Dl)
                } else {
                    ("UDP", ValStyle::Accent)
                };
                let proto = if c.is_tcp() { "tcp" } else { "udp" };
                let mut identity: Vec<(Field, ValStyle)> = vec![(
                    (
                        "name",
                        c.proc.clone().unwrap_or_else(|| app.conn.user_name(c.uid)),
                    ),
                    ValStyle::Accent,
                )];
                if let Some(p) = c.pid {
                    identity.push((("pid", p.to_string()), ValStyle::Text));
                }
                identity.push((("user", app.conn.user_name(c.uid)), ValStyle::Text));
                let conn = vec![
                    (("proto", proto.to_string()), ValStyle::Text),
                    (("state", state.to_string()), state_st),
                    (("local", sock_str(&c.local)), ValStyle::Text),
                    (("remote", sock_str(&c.remote)), ValStyle::Text),
                    (("inode", c.inode.to_string()), ValStyle::Text),
                ];
                let traffic = vec![
                    (
                        ("net \u{2193}", fmt_bytes(c.bytes_recv as f64)),
                        ValStyle::Dl,
                    ),
                    (
                        ("net \u{2191}", fmt_bytes(c.bytes_sent as f64)),
                        ValStyle::Up,
                    ),
                    (("net \u{2193}/s", fmt_speed(c.rate_recv)), ValStyle::Dl),
                    (("net \u{2191}/s", fmt_speed(c.rate_sent)), ValStyle::Up),
                ];
                groups = vec![("", identity), ("connection", conn), ("traffic", traffic)];
            } else {
                gone = format!("connection {id} is gone");
            }
        }
        _ => {}
    }
    DetailData {
        groups,
        pid,
        tracked,
        gone,
        start_hint,
    }
}

/// detail 弹窗的字段总数(游标上界)
pub fn detail_field_count(app: &App, box_idx: usize, id: u64) -> usize {
    detail_data(app, box_idx, id)
        .groups
        .iter()
        .map(|(_, fs)| fs.len())
        .sum()
}

/// 第 detail_sel 个字段的值(y 复制的内容)
pub fn detail_selected_value(app: &App, box_idx: usize, id: u64) -> Option<String> {
    let d = detail_data(app, box_idx, id);
    let mut flat = d
        .groups
        .iter()
        .flat_map(|(_, fs)| fs.iter())
        .map(|((_, v), _)| v.clone());
    flat.nth(app.detail_sel)
}

/// `inner`/`values` 仅测试读(渲染走 field_rows/hint_lines)
#[allow(dead_code)]
pub struct DetailLayout {
    pub popup: Rect,
    pub inner: Rect,
    pub fields_h: u16,
    pub hints_y: u16,
    pub hint_lines: Vec<String>,
    pub scroll: usize,
    pub sel: usize,
    /// 每个字段的行区间(起始行, 行数)——渲染高亮与鼠标命中共用
    pub field_rows: Vec<(usize, usize)>,
    /// 每个字段的完整值(复制用)
    pub values: Vec<String>,
}

/// detail 弹窗的几何与字段行映射——渲染与鼠标命中测试的单一事实源
pub(crate) fn detail_layout(
    app: &App,
    box_idx: usize,
    id: u64,
    area: Rect,
    sel: usize,
) -> DetailLayout {
    let width = 92.min(area.width);
    let DetailContent {
        field_rows,
        values,
        n_lines,
        hint_lines,
        hints_h,
    } = detail_content(app, box_idx, id, width);
    let h = (n_lines as u16 + 4).min(area.height);
    let popup = centered(area, width, h);
    let inner = Rect {
        x: popup.x + 1,
        y: popup.y + 1,
        width: popup.width.saturating_sub(2),
        height: popup.height.saturating_sub(2),
    };
    let hints_y = inner.bottom().saturating_sub(hints_h);
    let fields_h = hints_y.saturating_sub(inner.y);
    let sel = sel.min(field_rows.len().saturating_sub(1));
    let (s0, n0) = field_rows.get(sel).copied().unwrap_or((0, 1));
    let vis = fields_h as usize;
    let scroll = (s0 + n0).saturating_sub(vis);

    DetailLayout {
        popup,
        inner,
        fields_h,
        hints_y,
        hint_lines,
        scroll,
        sel,
        field_rows,
        values,
    }
}

/// 弹窗内容里与位置无关的部分
pub(crate) struct DetailContent {
    /// 每个字段的行区间(起始行, 行数)
    field_rows: Vec<(usize, usize)>,
    /// 每个字段的完整值(复制用)
    values: Vec<String>,
    /// 总行数(含 gone 行/组标题/空行)
    n_lines: usize,
    hint_lines: Vec<String>,
    hints_h: u16,
}

/// 渲染与鼠标命中测试共用,保证两视图永不漂移
pub(crate) fn detail_content(app: &App, box_idx: usize, id: u64, width: u16) -> DetailContent {
    let DetailData {
        groups,
        pid,
        tracked,
        gone,
        start_hint,
    } = detail_data(app, box_idx, id);
    let track_hint = if tracked {
        app.lang.tr("hint_track_on")
    } else {
        app.lang.tr("hint_track_off")
    };
    let mut hints = vec![
        track_hint.to_string(),
        app.lang.tr("hint_copy").to_string(),
        app.lang.tr("hint_close").to_string(),
    ];
    if let Some(p) = pid {
        hints.insert(2, app.lang.tr("hint_kill").replace("{p}", &p.to_string()));
    }
    if start_hint {
        hints.insert(2, app.lang.tr("hint_start").to_string());
    }

    let lbl_w = groups
        .iter()
        .flat_map(|(_, fs)| fs.iter())
        .map(|((l, _), _)| disp_w(l))
        .max()
        .unwrap_or(0);
    let inner_w = width.saturating_sub(2) as usize;
    let chunk_w = inner_w.saturating_sub(lbl_w + 4).max(10);
    let n_lines: usize = gone.len().min(1)
        + groups
            .iter()
            .map(|(title, fs)| {
                let head = if title.is_empty() { 0 } else { 2 };
                head + fs
                    .iter()
                    .map(|((_, v), _)| wrap_chunks(v, chunk_w).len())
                    .sum::<usize>()
            })
            .sum::<usize>();

    let mut lines = 0usize;
    let mut field_rows: Vec<(usize, usize)> = Vec::new();
    let mut values: Vec<String> = Vec::new();
    if !gone.is_empty() {
        lines += 1;
    }
    for (title, fields) in &groups {
        if !title.is_empty() {
            lines += 2; // 空行 + 组标题(不计入字段游标)
        }
        for ((_, value), _) in fields {
            let start = lines;
            let count = wrap_chunks(value, chunk_w).len();
            lines += count;
            field_rows.push((start, count));
            values.push(value.clone());
        }
    }
    let hint_lines = pack_rows(&hints, width.saturating_sub(2) as usize);
    let hints_h = hint_lines.len() as u16;
    DetailContent {
        field_rows,
        values,
        n_lines,
        hint_lines,
        hints_h,
    }
}

/// 鼠标命中:弹窗某行对应什么。几何直接读渲染时缓存的弹窗矩形(与屏幕上
/// 真实位置零漂移),col 不参与(字段行整行可点)。
pub enum DetailHit {
    /// 字段行:(游标索引, 字段完整值)
    Field(usize, String),
    /// 弹窗内的非字段行(组标题/空行)
    Heading,
    /// 弹窗外
    Outside,
}

pub fn detail_hit_test(app: &App, box_idx: usize, id: u64, row: u16) -> DetailHit {
    if !DETAIL_VALID.load(Relaxed) {
        return DetailHit::Outside; // 打开 detail 后还没渲染过一帧
    }
    let y = DETAIL_Y.load(Relaxed);
    let h = DETAIL_H.load(Relaxed);
    if row < y || row >= y + h {
        return DetailHit::Outside; // 弹窗外
    }
    let inner_y = y + 1; // 上边框
    let fields_h = DETAIL_FIELDS_H.load(Relaxed);
    if row < inner_y || row >= inner_y + fields_h {
        return DetailHit::Heading; // 边框/空行/hint 行
    }
    let all_y = (row - inner_y) as usize + DETAIL_SCROLL.load(Relaxed) as usize;
    let width = DETAIL_W.load(Relaxed);
    let DetailContent {
        field_rows, values, ..
    } = detail_content(app, box_idx, id, width);
    for (i, (start, count)) in field_rows.iter().enumerate() {
        if all_y >= *start && all_y < start + count {
            return DetailHit::Field(i, values[i].clone());
        }
    }
    DetailHit::Heading
}

// detail 弹窗实际渲染几何的缓存:鼠标命中测试直接用它,避免用全屏尺寸
// 复算 centered 时与主区(少 footer 一行)产生半行级取整偏差
pub(crate) static DETAIL_Y: AtomicU16 = AtomicU16::new(0);
pub(crate) static DETAIL_H: AtomicU16 = AtomicU16::new(0);
pub(crate) static DETAIL_W: AtomicU16 = AtomicU16::new(0);
pub(crate) static DETAIL_FIELDS_H: AtomicU16 = AtomicU16::new(0);
pub(crate) static DETAIL_SCROLL: AtomicU16 = AtomicU16::new(0);
pub(crate) static DETAIL_VALID: AtomicBool = AtomicBool::new(false);

pub(crate) fn draw_detail_popup(f: &mut Frame, area: Rect, app: &App, box_idx: usize, id: u64) {
    let DetailData { groups, gone, .. } = detail_data(app, box_idx, id);
    let l = detail_layout(app, box_idx, id, area, app.detail_sel);
    // 缓存实际渲染几何:鼠标命中测试(detail_hit_test)据此定位,与屏幕零漂移
    DETAIL_Y.store(l.popup.y, Relaxed);
    DETAIL_H.store(l.popup.height, Relaxed);
    DETAIL_W.store(l.popup.width, Relaxed);
    DETAIL_FIELDS_H.store(l.fields_h, Relaxed);
    DETAIL_SCROLL.store(l.scroll as u16, Relaxed);
    DETAIL_VALID.store(true, Relaxed);

    f.render_widget(Clear, l.popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .style(Style::new().bg(bg().unwrap_or(Color::Reset)))
        .border_style(Style::new().fg(hi()))
        .title(title_line(0, "detail", '\0', vec![], hi(), true));
    let inner = block.inner(l.popup);
    f.render_widget(block, l.popup);

    // rows re-rendered with the shared layout's metrics (label width + wrap)
    let lbl_w = groups
        .iter()
        .flat_map(|(_, fs)| fs.iter())
        .map(|((l, _), _)| disp_w(l))
        .max()
        .unwrap_or(0);
    let chunk_w = (l.popup.width.saturating_sub(2) as usize)
        .saturating_sub(lbl_w + 4)
        .max(10);
    let mut all: Vec<Line> = Vec::new();
    if !gone.is_empty() {
        all.push(Line::from(Span::styled(format!(" {gone}"), dim())));
    }
    for (title, fields) in &groups {
        if !title.is_empty() {
            all.push(Line::from(""));
            all.push(Line::from(Span::styled(
                format!(" \u{2500}\u{2500} {title} \u{2500}\u{2500}"),
                bold(hi()),
            )));
        }
        for ((label, value), st) in fields {
            for (i, chunk) in wrap_chunks(value, chunk_w).into_iter().enumerate() {
                let indent = if i == 0 {
                    format!(" {:<lbl_w$}  ", label)
                } else {
                    format!(" {:<lbl_w$}  ", "")
                };
                let vspan = if *st == ValStyle::Accent {
                    Span::styled(chunk, bold(accent()))
                } else {
                    Span::styled(chunk, val_style(*st))
                };
                all.push(Line::from(vec![Span::styled(indent, dim()), vspan]));
            }
        }
    }
    let hl_bg = download().at(0.12);
    let lines_with_cursor: Vec<Line> = all
        .into_iter()
        .enumerate()
        .map(|(li, line)| {
            let in_field = l
                .field_rows
                .get(l.sel)
                .is_some_and(|(start, count)| li >= *start && li < start + count);
            if !in_field {
                return line;
            }
            let bar = if li == l.field_rows[l.sel].0 {
                "▸"
            } else {
                " "
            };
            let mut spans = vec![Span::styled(bar, Style::new().fg(accent()).bg(hl_bg))];
            spans.extend(line.spans.into_iter().map(|mut sp| {
                sp.style = sp.style.bg(hl_bg);
                sp
            }));
            Line::from(spans)
        })
        .collect();
    let skipped: Vec<Line> = lines_with_cursor
        .iter()
        .skip(l.scroll)
        .take(l.fields_h as usize)
        .cloned()
        .collect();
    f.render_widget(
        Paragraph::new(skipped),
        Rect {
            x: inner.x,
            y: inner.y,
            width: inner.width,
            height: l.fields_h,
        },
    );
    f.render_widget(
        Paragraph::new(
            l.hint_lines
                .into_iter()
                .map(|x| Line::from(Span::styled(x, bold(hi()))))
                .collect::<Vec<_>>(),
        ),
        Rect {
            x: inner.x,
            y: l.hints_y,
            width: inner.width,
            height: l.popup.bottom().saturating_sub(1).saturating_sub(l.hints_y),
        },
    );
}

/// greedy line packing: join `items` with three spaces, breaking to a new
/// row only between items when the width would overflow
pub(crate) fn pack_rows(items: &[String], w: usize) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    let mut cur = String::new();
    for it in items {
        let sep = if cur.is_empty() { "" } else { "   " };
        if !cur.is_empty() && disp_w(&cur) + 3 + disp_w(it) > w {
            rows.push(std::mem::take(&mut cur));
        } else {
            cur.push_str(sep);
        }
        cur.push_str(it);
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    rows.into_iter().map(|r| format!(" {r}")).collect()
}

/// split `s` into display chunks of at most `w` terminal columns
/// (CJK 双宽按 unicode-width 计,中文命令行/路径折行不再超宽)
pub(crate) fn wrap_chunks(s: &str, w: usize) -> Vec<String> {
    if w == 0 {
        return vec![s.to_string()];
    }
    if disp_w(s) <= w {
        return vec![s.to_string()];
    }
    use unicode_width::UnicodeWidthStr;
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for c in s.chars() {
        let cw = UnicodeWidthStr::width(c.to_string().as_str());
        if cur_w + cw > w && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        cur.push(c);
        cur_w += cw;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}
