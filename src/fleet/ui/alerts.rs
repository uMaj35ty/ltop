//! ³alerts 活跃告警盒:展示序、行渲染、详情弹窗。

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::{fmt_dur, local_time_str_at};
use crate::ui::{box_frame, draw_scrollbar, scrollbar_col_at, selection_bg};

use super::*;
/// 活跃告警的展示序:先按节点再按规则,同一节点的告警挨在一起
pub fn alert_rows(view: &UiView) -> Vec<crate::fleet::alerts::AlertActive> {
    // active() 已按 (target, rule) 排好序,这里只做克隆(单一排序点)
    view.alerts.clone()
}

/// ³alerts:活跃告警,按节点再按规则排序;有告警时边框转 alert 色
pub(crate) fn draw_alerts(f: &mut Frame, area: Rect, view: &UiView, ui: &mut UiState, zh: bool) {
    let sorted = alert_rows(view);
    let n = sorted.len();
    let border = if n > 0 { alert_end() } else { border_disk() };
    let focused = ui.is_focused(BOX_ALERTS);
    let count = Span::styled(
        format!("{n} active"),
        if n > 0 { bold(alert_end()) } else { text() },
    );
    let inner = box_frame(
        f,
        area,
        box_title(
            area,
            BOX_ALERTS + 1,
            "alerts",
            vec![vec![count]],
            border,
            focused,
        ),
        border,
        focused,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if n == 0 {
        let note = crate::pick_s(
            zh,
            "no active alerts — rules live in ~/.config/ltop/fleet.conf",
            "没有活跃告警——规则写在 ~/.config/ltop/fleet.conf",
        );
        let l = fit(
            vec![Span::raw(" "), cell(&note, dim())],
            inner.width as usize,
        );
        f.render_widget(Paragraph::new(l), inner);
        return;
    }
    // 选中模型:³alerts 持焦时 ↑↓ 选中行(锚 key 防跳行),enter 开详情;
    // 未选时自动选第一行。行内富化 = 行尾 dim 现状话术(放不下整段丢)
    let sel_key = if focused && ui.sel_alert.is_none() {
        ui.sel_alert = sorted.first().map(|a| a.key.clone());
        ui.sel_alert.clone()
    } else {
        ui.sel_alert.clone()
    };
    let mut sel_idx = sel_key.and_then(|k| sorted.iter().position(|a| a.key == k));
    // 选中键失效(告警已解除,键不在列表里)≠"没选":无高亮、Enter 静默
    // 无效的死键。持焦时重新锚到首行并回写,键照旧随列表存续
    if focused && sel_idx.is_none() {
        ui.sel_alert = sorted.first().map(|a| a.key.clone());
        sel_idx = if ui.sel_alert.is_some() {
            Some(0)
        } else {
            None
        };
    }
    // 滚动几何与鼠标命中(alert_at)同源:一行一告警的钳制
    let (n, off, vis) = alerts_geom(ui, view, inner);
    ui.scroll[BOX_ALERTS] = off;
    let bar = scrollbar_col_at(inner, n, vis, 0);
    let text_w = (inner.width - u16::from(bar.is_some())) as usize;
    let lines: Vec<Line> = sorted
        .iter()
        .enumerate()
        .skip(off)
        .take(vis)
        .map(|(i, a)| {
            let mut spans = alert_line(&a.rule, &a.target).spans;
            if !a.message.is_empty() {
                spans.push(Span::styled(
                    format!(" ({})", crate::sanitize_text(&a.message)),
                    dim(),
                ));
            }
            let mut l = fit(spans, text_w);
            if focused && sel_idx == Some(i) {
                // 单行高亮(条状盒用两行浮层太占地):选中底 + 加粗
                let hl = Style::new().bg(selection_bg()).add_modifier(Modifier::BOLD);
                for sp in l.spans.iter_mut() {
                    sp.style = sp.style.patch(hl);
                }
            }
            l
        })
        .collect();
    f.render_widget(
        Paragraph::new(lines),
        Rect {
            x: inner.x,
            y: inner.y,
            width: inner.width - u16::from(bar.is_some()),
            height: inner.height,
        },
    );
    if let Some(col) = bar {
        draw_scrollbar(f, col, n, off, vis);
    }
}

/// ³alerts 的告警详情弹窗:规则/节点/触发时刻与持续/现状话术/重提与
/// 冷却档位,enter 跳该节点的详情。告警被解除后自动关闭(弹窗里的
/// 事实必须还成立)
pub(crate) fn draw_alert_detail(
    f: &mut Frame,
    area: Rect,
    view: &UiView,
    ui: &mut UiState,
    key: &str,
    zh: bool,
) -> u16 {
    let Some(a) = view.alerts.iter().find(|a| a.key == key) else {
        ui.alert_detail = None;
        return 0;
    };
    let since_str = local_time_str_at(a.since);
    let held = view.now.saturating_sub(a.since);
    // 冷却基数与引擎同源(fleet::alerts::COOLDOWN_BASE_S),不硬编码
    let cooldown = crate::fleet::alerts::COOLDOWN_BASE_S << a.refires.min(4);
    let last_sent = a
        .last_sent
        .map(local_time_str_at)
        .unwrap_or_else(|| crate::pick_s(zh, "—", "—"));
    let label = |l: &str, v: String| -> Line<'static> {
        Line::from(vec![
            Span::styled(format!(" {l:<6} "), dim()),
            Span::styled(v, text()),
        ])
    };
    let mut lines = vec![
        label(
            &crate::pick_s(zh, "rule", "规则"),
            crate::sanitize_text(&a.rule),
        ),
        label(
            &crate::pick_s(zh, "node", "节点"),
            crate::sanitize_text(&a.target),
        ),
        label(
            &crate::pick_s(zh, "fired", "触发"),
            format!("{since_str} · {}", fmt_dur(held)),
        ),
    ];
    if !a.message.is_empty() {
        lines.push(label(
            &crate::pick_s(zh, "now", "现状"),
            crate::sanitize_text(&a.message),
        ));
    }
    lines.push(label(
        &crate::pick_s(zh, "notify", "通知"),
        format!(
            "{} × {} · {} {}",
            crate::pick_s(zh, "refires", "重提"),
            a.refires,
            crate::pick_s(zh, "cooldown", "冷却"),
            fmt_dur(cooldown)
        ),
    ));
    lines.push(label(&crate::pick_s(zh, "last", "上次"), last_sent));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!(
            " {}",
            crate::pick_s(
                zh,
                "enter node detail · esc close",
                "enter 节点详情 · esc 关闭"
            )
        ),
        dim(),
    )));
    popup(
        f,
        area,
        &crate::pick_s(zh, "alert", "告警"),
        lines,
        64,
        ui.alert_detail_scroll,
        ui,
    )
}

pub(crate) fn alert_line(rule: &str, target: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(" ⚠ ", Style::new().fg(alert_end())),
        Span::styled(crate::sanitize_text(rule), text()),
        Span::styled(" — ", dim()),
        Span::styled(crate::sanitize_text(target), Style::new().fg(accent())),
    ])
}
