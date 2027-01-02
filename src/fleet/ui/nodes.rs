//! ²nodes 节点表:列宽、行渲染、两行选中浮层。

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use unicode_width::UnicodeWidthChar;

use crate::app::fmt_dur;
use crate::fleet::model::NodeSample;
use crate::ui::{
    box_frame, disp_w, draw_scrollbar, draw_selected, fword, overlay_rect, scrollbar_col, text_s,
};

use super::*;
/// nodes 表每列的基础宽度:数字列精确;名称列(首)与 TOP TALKER(末)吃余量
pub(crate) const NODE_COLS: [usize; 7] = [0, 10, 10, 9, 6, 5, 18];
pub(crate) const NODE_HEADERS: [&str; 7] = [
    "NODE",
    "RX/S",
    "TX/S",
    "NET PROCS",
    "CONNS",
    "MS",
    "TOP TALKER",
];
/// 名称列的弹性区间
pub(crate) const NAME_MIN: usize = 12;
pub(crate) const NAME_MAX: usize = 18;

/// nodes 表的列宽(纯函数,只随盒子宽度变,不随内容变——rate 在 "999B/s"
/// 拿保底宽度(12 + 18,恰好是 classic 布局给表留的最小 76 列),再多的
/// 余量先把名称列补到 18,此后全归 TOP TALKER(进程名最长,最吃宽度);
/// 再窄下去 TOP TALKER 按余量收缩到 0,数字列放不下时整列丢弃
/// (见 clip_groups)
pub(crate) fn node_cols(table_w: u16) -> [usize; 7] {
    let gaps = NODE_COLS.len() - 1;
    let fixed: usize = NODE_COLS[1..NODE_COLS.len() - 1].iter().sum();
    let room = (table_w as usize).saturating_sub(gaps + fixed);
    let extra = room.saturating_sub(NAME_MIN + NODE_COLS[6]);
    let name = NAME_MIN + extra.min(NAME_MAX - NAME_MIN);
    [
        name,
        NODE_COLS[1],
        NODE_COLS[2],
        NODE_COLS[3],
        NODE_COLS[4],
        NODE_COLS[5],
        room.saturating_sub(name),
    ]
}

/// 按显示宽度截断(CJK 不会把后面的列顶歪)
pub(crate) fn cut(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out
}

/// 按显示宽度右补空格
pub(crate) fn pad(s: &str, w: usize) -> String {
    let mut t = cut(s, w);
    let used = disp_w(&t);
    if used < w {
        t.push_str(&" ".repeat(w - used));
    }
    t
}

/// 一行表格 = 各单元格按列宽补齐、单空格分隔(表头与数据行同一套排版)。
/// 每列(连同它前面的间隔)是一组:裁剪时列是整体
pub(crate) fn table_groups(
    cells: [Span<'static>; 7],
    cols: &[usize; 7],
) -> Vec<Vec<Span<'static>>> {
    cells
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            let mut g = Vec::with_capacity(2);
            if i > 0 {
                g.push(Span::raw(" "));
            }
            g.push(Span::styled(pad(&c.content, cols[i]), c.style));
            g
        })
        .collect()
}

/// 按显示宽度裁一行(表格版,纯函数):放得下的列整列保留,第一个放不下
/// 的列起全部丢弃——右缘不出半截表头;只有第一列自己就放不下时才硬切
pub(crate) fn clip_groups(groups: Vec<Vec<Span<'static>>>, max_w: usize) -> Line<'static> {
    let mut used = 0usize;
    let mut out: Vec<Span> = Vec::new();
    for (i, g) in groups.into_iter().enumerate() {
        let w: usize = g.iter().map(|s| disp_w(&s.content)).sum();
        if used + w > max_w {
            if i == 0 {
                for s in g {
                    let t = cut(&s.content, max_w - used);
                    used += disp_w(&t);
                    out.push(Span::styled(t, s.style));
                }
            }
            break;
        }
        used += w;
        out.extend(g);
    }
    Line::from(out)
}

/// 按显示宽度裁一行(纯函数):放得下的 span 整段保留;第一个放不下的
/// span 截到余宽并补省略号,其后的 span 丢弃——不在词中间硬切又什么都不说
pub(crate) fn fit(mut spans: Vec<Span<'static>>, max_w: usize) -> Line<'static> {
    let mut used = 0usize;
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    for s in spans.drain(..) {
        let w = disp_w(&s.content);
        if w <= max_w - used {
            used += w;
            out.push(s);
            continue;
        }
        // 余宽至少留 1 列给内容 + 1 列给省略号
        if max_w - used >= 2 {
            out.push(Span::styled(cut(&s.content, max_w - used - 1), s.style));
            out.push(Span::styled("…", dim()));
        }
        break;
    }
    Line::from(out)
}

/// 按显示宽度裁一行(成组版,纯函数):每组 = 一个事实(标签 + 值),要么
/// 整组保留要么整组丢弃,不留 `lan 0…` 这种孤儿片段;第一组放不下时仍
/// 截断 + 省略号(行不空)
pub(crate) fn fit_groups(groups: Vec<Vec<Span<'static>>>, max_w: usize) -> Line<'static> {
    let mut used = 0usize;
    let mut out: Vec<Span> = Vec::new();
    for (i, g) in groups.into_iter().enumerate() {
        let w: usize = g.iter().map(|s| disp_w(&s.content)).sum();
        if used + w > max_w {
            if i == 0 {
                out.extend(fit(g, max_w).spans);
            }
            break;
        }
        used += w;
        out.extend(g);
    }
    Line::from(out)
}

pub(crate) fn cell(s: &str, st: Style) -> Span<'static> {
    Span::styled(crate::sanitize_text(s), st)
}

pub(crate) fn alert_s(s: &str) -> Span<'static> {
    Span::styled(crate::sanitize_text(s), Style::new().fg(alert_end()))
}

/// `1 subnet` / `3 subnets`
pub(crate) fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// 正常节点行的七个单元格(纯函数,全部 sanitize)
pub(crate) fn node_cells(s: &NodeSample, target: &str) -> [Span<'static>; 7] {
    [
        // 连接扫描降级:节点名旁一枚 ⚠(原因在选中浮层/详情里)——0 conns
        // 是采集坏了不是安静,不许看着像健康节点
        cell(
            &if s.degraded.is_some() {
                format!("{target} ⚠")
            } else {
                target.to_string()
            },
            text(),
        ),
        Span::styled(fmt_speed(s.rx), Style::new().fg(download().at(0.5))),
        Span::styled(fmt_speed(s.tx), Style::new().fg(upload().at(0.5))),
        Span::styled(s.procs.to_string(), text()),
        Span::styled(s.conns.to_string(), text()),
        s.latency_ms
            .map(|ms| Span::styled(ms.to_string(), dim()))
            .unwrap_or_else(|| Span::styled("-", dim())),
        s.top
            .as_ref()
            .map(|t| cell(&t.name, text()))
            .unwrap_or_else(|| Span::styled("-", dim())),
    ]
}

/// 节点行(纯函数):正常样本按列排;首轮未回 → 名称 + `…`;失败行不
/// 排列——它没有数字可对齐,整行宽度都给 `⚠ 原因`,放得下时后面跟一句
/// 可操作提示
pub(crate) fn node_line(
    r: Option<&NodeSample>,
    target: &str,
    cols: &[usize; 7],
    width: usize,
) -> Line<'static> {
    let pending = |st: Style| {
        [
            cell(&pad(target, cols[0]), st),
            Span::styled("…", st),
            Span::raw(""),
            Span::raw(""),
            Span::raw(""),
            Span::raw(""),
            Span::raw(""),
        ]
    };
    match r {
        None => clip_groups(table_groups(pending(dim()), cols), width),
        Some(s) => match &s.error {
            Some(fail) => {
                let mut spans = vec![cell(&pad(target, cols[0]), text()), alert_s("⚠ ")];
                spans.push(cell(&fail.head, text()));
                if let Some(h) = &fail.hint {
                    spans.push(Span::styled("   ", dim()));
                    spans.push(cell(h, dim()));
                }
                fit(spans, width)
            }
            None => clip_groups(table_groups(node_cells(s, target), cols), width),
        },
    }
}

/// 选中行的两行浮层(与主 TUI 的 procs/conns 同款交互)。第一行仍是这一
/// 行的表格数据——数字留在各自的表头下面,选中哪台就看得到哪台的数;
/// 第二行是表里放不下的事实,按重要性排,放不下的整段丢弃。失败节点:
/// 第一行原因,第二行可操作提示 + 上次成功距今多久
pub(crate) fn selected_lines(
    view: &UiView,
    target: &str,
    cols: &[usize; 7],
    width: usize,
    zh: bool,
) -> Vec<Line<'static>> {
    let k = Style::new().fg(palette().dim);
    let clean = crate::sanitize_text(target);
    let name = Span::styled(format!(" {clean} "), bold(accent()));
    let sample = view.samples.get(target);
    let Some(s) = sample else {
        return vec![
            fit(
                vec![
                    name,
                    Span::styled(
                        crate::pick_s(zh, "waiting for the first round", "等待第一轮拉取"),
                        dim(),
                    ),
                ],
                width,
            ),
            Line::from(""),
        ];
    };
    if let Some(fail) = s.error.as_ref() {
        let ago = fmt_dur(
            view.now
                .saturating_sub(view.last_ok.get(target).copied().unwrap_or(0)),
        );
        let last = if view.last_ok.contains_key(target) {
            crate::pick_s(
                zh,
                &format!("last ok {ago} ago"),
                &format!("上次成功于 {ago} 前"),
            )
        } else {
            crate::pick_s(zh, "no successful round yet", "还没有成功轮次")
        };
        // 提示是重点(放不下才截断 + 省略号);"上次成功"放不下就整组丢
        let mut groups: Vec<Vec<Span>> = Vec::new();
        if let Some(h) = &fail.hint {
            groups.push(vec![Span::styled(
                format!(" {}", crate::sanitize_text(h)),
                dim(),
            )]);
        }
        groups.push(vec![Span::raw("   "), Span::styled(last, text())]);
        return vec![
            fit(vec![name, alert_s("⚠ "), cell(&fail.head, text())], width),
            fit_groups(groups, width),
        ];
    }
    let mut cells = node_cells(s, target);
    cells[0] = Span::styled(clean.clone(), bold(accent()));
    // 浮层画在锚点竖条右侧(比表行右移一列):名称列让出一列,后面的
    // 数字字段才能逐列对齐表头("数字留在各自的表头下面")
    let mut overlay_cols = *cols;
    overlay_cols[0] = overlay_cols[0].saturating_sub(1);
    let mut groups: Vec<Vec<Span>> = Vec::new();
    // 连接扫描降级:表格行只有一枚 ⚠,原因在这里说全(与 eBPF 缺席的
    // udp 行同一句式)
    if let Some(err) = &s.degraded {
        groups.push(vec![Span::styled(
            crate::pick_s(
                zh,
                &format!("conn scan degraded: {err}"),
                &format!("连接扫描降级:{err}"),
            ),
            dim(),
        )]);
    }
    let host = crate::sanitize_text(&s.hostname);
    if !host.is_empty() && host != clean {
        groups.push(vec![Span::styled(format!("({host})  "), dim())]);
    }
    if let Some(r) = view.raws.get(target) {
        groups.push(vec![Span::styled(
            format!(
                "{} · {} · ltop {}",
                crate::sanitize_text(&r.meta.os),
                crate::sanitize_text(&r.meta.arch),
                crate::sanitize_text(&r.meta.version)
            ),
            dim(),
        )]);
        groups.push(vec![
            Span::styled("   iface ", k),
            cell(&r.net.selected, text()),
        ]);
    }
    if let Some(r) = view.raws.get(target) {
        let dl = Style::new().fg(download().at(0.5));
        let up = Style::new().fg(upload().at(0.5));
        groups.push(vec![
            Span::styled("   lan ", k),
            text_s(format!(
                "{} · {} · {}",
                count(r.lan.subnets.len(), "subnet", "subnets"),
                count(r.lan.gateways.len(), "gateway", "gateways"),
                count(r.lan.neighbours.len(), "host", "hosts"),
            )),
        ]);
        groups.push(vec![
            Span::styled("   disk Σ ", k),
            Span::styled(format!("↓{}", fmt_bytes(r.disk.session_read as f64)), dl),
            Span::styled(format!(" ↑{}", fmt_bytes(r.disk.session_write as f64)), up),
        ]);
        groups.push(vec![
            Span::styled("   udp ", k),
            text_s(if r.meta.udp_helper {
                "on".to_string()
            } else {
                "off".to_string()
            }),
        ]);
    }
    // top 的名字已经在表格行里;这里补的是它的速率(最不重要,排最后)
    if let Some(t) = s.top.as_ref() {
        groups.push(vec![
            Span::styled("   top ", k),
            cell(&t.name, text()),
            Span::styled(format!(" {}", fmt_speed(t.bps)), dim()),
        ]);
    }
    // 事实行末尾留两格空白:最后一段刚好填满时也不贴着右边的框线
    vec![
        clip_groups(table_groups(cells, &overlay_cols), width),
        fit_groups(groups, width.saturating_sub(2)),
    ]
}

/// ²nodes:节点表;选中行两行浮层;溢出时右缘画 btop 式滚动条;标题带
/// 排序模式与 `+N` 隐藏行提示
pub(crate) fn draw_nodes(f: &mut Frame, area: Rect, view: &UiView, ui: &mut UiState, zh: bool) {
    let focused = ui.is_focused(BOX_NODES);
    let displayed = sorted_order(&view.order, &view.samples, ui.sort);
    let len = displayed.len();
    let cap = rows_capacity(area.height);
    // 与命中换算(node_at)同一个选中口径:未持焦 = 无选中 = 全表单行高
    let sel = nodes_sel(ui, &displayed);
    let off = follow(ui.scroll[BOX_NODES], sel, len, cap);
    ui.scroll[BOX_NODES] = off;
    let shown = rows_end(off, sel, len, cap);
    let mut rest = vec![fword('r', "order", ui.sort.label())];
    if shown < len {
        rest.push(vec![text_s(format!("+{}", len - shown))]);
    }
    let inner = box_frame(
        f,
        area,
        box_title(area, BOX_NODES + 1, "nodes", rest, border_lan(), focused),
        border_lan(),
        focused,
    );
    if inner.width < 4 || inner.height < 2 {
        return;
    }
    // 实际画出的行数(选中浮层占两行时比 cap 少一):滚动条据它判断溢出,
    // len==cap 且浮层激活时 +N 提示与滚动条要同时出现
    let visible = shown.saturating_sub(off).max(1);
    let bar = scrollbar_col(inner, len, visible);
    let table_w = inner.width - u16::from(bar.is_some());
    let cols = node_cols(table_w);
    let width = table_w as usize;
    let row = |y: u16| Rect {
        x: inner.x,
        y,
        width: table_w,
        height: 1,
    };

    // 末列窄到放不下 "TOP TALKER" 时退成 "TOP",再窄就不写
    let mut header =
        NODE_HEADERS.map(|h| Span::styled(h.to_string(), dim().add_modifier(Modifier::BOLD)));
    if cols[6] < NODE_HEADERS[6].len() {
        header[6] = Span::styled(
            if cols[6] >= 3 {
                "TOP".to_string()
            } else {
                String::new()
            },
            dim().add_modifier(Modifier::BOLD),
        );
    }
    f.render_widget(
        Paragraph::new(clip_groups(table_groups(header, &cols), width)),
        row(inner.y),
    );
    let mut y = inner.y + 1;
    let mut sel_rect = None;
    for (i, t) in displayed.iter().enumerate().take(shown).skip(off) {
        if Some(i) == sel {
            sel_rect = overlay_rect(inner, y);
            y += 2;
        } else {
            f.render_widget(
                Paragraph::new(node_line(view.samples.get(t), t, &cols, width)),
                row(y),
            );
            y += 1;
        }
        if y >= inner.bottom() {
            break;
        }
    }
    if let (Some(r), Some(si)) = (sel_rect, sel) {
        if let Some(t) = displayed.get(si) {
            // 左缘一列是选中锚点竖条
            let w = r.width.saturating_sub(1) as usize;
            draw_selected(f, r, selected_lines(view, t, &cols, w, zh));
        }
    }
    if let Some(col) = bar {
        draw_scrollbar(f, col, len, off, visible);
    }
}
