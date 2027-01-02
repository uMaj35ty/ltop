//! 共享小件:标题行、key/word span、滚动条绘制、可读色计算、选中浮层。

use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use super::*;
/// btop-style title: the box word framed as `─┐¹word┌`, then every info
/// segment framed in its own `┐…┌` pair (btop menu-button style), all in
/// border color. Superscript digit + function letters highlighted.
pub(crate) fn title_line(
    badge: usize,
    word: &str,
    key: char,
    pieces: Vec<Vec<Span<'static>>>,
    border: Color,
    focused: bool,
) -> Line<'static> {
    let frame = if focused { hi() } else { border };
    let b = Style::new().fg(frame);
    let mut spans: Vec<Span> = vec![Span::styled("─", b), Span::styled("┐", b)];
    if badge > 0 {
        spans.push(Span::styled(superscript(badge), bold(hi())));
    }
    match word.find(key) {
        Some(pos) => {
            let (head, tail) = word.split_at(pos);
            let (k, tail) = tail.split_at(1);
            spans.push(Span::styled(head.to_string(), bold(palette().title)));
            spans.push(Span::styled(k.to_string(), bold(hi())));
            spans.push(Span::styled(tail.to_string(), bold(palette().title)));
        }
        None => spans.push(Span::styled(word.to_string(), bold(palette().title))),
    }
    spans.push(Span::styled("┌", b));
    for p in pieces {
        // frames chained together by the border line, btop menu style
        spans.push(Span::styled("─", b));
        spans.push(Span::styled("┐", b));
        spans.extend(p);
        spans.push(Span::styled("┌", b));
    }
    Line::from(spans)
}

pub(crate) fn text_s(s: String) -> Span<'static> {
    Span::styled(s, text())
}

pub(crate) fn key_span(k: &str) -> Span<'static> {
    Span::styled(k.to_string(), bold(hi()))
}

/// A function word with its key letter highlighted: `[f]ilter: all`
pub(crate) fn fword(key: char, word: &str, value: &str) -> Vec<Span<'static>> {
    let mut v = Vec::new();
    match word.find(key) {
        Some(pos) => {
            let (head, tail) = word.split_at(pos);
            let (k, tail) = tail.split_at(1);
            v.push(Span::styled(
                head.to_string(),
                Style::new().fg(palette().title),
            ));
            v.push(Span::styled(k.to_string(), bold(hi())));
            v.push(Span::styled(
                tail.to_string(),
                Style::new().fg(palette().title),
            ));
        }
        None => v.push(Span::styled(
            word.to_string(),
            Style::new().fg(palette().title),
        )),
    }
    if !value.is_empty() {
        v.push(Span::styled(
            format!(": {value}"),
            Style::new().fg(palette().title),
        ));
    }
    v
}

/// Unicode superscript digits — the btop-style corner badge look
pub(crate) fn superscript(n: usize) -> String {
    const SUP: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    n.to_string()
        .chars()
        .map(|c| SUP[c.to_digit(10).unwrap_or(0) as usize])
        .collect()
}

// Readable-row kernels: palette-derived only (theme text / theme bg
// anchors), no hardcoded black/white, so they hold across all 72 builtin
// themes and user theme files.

/// nudge a highlight `c` toward the theme bg until the theme text reads on
/// it at WCAG 3:1; keeps the hue, only the luminance moves. Themes without
/// a measurable bg (transparent) pass through
pub(crate) fn readable_bg_over(c: Color, base: Option<Color>, text: Color) -> Color {
    let Some(base) = base else {
        return c;
    };
    if crate::theme::contrast_ratio(c, text) >= 3.0 {
        return c;
    }
    let mut best = c;
    let mut t = 0.1;
    while t <= 0.9 + f32::EPSILON {
        let cand = crate::theme::blend(c, base, t);
        best = cand;
        if crate::theme::contrast_ratio(cand, text) >= 3.0 {
            return cand;
        }
        t += 0.1;
    }
    best
}

/// better-contrasting of the theme's two anchors (text / bg) as fg on `bg`
pub(crate) fn readable_fg_between(bg: Color, text: Color, anchor: Option<Color>) -> Color {
    match anchor {
        Some(a) if crate::theme::contrast_ratio(a, bg) > crate::theme::contrast_ratio(text, bg) => {
            a
        }
        _ => text,
    }
}

/// selection wash over the row background: the download-gradient hue is
/// swept from subtle to strong until it is both visible against the row
/// background and readable under the overlay's own span colors. When the
/// hue itself cannot separate (dark gradient start on a dark theme — the
/// invisible-selection bug), the hue is lifted toward the text color for
/// luminance while keeping its hue, and the sweep retries
pub(crate) fn selection_bg_over(hue: Color, base: Option<Color>, text: Color) -> Color {
    let Some(base) = base else {
        return hue;
    };
    let ok = |c: Color| {
        crate::theme::contrast_ratio(c, base) >= 1.3 && crate::theme::contrast_ratio(c, text) >= 2.2
    };
    for t in [0.15, 0.22, 0.3, 0.4, 0.55] {
        let c = crate::theme::blend(base, hue, t);
        if ok(c) {
            return c;
        }
    }
    let lifted = crate::theme::blend(hue, text, 0.45);
    for t in [0.15, 0.22, 0.3, 0.4, 0.55] {
        let c = crate::theme::blend(base, lifted, t);
        if ok(c) {
            return c;
        }
    }
    crate::theme::blend(base, lifted, 0.55)
}

pub(crate) fn readable_bg(c: Color) -> Color {
    let pal = palette();
    readable_bg_over(c, pal.bg, pal.text)
}

pub(crate) fn readable_fg(bg: Color) -> Color {
    let pal = palette();
    readable_fg_between(bg, pal.text, pal.bg)
}

/// alternating track colours: two distinct theme accents
pub(crate) fn track_bg(slot: usize) -> Color {
    if slot.is_multiple_of(2) {
        download().at(1.0)
    } else {
        upload().at(1.0)
    }
}

pub(crate) fn track_fg(slot: usize) -> Color {
    readable_fg(track_bg(slot))
}

/// Two-line selected-row overlay starting at `y`, clipped to the box interior.
/// The selected row can sit on the frame's bottom edge (bottom-most box, last
/// visible row); unclipped, the overlay's second line would land outside the
/// buffer and panic inside ratatui (observed as "index … (126, 67)" on a
/// 249x67 terminal).
pub(crate) fn overlay_rect(inner: Rect, y: u16) -> Option<Rect> {
    if y < inner.y || y >= inner.bottom() {
        return None; // row not on screen
    }
    Some(Rect {
        x: inner.x,
        y,
        width: inner.width,
        height: 2.min(inner.bottom() - y),
    })
}

/// selection wash for the current palette (see `selection_bg_over`)
pub(crate) fn selection_bg() -> Color {
    let pal = palette();
    selection_bg_over(download().at(0.12), pal.bg, pal.text)
}

/// two-line detail drawn over the selected row
pub(crate) fn draw_selected(f: &mut Frame, rect: Rect, lines: Vec<Line<'static>>) {
    // 选中底 = selection_bg():主题 bg 上扫 download 渐变色相的强度,保证
    // 既与行底可分、又不吞掉 overlay 内 span 的语义色(accent/dim/红绿);
    // 色相本身分不出时向 text 提亮同色相再扫。Paragraph 只铺 bg 不铺 fg,
    // span 各自的显式色全部保留。
    let bgc = selection_bg();
    // wipe the underlying table text first — Paragraph.style only recolors
    // cells, it does not erase the symbols underneath
    f.render_widget(Clear, rect);
    let mut ls: Vec<Line> = lines.into_iter().take(2).collect();
    while ls.len() < 2 {
        ls.push(Line::from(""));
    }
    // 左缘竖条:选中锚点;accent 与选中底拉不开时退到可读前景
    let bar = if crate::theme::contrast_ratio(accent(), bgc) >= 1.6 {
        accent()
    } else {
        readable_fg(bgc)
    };
    let bar_w = 1.min(rect.width);
    f.render_widget(
        Paragraph::new(vec![Line::from("▌"), Line::from("▌")]).style(Style::new().fg(bar).bg(bgc)),
        Rect {
            x: rect.x,
            y: rect.y,
            width: bar_w,
            height: rect.height,
        },
    );
    let rest = Rect {
        x: rect.x + bar_w,
        y: rect.y,
        width: rect.width.saturating_sub(bar_w),
        height: rect.height,
    };
    f.render_widget(Paragraph::new(ls).style(Style::new().bg(bgc)), rest);
}
