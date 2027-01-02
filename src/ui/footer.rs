//! footer:键位提示行与菜单态。

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::{local_time_str, App};
use crate::config::Lang;

use super::*;
/// footer 按键统一样式:[键] hi_fg + 标签 dim,主页与搜索栏共用
pub(crate) fn footer_key(k: &str, label: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled(format!("[{k}]"), Style::new().fg(hi())),
        Span::styled(format!(" {label}  "), dim()),
    ]
}

/// 终端显示宽度(CJK 与全角字符双宽):弹窗布局宽度一律按它算——按字符数
/// 计算会把中文面板撑出边界,内容被整列裁掉
pub(crate) fn disp_w(s: &str) -> usize {
    use unicode_width::UnicodeWidthStr;
    UnicodeWidthStr::width(s)
}

pub(crate) fn draw_footer(f: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::horizontal([Constraint::Min(0), Constraint::Length(9)]).split(area);
    let key = |k: &str, label: &str| footer_key(k, label);
    let lang = app.lang;
    let mut spans: Vec<Span> = vec![Span::styled(" ", dim())];
    if app.paused {
        spans.push(Span::styled(
            format!(" ⏸ {} ", app.lang.tr("paused")),
            Style::new()
                .fg(bg().unwrap_or(Color::Reset))
                .bg(hi())
                .add_modifier(Modifier::BOLD),
        ));
    }
    spans.extend(key("q", lang.tr("quit")));
    spans.extend(key("m", lang.tr("menu")));
    spans.extend(key("space", lang.tr("pause")));
    spans.extend(key("/", lang.tr("search")));
    spans.extend(key(
        "Tab",
        &format!("{}:{}", lang.tr("layout"), app.layout.label()),
    ));
    spans.extend(key("1-6", lang.tr("boxes")));
    spans.extend(key("z", lang.tr("zoom")));
    if app.allow_global_kill {
        spans.extend(key("k", lang.tr("kill")));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), cols[0]);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!("{} ", local_time_str()),
            Style::new().fg(accent()),
        ))),
        cols[1],
    );
}

/// btop-style bottom menu bar: [ themes ] [ reset ] [ graphs ] [ about ] [ quit ] [ close ]
pub(crate) fn draw_menu_footer(f: &mut Frame, area: Rect, sel: usize, lang: Lang) {
    let labels = [
        "themes", "settings", "reset", "graphs", "help", "quit", "close",
    ];
    let mut spans: Vec<Span> = vec![Span::styled(" ", dim())];
    for (i, l) in labels.iter().enumerate() {
        let style = if i == sel {
            Style::new()
                .fg(bg().unwrap_or(Color::Reset))
                .bg(hi())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(palette().text)
        };
        spans.push(Span::styled(format!(" {} ", lang.tr(l)), style));
        spans.push(Span::styled("  ", dim()));
    }
    spans.push(Span::styled(lang.tr("hint"), dim()));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}
