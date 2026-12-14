use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::text::Span;

use crate::theme::Gradient;

/// Graph render styles
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GraphMode {
    /// btop's braille area graph (5x5 lookup, two samples per char)
    Solid,
    /// bars growing out from the vertical center (ltop extension)
    Centered,
    /// single-dot trace at the value's height (ltop extension)
    Line,
    /// oscilloscope-style connected trace (ltop extension)
    Heartbeat,
    /// line + soft fill below (ltop extension)
    Hybrid,
    /// seamless half-block bars (ltop extension): 8 levels per character,
    /// immune to the per-glyph gaps braille fonts can show
    Block,
}

impl GraphMode {
    pub fn next(self) -> Self {
        match self {
            Self::Solid => Self::Centered,
            Self::Centered => Self::Line,
            Self::Line => Self::Heartbeat,
            Self::Heartbeat => Self::Hybrid,
            Self::Hybrid => Self::Solid,
            // Block 不参与循环:只能经 graphs 菜单的 next_with_block 选择
            Self::Block => Self::Solid,
        }
    }

    /// graphs 菜单的反向循环
    pub fn prev_with_block(self) -> Self {
        match self {
            Self::Solid => Self::Block,
            Self::Centered => Self::Solid,
            Self::Line => Self::Centered,
            Self::Heartbeat => Self::Line,
            Self::Hybrid => Self::Heartbeat,
            Self::Block => Self::Hybrid,
        }
    }

    /// graphs 菜单的循环:包含 Block(n 键循环不含——block 为显式选择项)
    pub fn next_with_block(self) -> Self {
        match self {
            Self::Hybrid => Self::Block,
            other => other.next(),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Solid => "bar",
            Self::Centered => "center",
            Self::Line => "line",
            Self::Heartbeat => "heart",
            Self::Hybrid => "hybrid",
            Self::Block => "block",
        }
    }
}

/// btop's braille_up table: [left column height 0-4][right column height 0-4]
/// (verbatim from aristocratos/btop src/btop_draw.cpp Symbols::graph_symbols)
const BRAILLE_UP: [[char; 5]; 5] = [
    [' ', '⢀', '⢠', '⢰', '⢸'],
    ['⡀', '⣀', '⣠', '⣰', '⣸'],
    ['⡄', '⣄', '⣤', '⣴', '⣼'],
    ['⡆', '⣆', '⣦', '⣶', '⣾'],
    ['⡇', '⣇', '⣧', '⣷', '⣿'],
];

fn braille_bits(c: char) -> u32 {
    if c == ' ' {
        0
    } else {
        c as u32 - 0x2800
    }
}

/// Horizontal dot-matrix progress bar (one text line tall): each braille
/// char packs two dot columns, a filled column is a full 4-dot strip — same
/// texture as the graphs. `frac` 0..1.
pub fn braille_bar(frac: f64, width: usize, color: Color) -> Span<'static> {
    let frac = frac.clamp(0.0, 1.0);
    let cols = width * 2;
    let filled = (frac * cols as f64).round() as usize;
    const L: u32 = 0x01 | 0x02 | 0x04 | 0x40;
    const R: u32 = 0x08 | 0x10 | 0x20 | 0x80;
    let mut s = String::with_capacity(width);
    for i in 0..width {
        let mut bits = 0u32;
        if filled > 2 * i {
            bits |= L;
        }
        if filled > 2 * i + 1 {
            bits |= R;
        }
        s.push(char::from_u32(0x2800 + bits).unwrap_or(' '));
    }
    Span::styled(s, Style::new().fg(color))
}

/// Braille graph. Solid mode is a faithful port of btop's `Graph::_create`:
/// one braille char per sample encoding the previous and current value as
/// left/right column heights, values normalized to 0-100 and quantized into
/// per-row bands (round + 0.1 jitter for the btop texture), bottom row of a
/// non-zero sample kept at >= 1 dot. Rows are colored along the gradient from
/// top (end) to bottom (start).
///
/// Centered / Line / Heartbeat are ltop extensions rendered on a dot grid.
pub fn braille_graph(
    data: &[f64],
    width: usize,
    height: usize,
    max_floor: f64,
    grad: Gradient,
    mode: GraphMode,
    scale_frac: f64,
) -> Vec<Line<'static>> {
    let width = width.max(1);
    let height = height.max(1);
    let dots_h = height * 4;

    // one sample per column, btop-style sliding window: take the suffix of
    // the history at exactly `width` samples (never resample — bucketing
    // would shift every column each tick and make the graph wobble)
    let mut series: Vec<f64> = if data.len() > width {
        data[data.len() - width..].to_vec()
    } else {
        data.to_vec()
    };
    if series.len() < width {
        let mut padded = vec![0.0; width - series.len()];
        padded.extend_from_slice(&series);
        series = padded;
    }
    // coupled scaling: divide the auto peak by frac (≤1) so the small side
    // of a lopsided link renders at its true fraction of the chart height
    let max = series.iter().copied().fold(0.0f64, f64::max).max(max_floor) / scale_frac.max(0.05);
    if mode == GraphMode::Block {
        return block_graph(&series, width, height, max, grad);
    }
    let pct: Vec<f64> = series.iter().map(|v| v.max(0.0) / max * 100.0).collect();
    let fills: Vec<usize> = series
        .iter()
        .map(|v| ((v.max(0.0) / max * dots_h as f64).round() as usize).min(dots_h))
        .collect();

    let rows: Vec<Vec<u32>> = match mode {
        GraphMode::Solid => {
            let mut rows = vec![vec![0u32; width]; height];
            for (l, row) in rows.iter_mut().enumerate() {
                let (cur_high, cur_low) = if height > 1 {
                    (
                        (100.0 * (height - l) as f64 / height as f64).round(),
                        (100.0 * (height - l - 1) as f64 / height as f64).round(),
                    )
                } else {
                    (100.0, 0.0)
                };
                let m: f64 = if height == 1 { 0.3 } else { 0.1 };
                for c in 0..width {
                    let left = if c > 0 { pct[c - 1] } else { 0.0 };
                    let mut res = [0usize; 2];
                    for (ai, &v) in [left, pct[c]].iter().enumerate() {
                        // btop no_zero: floor applies everywhere except the very
                        // first char's left column (the drawing baseline)
                        let clamp_min = if l == height - 1 && !(c == 0 && ai == 0) {
                            1
                        } else {
                            0
                        };
                        res[ai] = if v >= cur_high {
                            4
                        } else if v <= cur_low {
                            clamp_min
                        } else {
                            ((((v - cur_low) * 4.0 / (cur_high - cur_low)) + m).round() as usize)
                                .clamp(clamp_min, 4)
                        };
                    }
                    row[c] = braille_bits(BRAILLE_UP[res[0]][res[1]]);
                }
            }
            rows
        }
        _ => {
            // line-based modes on a 2x sub-column dot grid: sample i lives in
            // the right half of char i, segments interpolate between samples
            let dw = width * 2;
            let mut grid = vec![vec![false; dots_h]; dw];
            let mid = dots_h / 2;
            let trace_y = |f: usize| -> usize {
                ((f as f32 / dots_h as f32) * (dots_h.saturating_sub(1)) as f32).round() as usize
            };
            match mode {
                GraphMode::Centered => {
                    // two-dot zero axis at the middle, always visible
                    let bl0 = mid.saturating_sub(1);
                    let bl1 = mid.min(dots_h - 1);
                    for (c, &f) in fills.iter().enumerate() {
                        let start = bl0.saturating_sub(f / 2);
                        let end = (bl1 + 1 + f.div_ceil(2)).min(dots_h);
                        let (lo, hi) = grid.split_at_mut(2 * c + 1);
                        let (col0, col1) = (&mut lo[2 * c], &mut hi[0]);
                        for (a, b) in col0.iter_mut().zip(col1.iter_mut()).take(end).skip(start) {
                            *a = true;
                            *b = true;
                        }
                    }
                }
                GraphMode::Hybrid => {
                    // line stroke + soft area fill below it
                    let mut line = vec![vec![false; dots_h]; dw];
                    let mut prev: Option<(usize, usize)> = None;
                    let mut last;
                    for (i, &f) in fills.iter().enumerate() {
                        let x = 2 * i + 1;
                        let y = trace_y(f).min(dots_h - 1);
                        if let Some((px, py)) = prev {
                            // 首段以首样本 y 播种(对齐 Line 分支的 last=py):
                            // 从 0 起算会把首段斜坡画丢、多画出底部一段
                            last = py;
                            for (xx, col) in line.iter_mut().enumerate().take(x + 1).skip(px + 1) {
                                let t = (xx - px) as f32 / (x - px) as f32;
                                let yy = (py as f32 + (y as f32 - py as f32) * t).round() as usize;
                                for y2 in last.min(yy)..=last.max(yy) {
                                    col[y2.min(dots_h - 1)] = true;
                                }
                                last = yy;
                            }
                        }
                        line[x][y] = true;
                        if y + 1 < dots_h {
                            line[x][y + 1] = true;
                        }
                        prev = Some((x, y));
                    }
                    for dc in 0..dw {
                        // same-color area fill below the line stroke
                        if let Some(top) = (0..dots_h).rev().find(|&y| line[dc][y]) {
                            for cell in grid[dc].iter_mut().take(top + 1) {
                                *cell = true;
                            }
                        }
                    }
                }
                GraphMode::Line | GraphMode::Heartbeat => {
                    // connected strokes, 2 dots thick, no holes on steep slopes
                    fn dot(grid: &mut [Vec<bool>], x: usize, y: usize, dots_h: usize) {
                        let x = x.min(grid.len() - 1);
                        grid[x][y.min(dots_h - 1)] = true;
                        if y + 1 < dots_h {
                            grid[x][y + 1] = true;
                        }
                    }
                    let mut prev: Option<(usize, usize)> = None;
                    for (i, &f) in fills.iter().enumerate() {
                        let x = 2 * i + 1;
                        let y = trace_y(f).min(dots_h - 1);
                        if let Some((px, py)) = prev {
                            let steps = (x - px).max(1);
                            let mut last = py;
                            for s in 1..=steps {
                                let xx = px + s;
                                let t = s as f32 / steps as f32;
                                let yy = (py as f32 + (y as f32 - py as f32) * t).round() as usize;
                                match mode {
                                    GraphMode::Line => {
                                        for y2 in last.min(yy)..=last.max(yy) {
                                            dot(&mut grid, xx, y2, dots_h);
                                        }
                                    }
                                    GraphMode::Heartbeat => {
                                        if s < steps {
                                            dot(&mut grid, xx, py, dots_h);
                                        } else {
                                            for y2 in y.min(py)..=y.max(py) {
                                                dot(&mut grid, xx, y2, dots_h);
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                                last = yy;
                            }
                        }
                        dot(&mut grid, x, y, dots_h);
                        prev = Some((x, y));
                    }
                }
                // Solid/Block 是像素走线,不走盲文分支;今天不可达,
                // 但新加 GraphMode 时别让这里变成 panic——静默跳过
                GraphMode::Solid | GraphMode::Block => {}
            }
            // braille dot bits: char c = dot columns 2c (x0) + 2c+1 (x1)
            const X0: [u32; 4] = [0x01, 0x02, 0x04, 0x40];
            const X1: [u32; 4] = [0x08, 0x10, 0x20, 0x80];
            let mut rows = vec![vec![0u32; width]; height];
            for (l, row) in rows.iter_mut().enumerate() {
                for (c, cell) in row.iter_mut().enumerate() {
                    let mut bits = 0u32;
                    for j in 0..4 {
                        let y_from_bottom = dots_h - 1 - (l * 4 + j);
                        if grid[2 * c][y_from_bottom] {
                            bits |= X0[j];
                        }
                        if grid[2 * c + 1][y_from_bottom] {
                            bits |= X1[j];
                        }
                    }
                    *cell = bits;
                }
            }
            rows
        }
    };

    let mut out = Vec::with_capacity(height);
    for (l, row) in rows.iter().enumerate() {
        let t = if height <= 1 {
            0.5
        } else {
            l as f32 / (height - 1) as f32
        };
        let color = grad.at(t);
        let s: String = row
            .iter()
            .map(|&b| char::from_u32(0x2800 + b).unwrap_or(' '))
            .collect();
        out.push(Line::from(Span::styled(s, Style::new().fg(color))));
    }
    out
}

/// Half-block bar graph (GraphMode::Block): one character per sample per
/// row, 8 height levels via the vertical block set. No braille glyphs —
/// immune to the per-glyph gaps that terminal fonts render around braille.
/// coupled net-graph scaling: when one direction is `threshold`× or more
/// smaller than the other, the small side renders at its true fraction of
/// the chart height (clamped to a readable floor that loosens on taller
/// charts) instead of auto-scaling to full height. 1.0 = normal behavior.
pub fn coupled_frac(small: f64, large: f64, rows: u16, threshold: u32) -> f64 {
    if threshold == 0 || !large.is_finite() || !small.is_finite() || large <= 0.0 || small <= 0.0 {
        return 1.0;
    }
    let ratio = small / large;
    if ratio >= 1.0 || ratio * threshold as f64 >= 1.0 {
        return 1.0;
    }
    let floor = if rows < 12 {
        0.5
    } else if rows <= 24 {
        0.4
    } else {
        0.3
    };
    ratio.max(floor)
}

fn block_graph(
    series: &[f64],
    width: usize,
    height: usize,
    max: f64,
    grad: Gradient,
) -> Vec<Line<'static>> {
    const BLOCKS: [char; 9] = [
        ' ', '\u{2581}', '\u{2582}', '\u{2583}', '\u{2584}', '\u{2585}', '\u{2586}', '\u{2587}',
        '\u{2588}',
    ];
    let blocks_h = height * 8;
    let fills: Vec<usize> = series
        .iter()
        .map(|v| ((v.max(0.0) / max * blocks_h as f64).round() as usize).min(blocks_h))
        .collect();
    let mut out = Vec::with_capacity(height);
    for l in 0..height {
        let t = if height <= 1 {
            0.5
        } else {
            l as f32 / (height - 1) as f32
        };
        let color = grad.at(t);
        let k = height - 1 - l; // 第 k 个字符(0 = 最底)
        let s: String = (0..width)
            .map(|c| {
                let fill = fills[c];
                let idx = fill.saturating_sub(k * 8).min(8);
                BLOCKS[idx]
            })
            .collect();
        out.push(Line::from(Span::styled(s, Style::new().fg(color))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    /// flatten a rendered row across its color spans
    fn flat(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.clone()).collect()
    }

    #[test]
    fn coupled_frac_thresholds_and_floors() {
        // below the trigger threshold: real fraction, clamped to the floor
        assert_eq!(coupled_frac(1.0, 30.0, 8, 5), 0.5); // 1/30 < 1/5 → floor
        assert_eq!(coupled_frac(1.0, 10.0, 30, 5), 0.3); // tall chart → 0.3
                                                         // not below threshold: untouched
        assert_eq!(coupled_frac(1.0, 3.0, 8, 5), 1.0); // 1/3 > 1/5
        assert_eq!(coupled_frac(1.0, 1.0, 8, 5), 1.0); // equal
        assert_eq!(coupled_frac(1.0, 5.0, 8, 5), 1.0); // right at boundary
                                                       // disabled / degenerate inputs
        assert_eq!(coupled_frac(1.0, 30.0, 8, 0), 1.0);
        assert_eq!(coupled_frac(0.0, 30.0, 8, 5), 1.0);
        assert_eq!(coupled_frac(1.0, 0.0, 8, 5), 1.0);
        assert_eq!(coupled_frac(1.0, 7.0, 8, 10), 1.0); // 1/7 ≥ 1/10
        assert_eq!(coupled_frac(1.0, 15.0, 8, 10), 0.5); // 1/15 < 1/10 → floor
    }

    #[test]
    fn solid_full_block_at_max() {
        let data = vec![100.0; 10];
        let lines = braille_graph(
            &data,
            10,
            1,
            1.0,
            Gradient([Color::Green; 3]),
            GraphMode::Solid,
            1.0,
        );
        assert_eq!(lines.len(), 1);
        let text = flat(&lines[0]);
        // first char: left column is the baseline (0) => table[0][4] = ⢸;
        // from the second char on both columns are maxed => table[4][4] = ⣿
        assert_eq!(text.chars().next(), Some('\u{28b8}'));
        assert_eq!(text.chars().nth(1), Some('\u{28ff}'));
        assert_eq!(text.chars().count(), 10);
    }

    #[test]
    fn solid_keeps_nonzero_off_the_floor() {
        // tiny values above the graph floor: bottom row keeps >= 1 dot (no_zero)
        let data = vec![10.0; 6];
        let lines = braille_graph(
            &data,
            6,
            2,
            64.0 * 1024.0,
            Gradient([Color::Green; 3]),
            GraphMode::Solid,
            1.0,
        );
        let bottom = flat(&lines[1]);
        let chars: Vec<char> = bottom.chars().collect();
        assert_eq!(chars[0], '⢀'); // baseline left 0, right quantizes to 1 dot
        assert_eq!(chars[2], '⣀'); // both columns at the 1-dot floor
    }

    #[test]
    fn solid_stable_when_history_exceeds_width() {
        // once the history is longer than the graph, rendering must be a pure
        // suffix window: identical to rendering just the last `width` samples,
        // so the shape never wobbles as the window slides
        let width = 20;
        let data: Vec<f64> = (0..width + 37)
            .map(|i| if i % 17 == 0 { 900_000.0 } else { 1200.0 })
            .collect();
        let grad = Gradient([Color::Green; 3]);
        let full = braille_graph(&data, width, 3, 64.0 * 1024.0, grad, GraphMode::Solid, 1.0);
        let suffix = braille_graph(
            &data[data.len() - width..],
            width,
            3,
            64.0 * 1024.0,
            grad,
            GraphMode::Solid,
            1.0,
        );
        for (a, b) in full.iter().zip(&suffix) {
            assert_eq!(a.spans[0].content, b.spans[0].content);
        }
    }

    #[test]
    fn hybrid_fills_under_the_line() {
        let grad = Gradient([Color::Green; 3]);
        let lines = braille_graph(&[0.0, 100.0], 2, 2, 1.0, grad, GraphMode::Hybrid, 1.0);
        // area under the interpolated line: col3 top half carries the line
        // segment (⣸), the bottom row is fully filled (⣿)
        assert_eq!(flat(&lines[0]).chars().nth(1), Some('\u{28f8}'));
        assert_eq!(flat(&lines[1]).chars().nth(1), Some('\u{28ff}'));
        // zero-data hybrid: a continuous floor line (interpolation keeps it
        // connected through every sub-column)
        let lines = braille_graph(&[0.0; 4], 4, 2, 1.0, grad, GraphMode::Hybrid, 1.0);
        let chars: Vec<char> = flat(&lines[1]).chars().collect();
        assert_eq!(chars[0], '\u{28a0}');
        assert_eq!(chars[1], '\u{28e0}');
        assert!(chars.iter().all(|&c| c != ' '));
    }

    #[test]
    fn braille_bar_partial_fill() {
        let green = Color::Green;
        // 25% of 2 chars = exactly one dot column => left col of char 0 only
        let bar = braille_bar(0.25, 2, green);
        assert_eq!(bar.content, "\u{2847}\u{2800}");
        assert_eq!(braille_bar(1.0, 2, green).content, "\u{28ff}\u{28ff}");
        assert_eq!(braille_bar(0.0, 2, green).content, "\u{2800}\u{2800}");
    }

    #[test]
    fn left_pads_short_data() {
        let lines = braille_graph(
            &[50.0],
            4,
            2,
            1.0,
            Gradient([Color::Green; 3]),
            GraphMode::Solid,
            1.0,
        );
        assert_eq!(lines.len(), 2);
        assert_eq!(flat(&lines[0]).chars().count(), 4);
    }

    #[test]
    fn centered_fill_spans_the_middle() {
        let data = vec![100.0; 4];
        let lines = braille_graph(
            &data,
            4,
            1,
            1.0,
            Gradient([Color::Green; 3]),
            GraphMode::Centered,
            1.0,
        );
        // dots_h=4, mid=2, f=4 => rows 0..4 filled => full block
        assert_eq!(flat(&lines[0]).chars().next(), Some('\u{28ff}'));
    }

    #[test]
    fn line_mode_draws_connected_polyline() {
        let data = vec![0.0, 100.0];
        let lines = braille_graph(
            &data,
            2,
            2,
            1.0,
            Gradient([Color::Green; 3]),
            GraphMode::Line,
            1.0,
        );
        // 2-dot stroke: col1 {0,1}; segment to col3 tops out via col2 {4,5},
        // col3 {4..7} (vertical connect) => continuous, no holes
        let row_bottom = flat(&lines[1]);
        let row_top = flat(&lines[0]);
        assert_eq!(row_bottom.chars().next(), Some('\u{28a0}'));
        assert_eq!(row_top.chars().nth(1), Some('\u{28fc}'));
    }

    #[test]
    fn heartbeat_sweeps_flat_then_jumps() {
        let data = vec![0.0, 100.0];
        let lines = braille_graph(
            &data,
            2,
            2,
            1.0,
            Gradient([Color::Green; 3]),
            GraphMode::Heartbeat,
            1.0,
        );
        // 2-dot flat run at y=0..1 through col2; jump at col3 fills all rows
        let row_top = flat(&lines[0]);
        let row_bottom = flat(&lines[1]);
        assert_eq!(row_top.chars().nth(1), Some('\u{28b8}')); // col3: full right col
        assert_eq!(row_bottom.chars().nth(1), Some('\u{28fc}')); // flat + jump bottom
    }
}

#[cfg(test)]
mod block_tests {
    use super::*;
    use ratatui::style::Color;

    fn flat(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.clone()).collect()
    }

    #[test]
    fn block_graph_height_levels() {
        // 全 100:每列填满所有行,底行全 █
        let data = vec![100.0; 6];
        let lines = block_graph(&data, 6, 2, 100.0, Gradient([Color::Green; 3]));
        assert_eq!(lines.len(), 2);
        assert_eq!(flat(&lines[1]), "██████");
        // 顶行:fill=16(k=1 时 16-8=8 → 全 █)
        assert_eq!(flat(&lines[0]), "██████");
    }

    #[test]
    fn block_graph_partial_levels() {
        // 单行、值 50(4/8):▄
        let data = vec![50.0; 4];
        let lines = block_graph(&data, 4, 1, 100.0, Gradient([Color::Green; 3]));
        assert_eq!(flat(&lines[0]), "▄▄▄▄");
        // 值 0:空
        let zero = vec![0.0; 4];
        let lines = block_graph(&zero, 4, 1, 100.0, Gradient([Color::Green; 3]));
        assert_eq!(flat(&lines[0]), "    ");
    }

    /// Hybrid 首段以首样本 y 播种:降序首样本(高→低)时首段斜坡必须
    /// 画到首样本高度;从 0 起算会把区域轮廓削出凹口([0,100] 类旧测试
    /// 首点恰为 0,完全掩盖)
    #[test]
    fn hybrid_first_segment_seeds_from_first_sample() {
        // 900(高)→0,max_floor=1000:dots_h=4,y0=trace_y(3.6→4)=3,y1=0
        let data = [900.0, 0.0];
        let lines = braille_graph(
            &data,
            2,
            1,
            1000.0,
            Gradient([Color::Green; 3]),
            GraphMode::Hybrid,
            1.0,
        );
        assert_eq!(lines.len(), 1);
        // 中间插值列 = 第 2 个字符的左半点列(X0);区域填充后该列顶部
        // 必须达到首样本高度 3,缺陷版从 0 起算只到插值中点 2
        let bits = (flat(&lines[0]).chars().nth(1).unwrap() as u32) - 0x2800;
        const X0: [u32; 4] = [0x01, 0x02, 0x04, 0x40];
        let top = (0..4)
            .filter(|&j| bits & X0[j] != 0)
            .map(|j| 3 - j)
            .max()
            .unwrap_or(0);
        assert_eq!(top, 3, "首段顶部应达首样本高度 3");
    }
}

/// 堆叠面积图:每系列一段色带,自底向上按累计边界落位——btop Solid 的
/// 结构(每字符左列=前一个样本、右列=本样本,c=0 的左列是基线空位),
/// 但位归属由"该点落在哪个段的累计区间"决定:boundary_k(s) =
/// 前 k 段的累计填充(取各自历史的尾窗、不足左补零,按累计值取整,
/// 顶界精确、段厚不吃舍入漂移)。缩放与单系列图同口径:调用方传 Σ 的
/// 阻尼峰值,段和即 Σ。格子颜色 = 格内点数最多的段(并列取更靠下的
/// 段);一格一色,段间边界允许有一格的混色近似。与 braille_graph
/// 不同,这里不看 GraphMode——堆叠本身就是面积语义,一律实心渲染。
/// 堆叠盲文图(`line` = Some(线色) 时为 hybrid 形态:沿总顶界
/// boundary[s][n] 画一条 2 点粗的插值折线);线点所在格整格用线色——盲文
/// 字符一格一色,线骑在堆叠顶上时,该格的段点会被线色盖住
pub(crate) fn braille_stacked(
    series: &[(Vec<f64>, Color)],
    width: usize,
    height: usize,
    max: f64,
    line: Option<Color>,
) -> Vec<Line<'static>> {
    let width = width.max(1);
    let height = height.max(1);
    let dots_h = height * 4;
    let max = if max.is_finite() && max > 0.0 {
        max
    } else {
        1.0
    };
    if series.is_empty() {
        return (0..height)
            .map(|_| Line::from(Span::raw(" ".repeat(width))))
            .collect();
    }
    const X0: [u32; 4] = [0x01, 0x02, 0x04, 0x40]; // 字符的左子列
    const X1: [u32; 4] = [0x08, 0x10, 0x20, 0x80]; // 右子列
    let n = series.len();

    // boundary[s][k](k = 0..=n):样本 s 上前 k 段的累计高度(点)。
    // boundary[s][0] = 0 是底基线,boundary[s][n] 是总顶界
    let boundary: Vec<Vec<usize>> = (0..width)
        .map(|s| {
            let mut b = vec![0usize; n + 1];
            let mut val = 0.0f64; // 前 k 段的值和:边界 = 累计值取整
            for k in 0..n {
                let data = &series[k].0;
                let v = if s < width.saturating_sub(data.len()) {
                    0.0 // 节点入表前的历史段:左补零
                } else {
                    data[data.len() - (width - s)].max(0.0)
                };
                val += v;
                b[k + 1] = ((val / max * dots_h as f64).round() as usize)
                    .min(dots_h)
                    .max(b[k]);
            }
            b
        })
        .collect();

    // Σ 描线(line=Some):沿总顶界 boundary[s][n] 的插值折线,2 点粗,
    // 与主监视器 hybrid 同款;样本 s 占子格 s(左子列=偶数样本)
    let mut line_dots: Vec<Vec<bool>> = Vec::new();
    if line.is_some() {
        let mut dots = vec![vec![false; dots_h]; width];
        let mut prev: Option<(usize, usize)> = None;
        let mut last;
        for s in 0..width {
            let y = boundary[s][n].min(dots_h - 1);
            if let Some((ps, py)) = prev {
                last = py;
                for (ss, col) in dots.iter_mut().enumerate().take(s + 1).skip(ps + 1) {
                    let t = (ss - ps) as f32 / (s - ps) as f32;
                    let yy = (py as f32 + (y as f32 - py as f32) * t).round() as usize;
                    for y2 in last.min(yy)..=last.max(yy) {
                        col[y2.min(dots_h - 1)] = true;
                    }
                    last = yy;
                }
            }
            dots[s][y] = true;
            if y + 1 < dots_h {
                dots[s][y + 1] = true;
            }
            prev = Some((s, y));
        }
        line_dots = dots;
    }

    let mut out = Vec::with_capacity(height);
    for l in 0..height {
        let mut spans: Vec<Span> = Vec::new();
        // run 键 = (段索引, 是否线格):线格必须独立成段,否则会被并进
        // 段色 run 用错色
        let mut run: Option<(usize, bool, String)> = None;
        // 主段迟滞:两段点数接近(差 ≤1)时沿用左格主段——并列/近并列
        // 逐列翻转会让色带在稳态下闪烁
        let mut prev_band: Option<usize> = None;
        for c in 0..width {
            let mut bits = 0u32;
            let mut per = vec![0u32; n];
            let mut line_here = false;
            let samples = [
                (X0, if c == 0 { None } else { Some(c - 1) }), // 基线空位
                (X1, Some(c)),
            ];
            for (xbits, s) in samples {
                let Some(s) = s else { continue };
                for (j, &xb) in xbits.iter().enumerate() {
                    let y = dots_h - 1 - (l * 4 + j); // 自底向上的点行
                    if !line_dots.is_empty() && line_dots[s][y] {
                        // Σ 线点优先占位:总顶界的轨迹比段的边界更值得显示
                        bits |= xb;
                        line_here = true;
                        continue;
                    }
                    for k in 0..n {
                        if y < boundary[s][k + 1] {
                            bits |= xb;
                            per[k] += 1;
                            break;
                        }
                    }
                }
            }
            let mut band = 0usize;
            let mut best_n = 0u32;
            for (k, &cnt) in per.iter().enumerate() {
                if cnt > best_n {
                    best_n = cnt;
                    band = k;
                }
            }
            if let Some(prev) = prev_band {
                // 两段都在场才算近并列:空格子的主段是初值 0,新段冒头的
                // 单点格(0 比 1)若也沿用左格主段,那个点就被涂成别人的颜色
                if band != prev && per[prev] > 0 && per[prev] + 1 >= best_n {
                    band = prev;
                }
            }
            prev_band = Some(band);
            let ch = char::from_u32(0x2800 + bits).unwrap_or(' ');
            match &mut run {
                Some((k, lflag, buf)) if *k == band && *lflag == line_here => buf.push(ch),
                _ => {
                    if let Some((k, lflag, buf)) = run.take() {
                        let col = if lflag {
                            line.unwrap_or(series[k].1)
                        } else {
                            series[k].1
                        };
                        spans.push(Span::styled(buf, Style::new().fg(col)));
                    }
                    run = Some((band, line_here, ch.to_string()));
                }
            }
        }
        if let Some((k, lflag, buf)) = run.take() {
            let col = if lflag {
                line.unwrap_or(series[k].1)
            } else {
                series[k].1
            };
            spans.push(Span::styled(buf, Style::new().fg(col)));
        }
        out.push(Line::from(spans));
    }
    out
}

#[cfg(test)]
mod stacked_tests {
    use super::*;
    use ratatui::style::Color;

    fn flat(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.clone()).collect()
    }

    /// 每格的(段色索引, 字符),便于逐列断言
    fn cells(lines: &[Line], colors: &[Color]) -> Vec<Vec<(usize, char)>> {
        lines
            .iter()
            .map(|l| {
                let mut out = Vec::new();
                for s in &l.spans {
                    let k = colors
                        .iter()
                        .position(|c| *c == s.style.fg.unwrap_or(Color::Reset))
                        .unwrap_or(99);
                    for ch in s.content.chars() {
                        out.push((k, ch));
                    }
                }
                out
            })
            .collect()
    }

    #[test]
    fn stacked_two_bands_split_by_value() {
        // 高 2(8 点),max=100:a=b=50 → 各 4 点;a 在底、b 叠上。
        // 左列=前样本(c=0 是基线空位),右列=本样本
        let (a, b) = (Color::Green, Color::Cyan);
        let lines = braille_stacked(&[(vec![50.0; 4], a), (vec![50.0; 4], b)], 4, 2, 100.0, None);
        assert_eq!(lines.len(), 2);
        let cs = cells(&lines, &[a, b]);
        // 底行:char0 右列满(⢸),之后左右都满(⣿)——全是段 a
        assert_eq!(cs[1][0], (0, '\u{28b8}'));
        assert_eq!(cs[1][1], (0, '\u{28ff}'));
        assert_eq!(cs[1][3], (0, '\u{28ff}'));
        // 顶行:同样形状,全是段 b
        assert_eq!(cs[0][0], (1, '\u{28b8}'));
        assert_eq!(cs[0][1], (1, '\u{28ff}'));
        assert_eq!(cs[0][3], (1, '\u{28ff}'));
        assert_eq!(flat(&lines[1]), "⢸⣿⣿⣿");
    }

    #[test]
    fn stacked_left_pads_short_series() {
        // b 的历史只有 2 个样本:前两列只有 a 的带,后两列 b 才叠上来
        let (a, b) = (Color::Green, Color::Cyan);
        let lines = braille_stacked(
            &[(vec![50.0; 4], a), (vec![50.0, 50.0], b)],
            4,
            2,
            100.0,
            None,
        );
        let cs = cells(&lines, &[a, b]);
        // 底行:全程都是 a(⢸⣿⣿⣿)
        assert_eq!(flat(&lines[1]), "⢸⣿⣿⣿");
        assert!(cs[1].iter().all(|(k, _)| *k == 0));
        // 顶行:前两列 b 还没入表(空),第三列 b 右列满(⢸),第四列全满(⣿)
        assert_eq!(flat(&lines[0]), "\u{2800}\u{2800}\u{28b8}\u{28ff}");
        assert_eq!(cs[0][2], (1, '\u{28b8}'));
        assert_eq!(cs[0][3], (1, '\u{28ff}'));
    }

    #[test]
    fn stacked_boundary_uses_cumulative_rounding() {
        let (a, b) = (Color::Green, Color::Cyan);
        // a=b=30,max=60:各 4 点;宽度 2
        let lines = braille_stacked(&[(vec![30.0; 2], a), (vec![30.0; 2], b)], 2, 2, 60.0, None);
        let cs = cells(&lines, &[a, b]);
        assert_eq!(cs[1][0], (0, '\u{28b8}'), "底行:段 a");
        assert_eq!(cs[0][0], (1, '\u{28b8}'), "顶行:段 b");
        // a=0 b=100:b 独占全部点
        let lines = braille_stacked(&[(vec![0.0; 2], a), (vec![100.0; 2], b)], 2, 2, 100.0, None);
        let cs = cells(&lines, &[a, b]);
        assert!(cs.iter().all(|row| row.iter().all(|(k, _)| *k == 1)));
    }

    #[test]
    fn stacked_three_bands_fill_bottom_up() {
        // 三段并列(各 1/3,max=3):累计 3/5/8 → 段厚 3/2/3,自底向上
        let (a, b, c) = (Color::Green, Color::Cyan, Color::Magenta);
        let lines = braille_stacked(
            &[(vec![1.0; 1], a), (vec![1.0; 1], b), (vec![1.0; 1], c)],
            1,
            2,
            3.0,
            None,
        );
        let cs = cells(&lines, &[a, b, c]);
        // 底行 4 点:y0-2 在 a,y3 落 b → 多数段 a(⢸ = 右列满,左列是基线)
        assert_eq!(cs[1][0], (0, '\u{28b8}'));
        // 顶行 4 点:y4 在 b,y5-7 在 c → 多数段 c
        assert_eq!(cs[0][0], (2, '\u{28b8}'));
    }

    #[test]
    fn hybrid_overlay_recolors_cells_on_the_total_trace() {
        // 堆叠 + 描线(数据不贴顶,阻尼峰值>当前值的真实形态):线点所在
        // 格换线色,段色的格子仍在(描线不许吞图)。height=4 时 a 占 y0-4、
        // b 占 y5-9、Σ 线在 y9-10——中段字符三类并存
        let (a, b, line) = (Color::Green, Color::Cyan, Color::Red);
        let plain = braille_stacked(&[(vec![60.0; 4], a), (vec![60.0; 4], b)], 4, 4, 200.0, None);
        let hybrid = braille_stacked(
            &[(vec![60.0; 4], a), (vec![60.0; 4], b)],
            4,
            4,
            200.0,
            Some(line),
        );
        let cp = cells(&plain, &[a, b, line]);
        let ch = cells(&hybrid, &[a, b, line]);
        // 线色字符存在(hybrid 独有)
        assert!(
            ch.iter().flatten().any(|&(k, _)| k == 2),
            "描线格必须用线色出现"
        );
        // 纯堆叠里没有线色
        assert!(cp.iter().flatten().all(|&(k, _)| k != 2));
        // 描线不许吞图:两段色的格子都还在
        assert!(ch.iter().flatten().any(|&(k, _)| k == 0));
        assert!(ch.iter().flatten().any(|&(k, _)| k == 1));
    }

    #[test]
    fn dominant_band_hysteresis_stops_steady_state_flicker() {
        // 顶线点数 col0 = 1a/3b(b 主导),col1/col2 = 2a/2b 并列:无迟滞
        // 时并列取更靠下的段,主段 col0=b → col1 翻 a,稳态色带闪烁;
        // 迟滞沿用左格主段,顶线整行保持 b,底线整行保持 a
        let (a, b) = (Color::Green, Color::Cyan);
        let lines = braille_stacked(
            &[(vec![10.0, 12.0, 12.0], a), (vec![6.0, 4.0, 4.0], b)],
            3,
            2,
            16.0,
            None,
        );
        let cs = cells(&lines, &[a, b]);
        // y 自底向上:a 占底(y0-2),b 占其余(col1/2 里 a 涨到 y<8,与 b
        // 在顶线 4-4 并列)。无迟滞时顶线主段 col0=b → col1 翻 a;迟滞
        // 沿用左格,顶线整行保持 b,底线整行保持 a
        assert!(
            cs[0].iter().all(|&(k, _)| k == 1),
            "顶线保持段 b: {:?}",
            cs[0]
        );
        assert!(
            cs[1].iter().all(|&(k, _)| k == 0),
            "底线保持段 a: {:?}",
            cs[1]
        );
    }

    #[test]
    fn lone_dot_of_a_band_keeps_its_own_color() {
        // 高 2(8 点行)、max=16:样本0 = a 占 y0-3、b=0;样本1 = a 占 y0-3、
        // b 刚冒出 1 个点(y4,右子列)。顶行第 2 格里只有 b 的这 1 个点——
        // 迟滞不许把它涂成左格的主段:左格是空格子,主段只是初值 0(a)
        let (a, b) = (Color::Green, Color::Cyan);
        let lines = braille_stacked(
            &[(vec![8.0, 8.0], a), (vec![0.0, 2.0], b)],
            2,
            2,
            16.0,
            None,
        );
        let top = cells(&lines, &[a, b]);
        let top = &top[0];
        assert_eq!(
            top[0],
            (0, '\u{2800}'),
            "c=0 顶行没有点(基线空位 + 样本0 的 b 还是 0)"
        );
        assert_eq!(
            top[1],
            (1, '\u{2880}'),
            "格内唯一的点属于 b,格子必须是 b 色"
        );
    }

    #[test]
    fn stacked_zero_max_and_empty_series_are_safe() {
        let (a, _b) = (Color::Green, Color::Cyan);
        // max 传 0(理论上不该发生):不崩,按 1 处理
        let lines = braille_stacked(&[(vec![5.0; 2], a)], 2, 2, 0.0, None);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            flat(&lines[1]),
            "\u{28b8}\u{28ff}",
            "max=0 钳成 1:数据全到顶界"
        );
        // 空系列表:全空行
        let lines = braille_stacked(&[], 3, 2, 100.0, None);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| flat(l).chars().all(|c| c == ' ')));
        // 有限性:inf 数据被钳到顶界,不产生异常位(char0 左列是基线)
        let lines = braille_stacked(&[(vec![f64::INFINITY; 2], a)], 2, 2, 100.0, None);
        assert_eq!(flat(&lines[1]), "\u{28b8}\u{28ff}");
    }
}
