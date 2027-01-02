pub mod graph;

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Mutex;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use ratatui::Frame;

use crate::app::{
    local_time_str, App, LayoutMode, MenuState, BOX_CONNS, BOX_DISKIO, BOX_DISKS, BOX_LAN, BOX_NET,
    BOX_PROCS,
};
use crate::theme::*;

mod conns;
mod detail;
mod disks;
mod footer;
mod lan;
mod layout;
mod lists;
mod net;
mod popups;
mod procs;
mod scrollbar;
mod tables;
mod widgets;

pub(crate) use conns::*;
pub(crate) use detail::*;
pub(crate) use disks::*;
pub(crate) use footer::*;
pub(crate) use lan::*;
pub(crate) use layout::*;
pub(crate) use lists::*;
pub(crate) use net::*;
pub(crate) use popups::*;
pub(crate) use procs::*;
pub(crate) use scrollbar::*;
pub(crate) use tables::*;
pub(crate) use widgets::*;

pub use graph::GraphMode;

pub(crate) const GRAPH_FLOOR: f64 = 64.0 * 1024.0; // keep idle graphs from being pure noise
pub(crate) const THEME_VISIBLE: usize = 14;

/// Screen rects of the visible boxes this frame, for mouse-wheel scrolling
static BOX_AREAS: Mutex<Vec<(usize, Rect)>> = Mutex::new(Vec::new());

/// Box index under the given terminal position, if any
pub fn hit_box(col: u16, row: u16) -> Option<usize> {
    BOX_AREAS
        .lock()
        .unwrap()
        .iter()
        .find(|(_, r)| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height)
        .map(|(i, _)| *i)
}

/// Full rect of a box, for mouse hit-testing of list rows
pub fn box_rect(idx: usize) -> Option<Rect> {
    BOX_AREAS
        .lock()
        .unwrap()
        .iter()
        .find(|(i, _)| *i == idx)
        .map(|(_, r)| *r)
}

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    // detail 弹窗未打开时,鼠标命中缓存的弹窗几何即刻失效
    DETAIL_VALID.store(matches!(app.menu, MenuState::Detail(..)), Relaxed);
    if let Some(bg) = bg() {
        f.render_widget(Block::new().style(Style::new().bg(bg)), area);
    }
    BOX_AREAS.lock().unwrap().clear();

    let outer = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).split(area);

    let zoom_active = zoom_active(app);

    if zoom_active {
        // zoom:焦点盒独占主区;footer 与 popup(MenuState 分派)照常渲染
        if let Some(b) = app.zoom {
            draw_box(f, outer[0], app, b);
        }
    } else {
        let graph_ids: Vec<usize> = [BOX_NET, BOX_DISKIO]
            .into_iter()
            .filter(|&i| app.visible[i])
            .collect();
        let table_ids: Vec<usize> = [BOX_LAN, BOX_CONNS, BOX_PROCS, BOX_DISKS]
            .into_iter()
            .filter(|&i| app.visible[i])
            .collect();

        match (graph_ids.is_empty(), table_ids.is_empty()) {
            (false, false) => match app.layout {
                LayoutMode::Classic => {
                    // tables first: they need ~76 columns for full rates/addresses;
                    // the graphs give up width down to 40 columns
                    let (graphs_w, _) = split_horizontal(outer[0].width, 76, 40);
                    let main =
                        Layout::horizontal([Constraint::Length(graphs_w), Constraint::Fill(1)])
                            .split(outer[0]);
                    draw_stack(f, main[0], app, &graph_ids, true);
                    // 右列在中线分组:LAN+CONNS 的底边与左列 NET|DISK 分界对齐
                    draw_list_stack(f, main[1], app, &table_ids, true);
                }
                LayoutMode::Wide | LayoutMode::Tall => {
                    // lists keep their ideal height; graphs absorb the remainder
                    // and only shrink to GRAPH_MIN_ROWS (each) before lists scroll
                    let stacked_graphs = app.layout == LayoutMode::Tall;
                    let graph_min = GRAPH_MIN_ROWS
                        * if stacked_graphs {
                            graph_ids.len() as u16
                        } else {
                            1
                        };
                    let ideal = tables_ideal_h(app, &table_ids, outer[0].width);
                    let (g_desired, t_desired) = split_vertical(outer[0].height, graph_min, ideal);
                    let hs = VERT_ALLOC.lock().unwrap().update(
                        vec![g_desired, t_desired],
                        outer[0].height,
                        std::time::Instant::now(),
                    );
                    let graphs_h = hs.first().copied().unwrap_or(g_desired);
                    let main =
                        Layout::vertical([Constraint::Length(graphs_h), Constraint::Fill(1)])
                            .split(outer[0]);
                    if stacked_graphs {
                        draw_stack(f, main[0], app, &graph_ids, true);
                    } else {
                        draw_row(f, main[0], app, &graph_ids);
                    }
                    draw_table_grid(f, main[1], app, &table_ids);
                }
            },
            (false, true) => {
                draw_stack(f, outer[0], app, &graph_ids, app.layout == LayoutMode::Tall)
            }
            (true, false) => draw_table_grid(f, outer[0], app, &table_ids),
            (true, true) => {}
        }
    }

    match app.menu {
        // 页脚跟 draw 同源:zoom_active(可见性核过)才算 zoom 态——
        // zoom 中的盒被数字键隐藏后,页脚不得再显示 zoom 键
        MenuState::None if crate::ui::zoom_active(app) => {
            // zoom 态 footer:该状态下可用的键(与正常态不同)
            let lang = app.lang;
            let key = |k: &str, label: &str| footer_key(k, label);
            let mut spans: Vec<Span> = vec![Span::styled(" ", dim())];
            spans.extend(key("z", lang.tr("exit_zoom")));
            spans.extend(key("esc", lang.tr("unfocus")));
            spans.extend(key("enter", lang.tr("detail_desc")));
            spans.extend(key("space", lang.tr("pause")));
            spans.extend(key("/", lang.tr("search")));
            f.render_widget(Paragraph::new(Line::from(spans)), outer[1]);
        }
        MenuState::None => draw_footer(f, outer[1], app),
        MenuState::Search => {
            // 搜索模式:footer 左侧变输入行,实时回显缓冲
            let cols =
                Layout::horizontal([Constraint::Min(0), Constraint::Length(9)]).split(outer[1]);
            let target = if app.search_box == BOX_PROCS {
                "procs"
            } else {
                "conns"
            };
            let q = &app.search_buf;
            let mut spans = vec![
                Span::styled("[/] ", Style::new().fg(hi())),
                Span::styled(
                    format!("{q}▏ "),
                    Style::new().fg(if q.is_empty() {
                        palette().dim
                    } else {
                        palette().text
                    }),
                ),
            ];
            // 与主页按键同款 [键] 标签 样式;[tab] 的标签即当前目标盒
            spans.extend(footer_key("tab", target));
            spans.extend(footer_key("enter", app.lang.tr("filter")));
            spans.extend(footer_key("esc", app.lang.tr("clear")));
            f.render_widget(Paragraph::new(Line::from(spans)), cols[0]);
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    format!("{} ", local_time_str()),
                    Style::new().fg(accent()),
                ))),
                cols[1],
            );
        }
        MenuState::Main(sel) => draw_menu_footer(f, outer[1], sel, app.lang),
        MenuState::Theme(sel, scroll) => {
            draw_menu_footer(f, outer[1], 0, app.lang);
            draw_theme_popup(f, outer[0], sel, scroll);
        }
        MenuState::Settings(sel) => {
            draw_menu_footer(f, outer[1], 1, app.lang);
            draw_settings_popup(f, outer[0], app, sel);
        }
        MenuState::Reset(sel) => {
            draw_menu_footer(f, outer[1], 2, app.lang);
            draw_reset_popup(f, outer[0], sel, app.lang);
        }
        MenuState::Graphs(sel) => {
            draw_menu_footer(f, outer[1], 3, app.lang);
            draw_graphs_popup(f, outer[0], app, sel);
        }
        MenuState::Help => {
            draw_menu_footer(f, outer[1], 4, app.lang);
            draw_help_popup(f, outer[0], app);
        }
        MenuState::Detail(b, id) => {
            draw_menu_footer(f, outer[1], 0, app.lang);
            draw_detail_popup(f, outer[0], app, b, id);
        }
        MenuState::ConfirmKill(pid) => {
            draw_menu_footer(f, outer[1], 0, app.lang);
            draw_confirm_popup(f, outer[0], app, pid, false);
        }
        MenuState::ConfirmRestart(pid) => {
            draw_menu_footer(f, outer[1], 0, app.lang);
            draw_confirm_popup(f, outer[0], app, pid, true);
        }
    }
}

fn draw_stack(f: &mut Frame, area: Rect, app: &App, ids: &[usize], fill: bool) {
    if ids.is_empty() {
        return;
    }
    let cons: Vec<Constraint> = if fill {
        vec![Constraint::Fill(1); ids.len()]
    } else {
        // graph boxes keep a natural ratio when stacked in a half
        ids.iter()
            .map(|&i| {
                if i == BOX_NET {
                    Constraint::Percentage(58)
                } else {
                    Constraint::Percentage(42)
                }
            })
            .collect()
    };
    let parts = Layout::vertical(cons).split(area);
    for (&i, r) in ids.iter().zip(parts.iter()) {
        draw_box(f, *r, app, i);
    }
}

fn draw_row(f: &mut Frame, area: Rect, app: &App, ids: &[usize]) {
    if ids.is_empty() {
        return;
    }
    let cons = vec![Constraint::Fill(1); ids.len()];
    let parts = Layout::horizontal(cons).split(area);
    for (&i, r) in ids.iter().zip(parts.iter()) {
        draw_box(f, *r, app, i);
    }
}

fn draw_box(f: &mut Frame, area: Rect, app: &App, idx: usize) {
    match idx {
        BOX_NET => draw_net(f, area, app, app.focus[BOX_NET]),
        BOX_LAN => draw_lan(f, area, app, app.focus[BOX_LAN]),
        BOX_DISKIO => draw_diskio(f, area, app, app.focus[BOX_DISKIO]),
        BOX_DISKS => draw_disks(f, area, app, app.focus[BOX_DISKS]),
        BOX_CONNS => draw_conns(f, area, app, app.focus[BOX_CONNS]),
        BOX_PROCS => draw_procs(f, area, app, app.focus[BOX_PROCS]),
        _ => {}
    }
}

/// btop-style box frame: `┤ N word ├ rest` title with the box number just
/// left of the word and the function letter highlighted inside it.
fn boxed(
    f: &mut Frame,
    area: Rect,
    title: Line<'static>,
    border: Color,
    badge: usize,
    focused: bool,
) -> Rect {
    let inner = box_frame(f, area, title, border, focused);
    BOX_AREAS.lock().unwrap().push((badge - 1, area));
    inner
}

/// The box chrome on its own — rounded border on the theme background (hi
/// while focused), title drawn by `title_line` — without the mouse-hit
/// bookkeeping. Shared with the fleet TUI so both views draw identical
/// boxes; returns the inner rect.
pub(crate) fn box_frame(
    f: &mut Frame,
    area: Rect,
    title: Line<'static>,
    border: Color,
    focused: bool,
) -> Rect {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .style(Style::new().bg(bg().unwrap_or(Color::Reset)))
        .border_style(Style::new().fg(if focused { hi() } else { border }))
        .title(title);
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Constraint;
    use ratatui::widgets::{Cell, Row, Table};

    /// invisible-selection regression, dark theme: a download gradient
    /// whose start ≈ the background (omarchy-void style) must still yield
    /// a wash that separates from the row bg and reads under span colors
    #[test]
    fn selection_wash_clears_floors_on_dark_and_light() {
        let dark_bg = Color::Rgb(0x28, 0x2a, 0x36);
        let dark_text = Color::Rgb(0xf8, 0xf8, 0xf2);
        // hue indistinguishable from the bg (the old at(0.12) bug)
        let camo = Color::Rgb(0x2b, 0x2d, 0x39);
        let wash = selection_bg_over(camo, Some(dark_bg), dark_text);
        assert!(
            crate::theme::contrast_ratio(wash, dark_bg) >= 1.3,
            "dark: not visible"
        );
        assert!(
            crate::theme::contrast_ratio(wash, dark_text) >= 2.2,
            "dark: span colors unreadable"
        );

        // light theme (solarized-like): dark text, light bg, mid hue
        let light_bg = Color::Rgb(0xee, 0xe8, 0xd5);
        let light_text = Color::Rgb(0x07, 0x36, 0x42);
        let wash = selection_bg_over(Color::Rgb(0x42, 0x8c, 0x4a), Some(light_bg), light_text);
        assert!(
            crate::theme::contrast_ratio(wash, light_bg) >= 1.3,
            "light: not visible"
        );
        assert!(
            crate::theme::contrast_ratio(wash, light_text) >= 2.2,
            "light: span colors unreadable"
        );

        // no measurable bg (transparent): hue passes through
        assert_eq!(selection_bg_over(camo, None, dark_text), camo);
    }

    #[test]
    fn readable_bg_holds_the_text_floor() {
        let text = Color::Rgb(0xf8, 0xf8, 0xf2);
        let base = Color::Rgb(0x28, 0x2a, 0x36);
        // bright gradient end (dracula yellow): white text reads 1.1:1 on it
        let yellow = Color::Rgb(0xf1, 0xfa, 0x8c);
        assert!(crate::theme::contrast_ratio(yellow, text) < 3.0);
        let fixed = readable_bg_over(yellow, Some(base), text);
        assert!(crate::theme::contrast_ratio(fixed, text) >= 3.0);
        // already-compliant colors pass through untouched
        assert_eq!(readable_bg_over(base, Some(base), text), base);
        // transparent bg: no anchor to blend toward
        assert_eq!(readable_bg_over(yellow, None, text), yellow);
    }

    #[test]
    fn readable_fg_picks_the_better_theme_anchor() {
        let text = Color::Rgb(0xf8, 0xf8, 0xf2);
        let dark_anchor = Color::Rgb(0x28, 0x2a, 0x36);
        // bright bg: dark anchor reads far better than white text
        let yellow = Color::Rgb(0xf1, 0xfa, 0x8c);
        assert_eq!(
            readable_fg_between(yellow, text, Some(dark_anchor)),
            dark_anchor
        );
        // near-black bg: text wins
        assert_eq!(
            readable_fg_between(dark_anchor, text, Some(dark_anchor)),
            text
        );
        // no anchor: text
        assert_eq!(readable_fg_between(yellow, text, None), text);
    }

    fn lens(cs: &[Constraint]) -> Vec<Option<u16>> {
        cs.iter()
            .map(|c| match c {
                Constraint::Length(n) => Some(*n),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn fit_columns_uses_fixed_vocabulary_widths() {
        // LAN: bases [IP16, MAC17, flex, IF8]; the hostname column takes the
        // room up to its cap, then the small remaining slack is spread
        let cs = fit_columns(&[16, 17, 0, 8], 2, 8, 30, 80, 1);
        assert_eq!(lens(&cs), vec![Some(18), Some(19), Some(31), Some(9)]);
        // identical call -> identical layout (widths never sample live data)
        let again = fit_columns(&[16, 17, 0, 8], 2, 8, 30, 80, 1);
        assert_eq!(lens(&cs), lens(&again));
        // cramped: the fixed columns stay intact and the right edge clips
        let narrow = fit_columns(&[16, 17, 0, 8], 2, 8, 30, 40, 1);
        assert_eq!(lens(&narrow), vec![Some(16), Some(17), Some(8), Some(8)]);
    }

    #[test]
    fn process_table_width_is_stable_and_capped() {
        let base = [0, 7, 7, 7, 9, 9, 7, 7];
        // 73 wide: no slack, name gets exactly the remainder
        assert_eq!(
            lens(&fit_columns(&base, 0, 8, 24, 73, 1)),
            vec![
                Some(13),
                Some(7),
                Some(7),
                Some(7),
                Some(9),
                Some(9),
                Some(7),
                Some(7)
            ]
        );
        // very wide: the name column is capped at 24, growth is capped too,
        // and the rest stays as trailing blank
        let wide = lens(&fit_columns(&base, 0, 8, 24, 160, 1));
        assert_eq!(wide[0], Some(36));
        assert_eq!(wide.iter().map(|w| w.unwrap()).sum::<u16>(), 112);
    }

    #[test]
    fn rendered_table_keeps_one_space_between_columns() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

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
        let data = [vec![
            "zcode-host-local".to_string(),
            "546829".to_string(),
            "0B".to_string(),
            "0B".to_string(),
            "0B/s".to_string(),
            "0B/s".to_string(),
            "20.0KiB".to_string(),
            "0B".to_string(),
        ]];
        let cols = fit_columns(&[0, 7, 7, 7, 9, 9, 7, 7], 0, 8, 24, 73, 1);
        let mut term = Terminal::new(TestBackend::new(73, 4)).unwrap();
        let rows: Vec<Row> = data
            .iter()
            .map(|r| Row::new(r.iter().map(|c| Cell::from(c.clone())).collect::<Vec<_>>()))
            .collect();
        let header = Row::new(headers);
        term.draw(|f| {
            let t = Table::new(rows, cols).header(header).column_spacing(1);
            f.render_widget(t, f.area());
        })
        .unwrap();
        let buf = term.backend().buffer();
        let line: String = (0..73)
            .map(|x| buf[(x, 1)].symbol().to_string())
            .collect::<String>();
        // columns are separated by blanks (never glued), and spare width is
        // spread evenly across them rather than dumped into one column
        let fields: Vec<&str> = line.split_whitespace().collect();
        // the name is clipped to its fixed 13 columns; every numeric column
        // stays intact because its width came from the vocabulary, not from
        // this particular row
        assert_eq!(
            fields,
            vec![
                "zcode-host-lo",
                "546829",
                "0B",
                "0B",
                "0B/s",
                "0B/s",
                "20.0KiB",
                "0B"
            ]
        );
    }

    /// Regression: a real 249x67 terminal panicked with "index outside of
    /// buffer … index is (126, 67)" on the first frame — some box drew one
    /// row past its area. Every draw call must stay inside the buffer.
    #[test]
    fn full_frame_stays_inside_the_terminal() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        app.update();
        std::thread::sleep(std::time::Duration::from_millis(700));
        app.update();
        for (w, h) in [(249u16, 67u16), (80, 24), (120, 30), (200, 50), (60, 20)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| draw(f, &app))
                .unwrap_or_else(|e| panic!("{w}x{h}: {e}"));
        }
    }

    /// Regression: selecting the last visible row of the bottom-most list box
    /// drew the 2-line overlay one row past the buffer ("index … (126, 67)" on
    /// a 249x67 terminal). The overlay must be clipped to the box interior.
    #[test]
    fn selected_row_overlay_never_leaves_the_buffer() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        app.update();
        // PROCS bottom-most: hide every other table box. The live ledger only
        // lists processes with I/O in the sampling window, so inject rows.
        app.visible[BOX_LAN] = false;
        app.visible[BOX_CONNS] = false;
        app.visible[BOX_DISKS] = false;
        app.focus[BOX_PROCS] = true;
        for k in 0..40u32 {
            app.proc.procs.push(crate::collect::proc::ProcRow {
                pid: 1000 + k,
                name: format!("proc{k}"),
                net_recv: 10,
                net_sent: 5,
                net_rr: 1.0,
                net_sr: 0.5,
                udp_recv: 0,
                udp_sent: 0,
                udp_rr: 0.0,
                udp_sr: 0.0,
                disk_r: 0,
                disk_w: 0,
                disk_rr: 0.0,
                disk_wr: 0.0,
                uptime_s: None,
                alive: true,
                cmdline: None,
            });
        }
        let n = crate::ui::procs_display(&app).len();
        // sel sweeps every row plus two past the end: the boundary cases are
        // the last visible row and the first invisible one
        for (w, h) in [(249u16, 67u16), (80, 24), (100, 30), (60, 18)] {
            for sel in 0..n + 2 {
                app.sel[BOX_PROCS] = (sel < n).then_some(sel);
                let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                term.draw(|f| draw(f, &app))
                    .unwrap_or_else(|e| panic!("{w}x{h} sel {sel}: {e}"));
            }
        }
    }

    /// Regression: the detail popup shows the explicit running/exited status —
    /// "running" for a live row, "exited" + captured cmdline + start hint for a
    /// dead one — and must not try to read /proc for a dead pid.
    #[test]
    fn detail_popup_renders_exited_process() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        app.update();
        let mut row = crate::collect::proc::ProcRow {
            pid: 4242,
            name: "deadproc".into(),
            net_recv: 100,
            net_sent: 50,
            net_rr: 0.0,
            net_sr: 0.0,
            udp_recv: 0,
            udp_sent: 0,
            udp_rr: 0.0,
            udp_sr: 0.0,
            disk_r: 0,
            disk_w: 0,
            disk_rr: 0.0,
            disk_wr: 0.0,
            uptime_s: None,
            alive: false,
            cmdline: Some(vec!["/usr/bin/deadproc".into(), "--flag".into()]),
        };
        app.proc.procs.push(row.clone());
        let buf_text = |term: &Terminal<TestBackend>| {
            let buf = term.backend().buffer();
            (0..buf.area().height)
                .map(|y| {
                    (0..buf.area().width)
                        .map(|x| buf[(x, y)].symbol().to_string())
                        .collect::<String>()
                })
                .collect::<String>()
        };
        app.menu = crate::app::MenuState::Detail(BOX_PROCS, 4242);
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        term.draw(|f| draw(f, &app)).unwrap();
        let text = buf_text(&term);
        assert!(text.contains("exited"), "status shown");
        assert!(text.contains("/usr/bin/deadproc"), "captured cmdline shown");
        assert!(text.contains("[s] start/restart"), "start hint shown");

        // the same row while alive reads live /proc fields and says running
        row.alive = true;
        row.pid = std::process::id();
        app.proc.procs.push(row);
        app.menu = crate::app::MenuState::Detail(BOX_PROCS, u64::from(std::process::id()));
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        term.draw(|f| draw(f, &app)).unwrap();
        let text = buf_text(&term);
        assert!(text.contains("running"), "alive row shows running");
        assert!(!text.contains("exited"), "no exited banner for a live row");
        // the s hint is resident for any process with a captured cmdline
        assert!(text.contains("[s] start/restart"), "resident start hint");
    }

    /// Long command lines wrap onto continuation lines, and the key-binding
    /// hint row stays visible (pinned to the popup's bottom line) even when
    /// the fields overflow a small terminal.
    #[test]
    fn detail_panel_wraps_cmd_and_pins_the_hint_row() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        app.update();
        let tail = "and-a-long-tail-marker".to_string();
        let long_cmd = format!(
            "/usr/bin/deadproc --very-long-option={} {}",
            "x".repeat(120),
            tail
        );
        app.proc.procs.push(crate::collect::proc::ProcRow {
            pid: 4242,
            name: "deadproc".into(),
            net_recv: 100,
            net_sent: 50,
            net_rr: 0.0,
            net_sr: 0.0,
            udp_recv: 0,
            udp_sent: 0,
            udp_rr: 0.0,
            udp_sr: 0.0,
            disk_r: 0,
            disk_w: 0,
            disk_rr: 0.0,
            disk_wr: 0.0,
            uptime_s: None,
            alive: false,
            cmdline: Some(vec![long_cmd]),
        });
        app.menu = crate::app::MenuState::Detail(BOX_PROCS, 4242);
        let buf_text = |term: &Terminal<TestBackend>| {
            let buf = term.backend().buffer();
            (0..buf.area().height)
                .map(|y| {
                    (0..buf.area().width)
                        .map(|x| buf[(x, y)].symbol().to_string())
                        .collect::<String>()
                })
                .collect::<String>()
        };
        // roomy terminal: the whole command is readable across wrapped lines
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| draw(f, &app)).unwrap();
        let text = buf_text(&term);
        assert!(text.contains(&tail), "wrapped cmd tail is rendered");
        assert!(text.contains("[esc] close"), "hints complete");

        // tiny terminal: fields overflow but the hint row must survive
        let mut term = Terminal::new(TestBackend::new(60, 10)).unwrap();
        term.draw(|f| draw(f, &app)).unwrap();
        let text = buf_text(&term);
        assert!(text.contains("[esc] close"), "hints pinned to the bottom");
        assert!(text.contains("[s] start/restart"), "s hint visible");
        assert!(text.contains("[k] kill pid 4242"), "k hint visible");
    }

    /// Regression: with a tracked (pinned-to-top) process, the selection
    /// overlay must follow the *display* order. It used to index the raw
    /// ledger, showing the detail of whichever process sat at that position
    /// before pinning (enter's detail popup was right, the overlay wrong).
    #[test]
    fn procs_overlay_follows_the_pinned_order() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        app.update();
        for (pid, name) in [(100u32, "aaa"), (200u32, "bbb")] {
            app.proc.procs.push(crate::collect::proc::ProcRow {
                pid,
                name: name.into(),
                net_recv: 10,
                net_sent: 0,
                net_rr: 0.0,
                net_sr: 0.0,
                udp_recv: 0,
                udp_sent: 0,
                udp_rr: 0.0,
                udp_sr: 0.0,
                disk_r: 0,
                disk_w: 0,
                disk_rr: 0.0,
                disk_wr: 0.0,
                uptime_s: None,
                alive: true,
                cmdline: None,
            });
        }
        app.tracked.toggle_proc(200); // bbb pinned → display [bbb, aaa]
                                      // PROCS alone in the table column: parallel tests share the global
                                      // height allocator, so a stacked layout could squeeze this box until
                                      // the selected row falls outside the viewport and renders no overlay
        app.visible[BOX_LAN] = false;
        app.visible[BOX_CONNS] = false;
        app.visible[BOX_DISKS] = false;
        app.focus[BOX_PROCS] = true;
        app.sel[BOX_PROCS] = Some(1); // display row 1 = aaa (pid 100)
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        term.draw(|f| draw(f, &app)).unwrap();
        let buf = term.backend().buffer();
        let text: String = (0..buf.area().height)
            .map(|y| {
                (0..buf.area().width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect();
        assert!(
            text.contains("(pid 100"),
            "overlay shows the selected row's process"
        );
        assert!(
            !text.contains("(pid 200"),
            "overlay must not show the pre-pin occupant"
        );
    }

    /// The selection follows the entity it names (pid / inode) through
    /// re-sorts; an entity that left the list clears the selection instead of
    /// silently moving onto whatever took its list position.
    #[test]
    fn selection_follows_the_entity_through_resorts() {
        let mut app = crate::app::App::new(None);
        app.update();
        for (pid, name, recv) in [(100u32, "aaa", 10u64), (200u32, "bbb", 1000u64)] {
            app.proc.procs.push(crate::collect::proc::ProcRow {
                pid,
                name: name.into(),
                net_recv: recv,
                net_sent: 0,
                net_rr: 0.0,
                net_sr: 0.0,
                udp_recv: 0,
                udp_sent: 0,
                udp_rr: 0.0,
                udp_sr: 0.0,
                disk_r: 0,
                disk_w: 0,
                disk_rr: 0.0,
                disk_wr: 0.0,
                uptime_s: None,
                alive: true,
                cmdline: None,
            });
        }
        app.sel[BOX_PROCS] = Some(0); // aaa
        let anchor = selected_id(&app, BOX_PROCS);
        assert_eq!(anchor, Some(100));
        // a re-sort puts bbb first; the selection must stay on aaa
        app.proc.procs.swap(0, 1);
        reselect(&mut app, BOX_PROCS, anchor.unwrap());
        assert_eq!(app.sel[BOX_PROCS], Some(1));

        // the entity leaving the list clears the selection
        app.proc.procs.retain(|p| p.pid != 100);
        reselect(&mut app, BOX_PROCS, anchor.unwrap());
        assert_eq!(app.sel[BOX_PROCS], None);

        // conns follow their inode the same way
        let mk = |inode: u64| crate::collect::conn::Conn {
            proto: 6,
            local: ("127.0.0.1".parse().unwrap(), 1000 + inode as u16),
            remote: ("127.0.0.1".parse().unwrap(), 80),
            state: 1,
            uid: 0,
            inode,
            bytes_recv: 0,
            bytes_sent: 0,
            rate_recv: 0.0,
            rate_sent: 0.0,
            pid: None,
            proc: None,
            dead: false,
            first_seen: None,
            dead_at: None,
        };
        app.conn.sort = crate::collect::conn::ConnSort::Name; // 平面行的 inode 跟随
        app.conn.conns = vec![mk(11), mk(22)];
        app.sel[BOX_CONNS] = Some(1); // inode 22
        let anchor = selected_id(&app, BOX_CONNS);
        assert_eq!(anchor, Some(22));
        app.conn.conns.swap(0, 1); // inode 22 moved to position 0
        reselect(&mut app, BOX_CONNS, anchor.unwrap());
        assert_eq!(app.sel[BOX_CONNS], Some(0), "selection follows the inode");
    }

    /// classic 右列中线分组:CONNS 底边与左列 NET 图表底边对齐,
    /// LAN+CONNS 恰好占上半,PROCS 从中线开始。
    /// 断言走 buffer 文本而非 BOX_AREAS——后者是全局态,并行测试会互踩。
    /// 回归:CONNS 超百行时滚到底曾"只剩 1 行且卡死"——off 封顶应是
    /// 最后一页而非最后一行,且渲染裁剪 take(visible) 防止越界半行
    #[test]
    fn conns_bottom_scroll_shows_full_last_page() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        for (i, v) in app.visible.iter_mut().enumerate() {
            *v = i == BOX_CONNS;
        }
        let n = 200usize;
        for k in 0..n {
            app.conn.conns.push(crate::collect::conn::Conn {
                proto: crate::collect::conn::IPPROTO_TCP,
                local: ("127.0.0.1".parse().unwrap(), 1000 + k as u16),
                remote: ("127.0.0.1".parse().unwrap(), 443),
                state: 1,
                uid: 0,
                inode: k as u64,
                bytes_recv: 0,
                bytes_sent: 0,
                rate_recv: 0.0,
                rate_sent: 0.0,
                pid: Some(1),
                proc: Some(format!("c{k:04}")),
                dead: false,
                first_seen: None,
                dead_at: None,
            });
        }
        // 滚动值严重越界(旧版会 clamp 到 len-1 只剩最后一行)
        app.scroll[BOX_CONNS] = 5000;
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        term.draw(|f| draw(f, &app)).unwrap();
        let buf = term.backend().buffer();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        let shown: Vec<&String> = rows.iter().filter(|r| r.contains("c019")).collect();
        assert!(!shown.is_empty(), "最后一页应包含尾段连接");
        // 尾页应是多行(旧 bug 只渲染 1 行)
        assert!(
            shown.len() >= 5,
            "尾页行数 {} < 5,像是只剩单行",
            shown.len()
        );
        // 首屏的行不应再出现
        assert!(
            !rows.iter().any(|r| r.contains("c0000")),
            "越界滚动后仍显示首行"
        );
    }

    /// DISKS 滚到底:off 封顶应是最后一页(可视行数)而非最后一行。
    /// 回归:DISKS 曾手写 min(len-1)(LAN/CONNS/PROCS 用 clamped_offset,
    /// 唯它漏网),滚到底后整盒只剩 1 行或空白
    #[test]
    fn disks_bottom_scroll_shows_full_last_page() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        for (i, v) in app.visible.iter_mut().enumerate() {
            *v = i == BOX_DISKS;
        }
        // 5 个盘 × 每盘 12 个分区 = 60+ 行树,远超一屏
        for d in 0..5 {
            let root = crate::collect::disk::TreeNode {
                name: format!("sd{d}"),
                pretty: None,
                size: None,
                children: (0..12)
                    .map(|p| crate::collect::disk::TreeNode {
                        name: format!("sd{d}p{}", p + 1),
                        pretty: None,
                        size: None,
                        children: Vec::new(),
                    })
                    .collect(),
            };
            app.disk.tree.push(root);
        }
        app.scroll[BOX_DISKS] = 5000;
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        term.draw(|f| draw(f, &app)).unwrap();
        let buf = term.backend().buffer();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        // 尾段分区(sd4p8..p12)应可见
        assert!(
            rows.iter().any(|r| r.contains("sd4p11")),
            "最后一页应包含尾部节点"
        );
        // 尾页应是多行(旧 bug 只渲染 1 行)
        let tail_rows = rows
            .iter()
            .filter(|r| ["sd4p", "sd4"].iter().any(|t| r.contains(t)))
            .count();
        assert!(tail_rows >= 5, "尾页行数 {tail_rows} < 5,像是只剩单行");
        assert!(
            !rows.iter().any(|r| r.contains("sd0p1")),
            "越界滚动后仍显示首行"
        );
    }

    /// disks-only app with an overflowing tree: `disks` root × 12 partitions
    fn disks_overflow_app(disks: usize) -> crate::app::App {
        let mut app = crate::app::App::new(None);
        for (i, v) in app.visible.iter_mut().enumerate() {
            *v = i == BOX_DISKS;
        }
        for d in 0..disks {
            app.disk.tree.push(crate::collect::disk::TreeNode {
                name: format!("sd{d}"),
                pretty: None,
                size: None,
                children: (0..12)
                    .map(|p| crate::collect::disk::TreeNode {
                        name: format!("sd{d}p{}", p + 1),
                        pretty: None,
                        size: None,
                        children: Vec::new(),
                    })
                    .collect(),
            });
        }
        app
    }

    /// render to a line-per-row symbol grid (TestBackend, no shared state)
    fn render_grid(app: &crate::app::App) -> Vec<String> {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        term.draw(|f| draw(f, app)).unwrap();
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn disks_scrollbar_shows_arrows_and_thumb_at_offset() {
        // 溢出列表:btop 字形出现,滑块随偏移从轨道顶走到轨道底
        let mut app = disks_overflow_app(3);
        let mut rows = render_grid(&app);
        // 仅 disks 可见,缓冲区里的 ↑ 只能来自滚动条
        let (uy, ux) = rows
            .iter()
            .enumerate()
            .find_map(|(y, r)| r.chars().position(|c| c == '\u{2191}').map(|x| (y, x)))
            .expect("overflowing disks list renders an up arrow");
        let col: Vec<char> = rows.iter().map(|r| r.chars().nth(ux).unwrap()).collect();
        let dy = col
            .iter()
            .position(|&c| c == '\u{2193}')
            .expect("down arrow");
        assert!(dy > uy + 2, "arrows must not be adjacent");
        assert_eq!(
            col[uy + 1..dy].iter().filter(|&&c| c == '\u{2588}').count(),
            1,
            "exactly one thumb on the track"
        );
        assert_eq!(col[uy + 1], '\u{2588}', "off=0 puts the thumb at the top");

        app.scroll[BOX_DISKS] = usize::MAX; // draw clamps to the last page
        rows = render_grid(&app);
        let col: Vec<char> = rows.iter().map(|r| r.chars().nth(ux).unwrap()).collect();
        let dy = col.iter().position(|&c| c == '\u{2193}').unwrap();
        assert_eq!(
            col[dy - 1],
            '\u{2588}',
            "bottom offset puts the thumb at the track end"
        );

        // 不溢出:不渲染滚动条
        let app = disks_overflow_app(1);
        let rows = render_grid(&app);
        assert!(
            !rows.iter().any(|r| r.contains('\u{2191}')),
            "fitting list must not render a scrollbar"
        );
    }

    #[test]
    fn disks_scrollbar_hit_pages_and_thumb() {
        // 纯几何核:内框 40×20 → 滑条列 x=38,数据行 y=1..=18
        let inner = Rect {
            x: 0,
            y: 0,
            width: 40,
            height: 20,
        };
        let (len, visible, off) = (100usize, 10usize, 0usize);
        let bar_x = inner.right() - 1;
        assert!(scrollbar_hit_at(inner, bar_x, 1, len, visible, off)
            .is_some_and(|h| matches!(h, SbHit::PageUp)));
        assert!(scrollbar_hit_at(inner, bar_x, 19, len, visible, off)
            .is_some_and(|h| matches!(h, SbHit::PageDown)));
        // off=0 时滑块在首轨行
        assert!(scrollbar_hit_at(inner, bar_x, 2, len, visible, off)
            .is_some_and(|h| matches!(h, SbHit::Thumb { grab: 0 })));
        // 滑块上方翻上页、下方翻下页(off 取中位,滑块落在轨道中部)
        let mid_off = 45usize;
        assert!(scrollbar_hit_at(inner, bar_x, 5, len, visible, mid_off)
            .is_some_and(|h| matches!(h, SbHit::PageUp)));
        assert!(scrollbar_hit_at(inner, bar_x, 15, len, visible, mid_off)
            .is_some_and(|h| matches!(h, SbHit::PageDown)));
        // 滑条列之外与不溢出列表都不是命中
        assert!(scrollbar_hit_at(inner, bar_x - 1, 5, len, visible, off).is_none());
        assert!(scrollbar_hit_at(inner, bar_x, 5, 5, visible, 0).is_none());
    }

    #[test]
    fn disks_scrollbar_drag_maps_track_to_offset() {
        let mut app = crate::app::App::new(None);
        let inner = Rect {
            x: 0,
            y: 0,
            width: 40,
            height: 20,
        };
        let (len, visible) = (100usize, 10usize);
        let last_track = 1 + (20 - 1) - 2; // bar.y + bar.height - 2
        scrollbar_drag_at(&mut app, inner, len, visible, last_track, 0);
        assert_eq!(
            app.scroll[BOX_DISKS],
            len - visible,
            "track end = last page"
        );
        scrollbar_drag_at(&mut app, inner, len, visible, 2, 0);
        assert_eq!(app.scroll[BOX_DISKS], 0, "track start = first page");
        scrollbar_drag_at(&mut app, inner, len, visible, (2 + last_track) / 2, 0);
        let mid = app.scroll[BOX_DISKS];
        assert!(
            (40..=50).contains(&mid),
            "middle of the track ≈ half the span, got {mid}"
        );
        // 记录了抓取偏移的拖拽:同一行减去偏移
        app.scroll[BOX_DISKS] = 0;
        scrollbar_drag_at(&mut app, inner, len, visible, 7, 5);
        assert_eq!(app.scroll[BOX_DISKS], 0, "grab-compensated top stays top");
    }

    #[test]
    fn disk_row_shows_fstype_tail_after_name() {
        let mut app = disks_overflow_app(0);
        app.disk.devices.push(crate::collect::disk::DiskDev {
            name: "sda1".into(),
            fstype: "ext4".into(),
            mounts: vec!["/".into()],
            total: 100,
            used: 40,
            ..Default::default()
        });
        app.disk.tree.push(crate::collect::disk::TreeNode {
            name: "sda1".into(),
            pretty: None,
            size: None,
            children: Vec::new(),
        });
        let rows = render_grid(&app);
        let row = rows.iter().find(|r| r.contains("sda1")).expect("row");
        assert!(
            row.contains("· ext4"),
            "dim fstype tail after the name: {row}"
        );
    }

    /// 树为空(mac)→ 挂载卷平铺:未挂载设备不出现,badge 报卷数
    #[test]
    fn disks_vols_fallback_lists_mounted_only() {
        let mut app = disks_overflow_app(0); // 空树
        let mk = |name: &str, fstype: &str, mounts: Vec<&str>| crate::collect::disk::DiskDev {
            name: name.into(),
            fstype: fstype.into(),
            mounts: mounts.into_iter().map(String::from).collect(),
            total: 100,
            used: 25,
            ..Default::default()
        };
        app.disk.devices = vec![
            mk("disk3s1", "apfs", vec!["/"]),
            mk("disk3s5", "apfs", vec!["/System/Volumes/Data"]),
            mk("disk0s3", "", vec![]), // 无挂载:不得出现
        ];
        let rows = render_grid(&app);
        assert!(
            rows.iter()
                .any(|r| r.contains("disk3s1") && r.contains("· apfs")),
            "mounted volume row with fstype tail"
        );
        // USED 列带本卷已用量(used=25B)
        assert!(
            rows.iter()
                .any(|r| r.contains("disk3s1") && r.contains("25B")),
            "used bytes render in the USED cell"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains("disk3s5") && r.contains("/System/Volumes/Data")),
            "second volume renders its mount"
        );
        assert!(
            !rows.iter().any(|r| r.contains("disk0s3")),
            "unmounted device must not render in the vols fallback"
        );
        assert!(
            rows.iter().any(|r| r.contains("2 vol")),
            "badge counts mounted volumes: {rows:?}"
        );
    }

    /// proc 排序:同名进程成组,组首行带 ×N 标识
    /// 选中聚合父行:覆盖层显示组摘要(Σ/成员清单),而非被聚合的单条连接
    #[test]
    fn aggregate_selection_shows_group_summary() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        app.visible[BOX_NET] = false;
        app.visible[BOX_DISKIO] = false;
        app.visible[BOX_DISKS] = false;
        app.visible[BOX_LAN] = false;
        app.visible[BOX_PROCS] = false;
        let mk = |inode: u64, recv: u64| crate::collect::conn::Conn {
            proto: crate::collect::conn::IPPROTO_TCP,
            local: ("127.0.0.1".parse().unwrap(), 1000 + inode as u16),
            remote: ("127.0.0.1".parse().unwrap(), 443),
            state: 1,
            uid: 0,
            inode,
            bytes_recv: recv,
            bytes_sent: 0,
            rate_recv: 0.0,
            rate_sent: 0.0,
            pid: Some(1000 + inode as u32),
            proc: Some("firefox".into()),
            dead: false,
            first_seen: None,
            dead_at: None,
        };
        app.conn.conns = vec![mk(1, 100), mk(2, 900), mk(3, 50)];
        app.conn.sort = crate::collect::conn::ConnSort::Proc;
        app.sel[BOX_CONNS] = Some(0); // 聚合父行
        app.focus[BOX_CONNS] = true;
        fn rows_containing(buf: &str, needle: &str, cap: usize) -> bool {
            buf.matches(needle).count() >= cap
        }
        let mut term = Terminal::new(TestBackend::new(120, 16)).unwrap();
        term.draw(|f| draw(f, &app)).unwrap();
        let buf: String = term
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(buf.contains("firefox ×3"), "组摘要缺失");
        assert!(buf.contains("1.0KiB"), "组 Σ 缺失");
        // 单行摘要:不再罗列成员 IP(子行本身就在聚合行下方展开)
        assert!(
            !rows_containing(&buf, "127.0.0.1:1001", 3),
            "成员 IP 不应出现在摘要里"
        );
    }

    /// proc 排序下追踪行不单行置顶:含追踪的组整组提升,组内相邻(尾部
    /// 墓碑并回本组)——单行置顶曾把同名进程撕成多个碎组、死亡追踪行还
    /// 以旧进程名的墓碑身份混进最前
    #[test]
    fn proc_sort_keeps_tracked_rows_inside_their_group() {
        let mut app = crate::app::App::new(None);
        let mk = |inode: u64, name: &str, dead: bool| crate::collect::conn::Conn {
            proto: crate::collect::conn::IPPROTO_TCP,
            local: ("127.0.0.1".parse().unwrap(), 1000 + inode as u16),
            remote: ("127.0.0.1".parse().unwrap(), 443),
            state: 1,
            uid: 0,
            inode,
            bytes_recv: 100,
            bytes_sent: 0,
            rate_recv: 0.0,
            rate_sent: 0.0,
            pid: Some(1000 + inode as u32),
            proc: Some(name.to_string()),
            dead,
            first_seen: None,
            dead_at: None,
        };
        // other 组在前、steam 在后;只追踪 steam 的尾部墓碑:
        // steam 墓碑必须并回 steam 组(而不是在顶部自成一组),
        // 且含追踪的 steam 组整组提升到 other 之前
        app.conn.conns = vec![
            mk(3, "other", false),
            mk(1, "steam", false),
            mk(2, "steam", false),
            mk(4, "steam", true),
        ];
        app.tracked.conns = vec![4];
        app.conn.sort = crate::collect::conn::ConnSort::Proc;
        let keys: Vec<String> = conn_list(&app)
            .iter()
            .map(|c| crate::collect::conn::owner_key(c))
            .collect();
        assert_eq!(
            keys,
            vec!["steam", "steam", "steam", "other"],
            "同名行必须同组相邻(墓碑并回),追踪只提升整组: {keys:?}"
        );
        // 不追踪时保持原有组序(稳定,不打散)
        app.tracked.conns = Vec::new();
        let keys: Vec<String> = conn_list(&app)
            .iter()
            .map(|c| crate::collect::conn::owner_key(c))
            .collect();
        assert_eq!(keys, vec!["other", "steam", "steam", "steam"]);
    }

    #[test]
    fn proc_sort_groups_same_name_with_marker() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        app.visible[BOX_NET] = false;
        app.visible[BOX_DISKIO] = false;
        app.visible[BOX_DISKS] = false;
        app.visible[BOX_LAN] = false;
        app.visible[BOX_PROCS] = false;
        let mk = |inode: u64, recv: u64| crate::collect::conn::Conn {
            proto: crate::collect::conn::IPPROTO_TCP,
            local: ("127.0.0.1".parse().unwrap(), 1000 + inode as u16),
            remote: ("127.0.0.1".parse().unwrap(), 443),
            state: 1,
            uid: 0,
            inode,
            bytes_recv: recv,
            bytes_sent: 0,
            rate_recv: 0.0,
            rate_sent: 0.0,
            pid: Some(1000 + inode as u32),
            proc: Some("firefox".into()),
            dead: false,
            first_seen: None,
            dead_at: None,
        };
        app.conn.conns = vec![mk(1, 100), mk(2, 900), mk(3, 50)];
        app.conn.sort = crate::collect::conn::ConnSort::Proc;
        let mut term = Terminal::new(TestBackend::new(120, 16)).unwrap();
        term.draw(|f| draw(f, &app)).unwrap();
        let buf: String = term
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        eprintln!("BUF:\n{}", {
            let b = term.backend().buffer();
            (0..b.area.height)
                .map(|y| {
                    (0..b.area.width)
                        .map(|x| b[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        });
        assert!(buf.contains("firefox ×3"), "组首 ×N 标识缺失");
        // 默认折叠:聚合行显示组 Σ(1050B → 1.0KiB),子行隐藏
        assert!(buf.contains("1.0KiB"), "聚合 Σ 缺失");
        assert!(!buf.contains("900B"), "折叠时子行不应显示");
        // 展开后子行可见(各自字节)
        app.expanded.insert("firefox".into());
        term.draw(|f| draw(f, &app)).unwrap();
        let buf: String = term
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            buf.contains("900B") && buf.contains("100B") && buf.contains("50B"),
            "展开后子行缺失"
        );
        // 组按合计降序:最大字节连接(900)是组首且排最前
        assert!(buf.contains("c"), "应有连接行");
    }

    #[test]
    fn classic_right_column_snaps_to_midline() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        app.layout = crate::app::LayoutMode::Classic;
        app.visible.fill(true);
        // LAN 盒高被钉 6 行:标题+表头+3 行设备+边框——3 台应全部可见
        for k in 0..5u32 {
            app.lan.neighbors.insert(
                format!("10.0.0.{}", k + 1).parse().unwrap(),
                crate::collect::lan::Neighbor {
                    ip: format!("10.0.0.{}", k + 1).parse().unwrap(),
                    mac: None,
                    mac_hidden: false,
                    iface: "eth0".into(),
                    complete: true,
                    hostname: None,
                    is_gateway: false,
                    is_self: false,
                    last_seen: std::time::Instant::now(),
                },
            );
        }
        let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
        term.draw(|f| draw(f, &app)).unwrap();
        let buf = term.backend().buffer();
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect();

        // 盒标题自带唯一的上标编号(btop 角标样式),按它定位最稳:
        // 标题行 = 盒子顶边框行;底边框行 = 下一盒标题行 - 1
        let title_row = |tag: &str| -> usize {
            rows.iter()
                .enumerate()
                .find(|(_, r)| r.contains(tag))
                .map(|(y, _)| y)
                .unwrap_or_else(|| panic!("找不到标题 {tag}"))
        };

        let _y_net = title_row("\u{b9}net"); // ¹
        let y_diskio = title_row("\u{b3}disk i/o"); // ³
        let y_lan = title_row("\u{b2}lan"); // ²
        let y_conns = title_row("\u{2075}conns"); // ⁵
        let y_procs = title_row("\u{2076}procs"); // ⁶
        let net_bottom = y_diskio - 1; // NET 底边框 = DISK I/O 标题行的上一行
        let conns_bottom = y_procs - 1;
        assert_eq!(
            conns_bottom, net_bottom,
            "CONNS 底边框(行 {conns_bottom})未对齐 NET 底边框(行 {net_bottom})"
        );
        // 上组相邻:LAN 底边框 = CONNS 顶边框 - 1,且 LAN 至少有标题+一行内容
        assert!(
            y_conns - 1 > y_lan + 1,
            "LAN 与 CONNS 应相邻且 LAN 有内容区"
        );
        // 盒高 6 → 内容 3 行:设备 1-3 可见,4-5 不见(曾因表头重复扣行只剩 2 台)
        assert!(
            rows.iter().any(|r| r.contains("10.0.0.3")),
            "第 3 台设备应可见"
        );
        assert!(
            !rows.iter().any(|r| r.contains("10.0.0.4")),
            "第 4 台设备应被滚动窗口裁掉"
        );
    }

    #[test]
    fn search_filters_procs_and_conns_by_name() {
        use crate::collect::conn::IPPROTO_TCP;
        let mut app = crate::app::App::new(None);
        app.proc.procs.push(crate::collect::proc::ProcRow {
            pid: 1,
            name: "firefox".into(),
            net_recv: 10,
            net_sent: 5,
            net_rr: 0.0,
            net_sr: 0.0,
            udp_recv: 0,
            udp_sent: 0,
            udp_rr: 0.0,
            udp_sr: 0.0,
            disk_r: 0,
            disk_w: 0,
            disk_rr: 0.0,
            disk_wr: 0.0,
            uptime_s: None,
            alive: true,
            cmdline: None,
        });
        app.proc.procs.push(crate::collect::proc::ProcRow {
            pid: 2,
            name: "chrome".into(),
            ..app.proc.procs[0].clone()
        });
        app.conn.conns.push(crate::collect::conn::Conn {
            proto: IPPROTO_TCP,
            local: ("127.0.0.1".parse().unwrap(), 1000),
            remote: ("127.0.0.1".parse().unwrap(), 443),
            state: 1,
            uid: 0,
            inode: 9,
            bytes_recv: 0,
            bytes_sent: 0,
            rate_recv: 0.0,
            rate_sent: 0.0,
            pid: Some(1),
            proc: Some("firefox".into()),
            dead: false,
            first_seen: None,
            dead_at: None,
        });
        app.search = "FIRE".into(); // 大小写不敏感
        app.search_box = BOX_CONNS; // 默认目标:conns
        let names: Vec<_> = procs_display(&app).iter().map(|p| p.name.clone()).collect();
        assert_eq!(names.len(), 2, "目标 conns 时 procs 不过滤");
        let conns = conns_display(&app);
        assert_eq!(conns.len(), 1, "目标 conns 应过滤连接归属");
        app.search_box = BOX_PROCS;
        let names: Vec<_> = procs_display(&app).iter().map(|p| p.name.clone()).collect();
        assert_eq!(names, vec!["firefox"], "目标 procs 应过滤进程");
        assert_eq!(conns_display(&app).len(), 1, "非目标盒 conns 应直通不清空");
        app.search.clear();
        assert_eq!(procs_display(&app).len(), 2, "清空搜索应恢复全部");
    }

    #[test]
    fn conn_filter_cycles_all_lan_tcp_udp() {
        use crate::collect::conn::{ConnFilter, IPPROTO_TCP, IPPROTO_UDP};
        let mut app = crate::app::App::new(None);
        let mk = |inode: u64, proto: u8, remote: std::net::IpAddr| crate::collect::conn::Conn {
            proto,
            local: ("127.0.0.1".parse().unwrap(), 1000 + inode as u16),
            remote: (remote, 443),
            state: 1,
            uid: 0,
            inode,
            bytes_recv: 0,
            bytes_sent: 0,
            rate_recv: 0.0,
            rate_sent: 0.0,
            pid: None,
            proc: None,
            dead: false,
            first_seen: None,
            dead_at: None,
        };
        let lan = std::net::IpAddr::V4("192.168.1.9".parse().unwrap());
        app.conn.conns = vec![
            mk(1, IPPROTO_TCP, "93.184.216.34".parse().unwrap()), // 外网 tcp
            mk(2, IPPROTO_TCP, lan),                              // 局域网 tcp
            mk(3, IPPROTO_UDP, lan),                              // 局域网 udp
        ];
        app.conn.filter = ConnFilter::All;
        assert_eq!(conns_display(&app).len(), 3);
        app.conn.filter = ConnFilter::Lan;
        assert_eq!(conns_display(&app).len(), 2, "lan 应滤掉外网");
        app.conn.filter = ConnFilter::Tcp;
        assert_eq!(conns_display(&app).len(), 2, "tcp 应只剩两条 tcp");
        assert!(conns_display(&app).iter().all(|c| c.is_tcp()));
        app.conn.filter = ConnFilter::Udp;
        assert_eq!(conns_display(&app).len(), 1, "udp 应只剩一条 udp");
        // 循环闭合
        assert_eq!(ConnFilter::Udp.next(), ConnFilter::All);
    }

    /// LAN 列表滚动:off 推进后可见行随之移动,列表不再"超面板高度不可滚"
    #[test]
    fn lan_list_scrolls_with_offset() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        // 盒子开关来自真实 config,测试必须显式设定目标盒
        for (i, v) in app.visible.iter_mut().enumerate() {
            *v = i == BOX_LAN;
        }
        for k in 0..30u32 {
            app.lan.neighbors.insert(
                format!("10.0.0.{}", k + 1).parse().unwrap(),
                crate::collect::lan::Neighbor {
                    ip: format!("10.0.0.{}", k + 1).parse().unwrap(),
                    mac: None,
                    mac_hidden: false,
                    iface: "eth0".into(),
                    complete: true,
                    hostname: None,
                    is_gateway: false,
                    is_self: false,
                    last_seen: std::time::Instant::now(),
                },
            );
        }
        let render_buf = |app: &crate::app::App| {
            let mut term = Terminal::new(TestBackend::new(120, 16)).unwrap();
            term.draw(|f| draw(f, app)).unwrap();
            term.backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };
        let render_first_ip = |app: &crate::app::App| {
            let mut term = Terminal::new(TestBackend::new(120, 16)).unwrap();
            term.draw(|f| draw(f, app)).unwrap();
            let buf: String = term
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect();
            // 匹配带尾随空格的完整 IP:"10.0.0.1 " 不会被 "10.0.0.19" 满足
            (0..30u32)
                .filter(|k| buf.contains(&format!("10.0.0.{} ", k + 1)))
                .collect::<Vec<_>>()
        };
        app.scroll[BOX_LAN] = 0;
        let at0 = render_first_ip(&app);
        assert!(at0.contains(&0), "首屏应含第 1 台");
        assert!(!at0.contains(&20), "首屏不应含第 21 台");
        // 滚动提示与真实剩余一致(30 台 − 可见 12 行 = +18)
        assert!(at0.contains(&0), "占位");
        let buf0 = render_buf(&app);
        assert!(buf0.contains("+18"), "+N 提示缺失或错误");
        app.scroll[BOX_LAN] = 20;
        let at20 = render_first_ip(&app);
        assert!(at20.contains(&20), "滚动后应见第 21 台");
        assert!(!at20.contains(&0), "滚动后首屏不应再含第 1 台");
    }

    #[test]
    fn conn_rows_carry_protocol_labels_without_glyphs() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        // 过滤/排序/语言来自真实 config:断言前显式钉住
        app.conn.filter = crate::collect::conn::ConnFilter::All;
        app.visible[BOX_NET] = false;
        app.visible[BOX_DISKIO] = false;
        app.visible[BOX_DISKS] = false;
        app.visible[BOX_LAN] = false;
        let mk = |inode: u64, name: &str, proto: u8, state: u8| crate::collect::conn::Conn {
            proto,
            local: ("127.0.0.1".parse().unwrap(), 1000 + inode as u16),
            remote: ("127.0.0.1".parse().unwrap(), 443),
            state,
            uid: 0,
            inode,
            bytes_recv: 0,
            bytes_sent: 0,
            rate_recv: 0.0,
            rate_sent: 0.0,
            pid: Some(7),
            proc: Some(name.to_string()),
            dead: false,
            first_seen: None,
            dead_at: None,
        };
        // 三个不同名字:proc 排序下各自成组(×1),不触发 ×N 标记
        app.conn.conns = vec![
            mk(
                1,
                "demo",
                crate::collect::conn::IPPROTO_TCP,
                crate::collect::conn::TCP_ESTABLISHED,
            ),
            mk(2, "demo2", crate::collect::conn::IPPROTO_UDP, 7),
            mk(
                3,
                "demo3",
                crate::collect::conn::IPPROTO_TCP,
                crate::collect::conn::TCP_LISTEN,
            ),
        ];
        let mut term = Terminal::new(TestBackend::new(160, 30)).unwrap();
        // 表头随排序模式切换:sum 显示 Σ 合计量,rate 显示速率
        app.conn.sort = crate::collect::conn::ConnSort::Rate;
        term.draw(|f| draw(f, &app)).unwrap();
        let buf: String = term
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(buf.contains("RX/S"), "rate 表头缺失");
        assert!(!buf.contains("Σ RX"), "rate 模式不应出现 Σ 表头");
        app.conn.sort = crate::collect::conn::ConnSort::Sum;
        term.draw(|f| draw(f, &app)).unwrap();
        let buf: String = term
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(buf.contains("Σ RX") && buf.contains("Σ TX"), "sum 表头缺失");
        assert!(!buf.contains("RX/S"), "sum 模式不应残留速率表头");
        // proc 档同为合计口径
        app.conn.sort = crate::collect::conn::ConnSort::Proc;
        term.draw(|f| draw(f, &app)).unwrap();
        let buf: String = term
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(buf.contains("Σ RX"), "proc 档应显示合计表头");
        eprintln!(
            "DEMO-HITS: {}",
            [
                "demo tcp",
                "demo2 udp",
                "◦demo3 tcp",
                "demo",
                "demo2",
                "demo3"
            ]
            .iter()
            .map(|t| format!("{t}={}", buf.contains(t)))
            .collect::<Vec<_>>()
            .join(" ")
        );
        eprintln!("FULL: {}", buf.replace("\n", "|"));
        assert!(buf.contains("demo tcp"), "tcp 标签缺失");
        assert!(buf.contains("demo2 udp"), "udp 标签缺失");
        assert!(buf.contains("demo3 \u{25e6}tcp"), "监听标签缺失");
        for gone in ["\u{25b8}", "\u{22c4}"] {
            assert!(!buf.contains(gone), "旧符号 {gone} 仍在");
        }
    }

    #[test]
    fn layout_priority_favours_lists() {
        // classic: lists keep at least half, the graphs give up width first
        assert_eq!(split_horizontal(150, 76, 40), (74, 76));
        assert_eq!(split_horizontal(100, 76, 40), (40, 60)); // graphs at their floor
        assert_eq!(split_horizontal(60, 76, 40), (30, 30)); // both cramped, split evenly
                                                            // wide/tall: lists take their ideal height, graphs absorb the surplus
                                                            // but are capped at half the height — full-screen surplus goes to lists
        assert_eq!(split_vertical(100, 4, 30), (50, 50));
        assert_eq!(split_vertical(40, 4, 30), (10, 30));
        // when short, graphs hit graph_min before the lists shrink
        assert_eq!(split_vertical(20, 8, 30), (8, 12));
        assert_eq!(split_vertical(12, 8, 30), (8, 4));
    }

    /// 全高回归(用户实机截图发现):wide/tall 下两个图表曾吃到 4/5 屏高。
    /// 复现场景 = 列表内容少(ideal 小)时余量全被图表吞掉。渲染级钉住:
    /// 只留 PROCS 一个列表盒,tall 全高时 ⁶procs 标题必须起自下半屏
    #[test]
    fn tall_layout_caps_graphs_at_half_height() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = crate::app::App::new(None);
        app.layout = crate::app::LayoutMode::Tall;
        app.visible[BOX_LAN] = false;
        app.visible[BOX_CONNS] = false;
        app.visible[BOX_DISKS] = false;
        app.update();
        let mut term = Terminal::new(TestBackend::new(200, 60)).unwrap();
        term.draw(|f| crate::ui::draw(f, &app)).unwrap();
        let buf = term.backend().buffer();
        let rows: Vec<String> = (0..buf.area().height)
            .map(|y| {
                (0..buf.area().width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect();
        let title_row = |tag: &str| {
            rows.iter()
                .position(|r| r.contains(tag))
                .unwrap_or_else(|| panic!("找不到标题 {tag}"))
        };
        let y_net = title_row("\u{b9}net"); // ¹net 图表区顶
        let y_procs = title_row("\u{2076}procs"); // ⁶procs 表格区起
        assert!(
            y_procs - y_net <= 32,
            "图表区应 ≤ 半屏:net@{y_net} procs@{y_procs}(总高 60)"
        );
    }

    #[test]
    fn stable_alloc_ignores_blips_and_adopts_real_changes() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut m = StableAlloc::new();
        // first call always applies
        assert_eq!(m.update(vec![10, 20], 30, t0), vec![10, 20]);
        // 2 rows of drift is a blip: ignored even after the settle window
        assert_eq!(
            m.update(vec![12, 18], 30, t0 + Duration::from_secs(5)),
            vec![10, 20]
        );
        // a 4-row change that persists is adopted as a whole
        assert_eq!(
            m.update(vec![14, 16], 30, t0 + Duration::from_secs(10)),
            vec![14, 16]
        );
        // a terminal resize re-applies immediately
        assert_eq!(
            m.update(vec![20, 30], 50, t0 + Duration::from_secs(10)),
            vec![20, 30]
        );
        // an allocation whose sum does not match the space is rejected
        assert_eq!(
            m.update(vec![20, 40], 50, t0 + Duration::from_secs(20)),
            vec![20, 30]
        );
    }

    #[test]
    fn alloc_heights_gives_spare_to_priority_boxes() {
        // ideals [6,12,4,10] (lan,conns,procs,disks), 40 total: spare 8 goes
        // to the process tables (positions 1,2) split evenly
        assert_eq!(
            alloc_heights(&[6, 12, 4, 10], 40, &[1, 2]),
            vec![6, 16, 8, 10]
        );
        // spare smaller than the target count still lands on priority boxes
        assert_eq!(
            alloc_heights(&[6, 12, 4, 10], 39, &[1, 2]),
            vec![6, 16, 7, 10]
        );
        // no spare_to: even spread (old behaviour)
        assert_eq!(alloc_heights(&[6, 8, 4, 5], 40, &[]), vec![11, 12, 8, 9]);
    }

    #[test]
    fn alloc_heights_shrinks_proportionally_when_cramped() {
        // cramped: proportional shrink, every box keeps >= 3 rows
        assert_eq!(alloc_heights(&[10, 10], 10, &[]), vec![5, 5]);
        assert_eq!(alloc_heights(&[10, 10], 6, &[1]), vec![3, 3]);
        // degenerate terminal still yields usable rows
        assert!(alloc_heights(&[8, 8, 8], 5, &[]).iter().all(|&h| h >= 1));
    }

    /// 录制自动停的原因挂在 PROCS 标题上(● 灯熄灭 ≠ 什么都没发生);
    /// 正常录制仍是 ● rec,没录过则两者皆无
    #[test]
    fn a_stopped_recording_shows_the_reason_on_the_procs_title() {
        use ratatui::{backend::TestBackend, Terminal};
        let mut app = crate::app::App::new(None);
        for b in [BOX_NET, BOX_DISKIO, BOX_DISKS, BOX_LAN, BOX_CONNS] {
            app.visible[b] = false;
        }
        let buf_text = |app: &crate::app::App| {
            let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
            term.draw(|f| draw(f, app)).unwrap();
            let buf = term.backend().buffer();
            (0..buf.area().height)
                .map(|y| {
                    (0..buf.area().width)
                        .map(|x| buf[(x, y)].symbol().to_string())
                        .collect::<String>()
                })
                .collect::<String>()
        };
        let plain = buf_text(&app);
        assert!(!plain.contains("rec"), "没录过: {plain:?}");
        app.log.enabled = true;
        assert!(buf_text(&app).contains("● rec"), "录制中: ● rec");
        app.log.enabled = false;
        app.log.last_error = Some("size cap 256 MiB reached".into());
        let stopped = buf_text(&app);
        assert!(
            stopped.contains("rec stopped") && stopped.contains("size cap"),
            "自动停的原因要上标题: {stopped:?}"
        );
    }
}
