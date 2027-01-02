//! ¹fleet Σ 走线:时间网格/重采样、组段堆叠、盲文绘制。

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::ui::graph::braille_graph;
use crate::ui::{box_frame, disp_w, key_span, text_s, GraphMode, GRAPH_FLOOR};

use super::*;
pub(crate) fn draw_fleet(f: &mut Frame, area: Rect, view: &UiView, ui: &UiState) {
    let focused = ui.is_focused(BOX_FLEET);
    let up = view.order.iter().filter(|t| view.is_up(t)).count();
    let mut rest = vec![
        vec![text_s(format!("{} nodes", view.order.len()))],
        vec![text_s(format!("{up} up"))],
    ];
    if !view.alerts.is_empty() {
        rest.push(vec![Span::styled(
            format!("⚠ {}", view.alerts.len()),
            bold(alert_end()),
        )]);
    }
    rest.push(vec![
        key_span("-"),
        text_s(format!("poll {}s", view.interval)),
        key_span("+"),
    ]);
    // >8 台存活时渲染回落成纯 Σ 线:标题如实写 line,不许宣称画着色带。
    // 有归组则不回落——段单位是组,百机照样是 5 段色带
    let shown_mode = if up > STACK_FALLBACK_NODES && view.groups.is_empty() {
        SumMode::Line
    } else {
        ui.sum_mode
    };
    rest.push(vec![
        key_span("n"),
        text_s(format!(" graph {}", shown_mode.label())),
    ]);
    let inner = box_frame(
        f,
        area,
        box_title(area, BOX_FLEET + 1, "fleet", rest, border_net(), focused),
        border_net(),
        focused,
    );
    if inner.width < 10 || inner.height < 6 {
        return;
    }
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(2),
        Constraint::Length(1),
        Constraint::Min(2),
    ])
    .split(inner);

    // 堆叠段(节点身份色)先组好:走线与状态条图例共用一套色;
    // 段的样本按时间重采样到与 Σ 同一张均匀网格
    let width = chunks[2].width as usize;
    let ts: Vec<u64> = view.sum_hist.iter().map(|s| s.2).collect();
    let cuts = gap_cuts(&ts, view.interval);
    let ts_c: Vec<u64> = ts.iter().map(|&t| chart_time_of(&cuts, t)).collect();
    let grid = time_grid(&ts_c, view.interval, width);
    let stack = stack_bands(view, &grid, &cuts);

    // 节点状态条:每台一个 ▲ 在线 / ▼ 失败 / … 首轮未回,选中的加粗;
    // 在线节点用它的堆叠身份色(= 图例),回落 Σ 时保持 hi()。
    // 超宽按整条丢弃(与 footer 丢整个键同一习惯,不把名字拦腰截断),
    // 尾巴补 dim 的 +N 告诉用户还有几台没画出来
    let dimc = palette().dim;
    let avail = chunks[0].width as usize;
    let mut strip: Vec<Span> = vec![Span::styled(" ", dim())];
    let mut used = 1usize;
    let mut dropped = 0usize;
    for (i, t) in view.order.iter().enumerate() {
        let band_col = stack
            .as_ref()
            .and_then(|(_, _, colors)| colors.get(t).copied());
        let (mark, col) = match view.samples.get(t) {
            None => ("…", dimc),
            Some(s) if s.error.is_some() => ("▼", alert_end()),
            Some(_) => ("▲", band_col.unwrap_or_else(hi)),
        };
        let mut st = Style::new().fg(col);
        if *t == ui.sel_target {
            st = st.add_modifier(Modifier::BOLD);
        }
        let text = format!("{mark}{}  ", crate::sanitize_text(t));
        let w = disp_w(&text);
        if used + w > avail && strip.len() > 1 {
            dropped = view.order.len() - i;
            break;
        }
        used += w;
        strip.push(Span::styled(text, st));
    }
    if dropped > 0 {
        // +N 自己也要占宽:装不下就从尾部撤整条给它让位(撤掉的计入 N),
        // 不许让已画好的条目把标记顶出屏幕,标记被截成半个 + 等于没画。
        // N 每撤一条都会变大,宽度要在循环内重算
        loop {
            let marker = format!("+{dropped}");
            let mw = disp_w(&marker);
            if strip.len() <= 1 || used + mw <= avail {
                if strip.len() > 1 {
                    strip.push(Span::styled(marker, dim()));
                }
                break;
            }
            match strip.pop() {
                Some(sp) => {
                    used -= disp_w(&sp.content);
                    dropped += 1;
                }
                None => break,
            }
        }
    }
    f.render_widget(Paragraph::new(Line::from(strip)), chunks[0]);

    let cur = view.sum_hist.last().copied().unwrap_or((0.0, 0.0, 0));
    let has_hist = !view.sum_hist.is_empty();
    // 时间加权:x 轴 = 测量时间。样本带拍时间戳,重采样到窗口的均匀
    // 时间网格——拍距抖动(慢节点拖拍)被吸收,历史曲线横向速度恒定,
    // 事件的位置不再随拍距漂移。整段历史都参与重采样,不按「最后 width 个」
    // 截尾:截尾在调大间隔后只留窗口右侧一小段样本、左边整片补零(数据明明
    // 还在);网格按时间自己挑窗内的样本。历史本身覆盖整个运行时长——超容
    // 量时最旧一半两两合并(push_beat),老时段以粗分辨率留在图上
    let (rx_vals, tx_vals): (Vec<f64>, Vec<f64>) = view.sum_hist.iter().map(|s| (s.0, s.1)).unzip();
    let rx_hist = resample_time(&ts_c, &rx_vals, &grid);
    let tx_hist = resample_time(&ts_c, &tx_vals, &grid);
    let (rx_st, tx_st) = match &stack {
        Some((rx, tx, _)) => (Some(rx.clone()), Some(tx.clone())),
        None => (None, None),
    };
    for p in [
        Plot {
            head: chunks[1],
            graph: chunks[2],
            hist: &rx_hist,
            rate: cur.0,
            peak: if has_hist { ui.peak.0 } else { 0.0 },
            grad: download(),
            mark: "▼ RX",
            stacked: rx_st,
        },
        Plot {
            head: chunks[3],
            graph: chunks[4],
            hist: &tx_hist,
            rate: cur.1,
            peak: if has_hist { ui.peak.1 } else { 0.0 },
            grad: upload(),
            mark: "▲ TX",
            stacked: tx_st,
        },
    ] {
        draw_plot(f, p, shown_mode, ui.graph);
    }
}

/// Σ 走线的一段:行头所在行 + 图区 + 数据
pub(crate) struct Plot<'a> {
    head: Rect,
    graph: Rect,
    hist: &'a [f64],
    rate: f64,
    peak: f64,
    grad: Gradient,
    mark: &'static str,
    /// Some = 堆叠段(每节点一色);None = 原 Σ 单系列
    stacked: Option<Vec<Band>>,
}

/// 堆叠段上限:≤5 台全堆叠,6-8 台 top-5 + "其他",再多回落 Σ 单线
pub(crate) const STACK_MAX_BANDS: usize = 5;
pub(crate) const STACK_FALLBACK_NODES: usize = 8;

/// 节点身份色(堆叠段与状态条图例共用,按存活序取模;TX 图同色——
/// 色标的是节点不是方向)。五档取主题里**色相相距最远**的五族,且
/// 相邻两台绝不落在同一暖色系:绿 → 紫 → 橙 → 青 → 红(最常见的
/// 两台 = 绿 vs 紫,一眼分开)。第一档必须取 download 渐变的**起点**:
/// 终点会被主题拖向黄/青(omarchy 的 download 终点=黄,与 Σ 行头、
/// 亮值文字同族——0.3.3-beta 的百机截图实证:五段里黄占 93% 的点,
/// 整幅图糊成一个颜色),起点按"低载=绿"的语义守得住
pub(crate) fn band_color(i: usize) -> Color {
    match i % 5 {
        0 => download().at(0.0),
        1 => border_net(),
        2 => upload().at(1.0),
        3 => accent(),
        _ => alert_end(),
    }
}

/// 堆叠段 = (各拍值, 段色)
pub(crate) type Band = (Vec<f64>, Color);
/// 一张图(单方向)的堆叠段:自底向上的段序
pub(crate) type Bands = Vec<Band>;

/// 组堆叠段:None = 回落 Σ 单系列(没有活节点 / 活节点 > 8)。
/// 6-8 台时声明序前 5 段入堆,其余合成"其他"段(dim)。
/// **色与层序都 = 节点身份**:按声明序分配、跨拍稳定——流量排名不参与
/// (逐拍重排会让色带上下跳、节点换排名就换色,时序没法读,实拍抓过);
/// 面积图的正统语义就是固定层序 + 段厚表份额。
/// 返回 (rx 段, tx 段, 图例:节点 → 状态条颜色)
/// 图的「测量时间轴」上的中断表:Σ 历史里相邻样本的间隔超过
/// 2×interval 就是一次中断——space 暂停、系统休眠,或改小间隔之前的粗
/// 节拍。返回 (中断后首个样本的墙钟 ts, 到此累计抹掉的时间):中断多出
/// 的时间整段抹掉、只留一个名义步长,于是暂停前后两列相邻(拍轴时代的
/// 语义)。不折叠的后果有两个:空洞被两端样本线性插值成一段没人测量过
/// 的斜坡;暂停得比窗口久时,恢复后整幅历史都滑出窗口、画成一片「零」
pub(crate) fn gap_cuts(ts: &[u64], interval: u64) -> Vec<(u64, u64)> {
    let iv = interval.max(1);
    let mut cuts = Vec::new();
    let mut cut = 0u64;
    for (i, &t) in ts.iter().enumerate().skip(1) {
        // 样本 ts 单调不降;真出现回拨(理论上不该有)按无中断处理
        if let Some(gap) = t.checked_sub(ts[i - 1]).filter(|&g| g > 2 * iv) {
            cut += gap - iv;
            cuts.push((t, cut));
        }
    }
    cuts
}

/// 墙钟 ts → 测量时间轴上的 ts(同一张中断表对所有序列生效:Σ 与每台
/// 节点的历史共享同一批中断点,各序列的样本才落在同一列)
pub(crate) fn chart_time_of(cuts: &[(u64, u64)], t: u64) -> u64 {
    let i = cuts.partition_point(|&(at, _)| at <= t);
    let cut = if i == 0 { 0 } else { cuts[i - 1].1 };
    t.saturating_sub(cut)
}

/// 显示网格:width 个点按轮询间隔铺满标称窗口(右端 = 末样本 ts,向左
/// 每列退一个 interval)。样本按 ts 落位到这张标称网格——早场数据
/// 不足时左侧留空(补零语义不变),拍距抖动由重采样吸收
pub(crate) fn time_grid(ts: &[u64], interval: u64, width: usize) -> Vec<u64> {
    let width = width.max(1);
    let last = ts.last().copied().unwrap_or(0);
    let iv = interval.max(1);
    (0..width)
        .map(|c| last.saturating_sub((width - 1 - c) as u64 * iv))
        .collect()
}

/// 时间加权重采样:(ts, val) 样本(单调不降)映射到均匀网格 grid。
/// 网格点早于首样本 → 0(节点入表前的左补零语义不变);两样本之间
/// 线性插值——拍距抖动被吸收,x 轴 = 测量时间(中断已由 gap_cuts 折叠,
/// 这里相邻样本最多隔一个名义步长)
pub(crate) fn resample_time(ts: &[u64], vals: &[f64], grid: &[u64]) -> Vec<f64> {
    if ts.is_empty() || vals.is_empty() {
        return vec![0.0; grid.len()];
    }
    let mut out = Vec::with_capacity(grid.len());
    let mut i = 0usize; // 区间左端游标
    for &t in grid {
        while i + 1 < ts.len() && ts[i + 1] <= t {
            i += 1;
        }
        if t < ts[0] {
            out.push(0.0);
        } else if i + 1 < ts.len() && ts[i + 1] > t {
            let (t0, t1) = (ts[i], ts[i + 1]);
            let f = (t - t0) as f64 / (t1 - t0) as f64;
            out.push(vals[i] + (vals[i + 1] - vals[i]) * f);
        } else {
            out.push(vals[i]);
        }
    }
    out
}

pub(crate) fn stack_bands(
    view: &UiView,
    grid: &[u64],
    cuts: &[(u64, u64)],
) -> Option<(Bands, Bands, HashMap<String, Color>)> {
    let alive: Vec<&String> = view
        .order
        .iter()
        .filter(|t| view.samples.get(*t).is_some_and(|s| s.error.is_none()))
        .collect();
    if alive.is_empty() {
        return None;
    }
    // 有归组:段单位 = 组(组内成员的走线逐列加总)。台数不再触发回落
    // ——百机的可读性正来自段变粗;>5 组时声明序前 5 组具名,其余合成
    // "其他"段(dim),与单表时代的口径同构
    if !view.groups.is_empty() {
        return Some(group_bands(view, grid, cuts, &alive));
    }
    // 无归组:>8 台存活回落纯 Σ 线(P5 重构时一度弄丢,单表时代口径)
    if alive.len() > STACK_FALLBACK_NODES {
        return None;
    }
    // 段序 = 声明序,跨拍固定(流量排名逐拍重排会让色带上下跳,时序没法
    // 读;面积图的正统语义就是固定层序 + 段厚表份额)。>5 台时声明序前
    // 5 段入堆,其余进"其他"段
    let stack_order: Vec<&String> = alive.iter().take(STACK_MAX_BANDS).copied().collect();
    // 身份色:按**全表声明序**的下标取色(不是存活列表里的序——按存活序
    // 会随掉线漂移,前面一台掉线、后面全体换色)。掉线节点不进图例/不画
    // 段,它的档位空着;极端情况(两台入堆节点声明位相差 ≥5)会撞色,
    // 换来的是任何存活变化都不再换色——稳定性优先
    let mut color_of: HashMap<String, Color> = view
        .order
        .iter()
        .enumerate()
        .map(|(i, t)| ((*t).clone(), band_color(i)))
        .collect();
    for t in &alive {
        if !stack_order.contains(t) {
            color_of.insert((*t).clone(), palette().dim);
        }
    }

    // 每节点样本重采样到 Σ 的均匀时间网格(短历史的节点左补零,与
    // braille_stacked 的补零语义一致);与 Σ 共用同一张中断表
    let hist = |t: &String, kind: usize| -> Vec<f64> {
        match view.node_hist.get(t) {
            Some(h) => {
                let (ts, vals): (Vec<u64>, Vec<f64>) = h
                    .iter()
                    .map(|p| (chart_time_of(cuts, p.2), if kind == 0 { p.0 } else { p.1 }))
                    .unzip();
                resample_time(&ts, &vals, grid)
            }
            None => vec![0.0; grid.len()],
        }
    };
    let mut rx: Bands = Vec::new();
    let mut tx: Bands = Vec::new();
    for (list, kind) in [(&mut rx, 0usize), (&mut tx, 1)] {
        *list = stack_order
            .iter()
            .map(|t| (hist(t, kind), color_of[t.as_str()]))
            .collect();
    }
    if stack_order.len() < alive.len() {
        // "其他"段:剩余节点各自重采样到同一网格后逐列加总
        // (时间对齐让"按位对齐短者"的老办法可以退休)
        let rest: Vec<&String> = alive
            .iter()
            .filter(|t| !stack_order.contains(t))
            .copied()
            .collect();
        let sum = |kind: usize| -> Vec<f64> {
            rest.iter()
                .map(|t| hist(t, kind))
                .fold(vec![0.0; grid.len()], |acc, v| {
                    acc.iter().zip(&v).map(|(a, b)| a + b).collect()
                })
        };
        rx.push((sum(0), palette().dim));
        tx.push((sum(1), palette().dim));
    }
    Some((rx, tx, color_of))
}

/// 组Σ段:每组的段值 = 组内存活的走线逐列加总(全部重采样到 Σ 同一张
/// 均匀网格);段序 = 声明序跨拍固定;前 STACK_MAX_BANDS 组具名取身份
/// 色,其余组(含 other 桶)合成 dim 的"其他"段。color_of 仍按 target
/// 键——状态条每台一个标记,颜色 = 它所在组的段色(同组同色,组的
/// 图例语义由状态条天然承担)
fn group_bands(
    view: &UiView,
    grid: &[u64],
    cuts: &[(u64, u64)],
    alive: &[&String],
) -> (Bands, Bands, HashMap<String, Color>) {
    let hist = |t: &String, kind: usize| -> Vec<f64> {
        match view.node_hist.get(t) {
            Some(h) => {
                let (ts, vals): (Vec<u64>, Vec<f64>) = h
                    .iter()
                    .map(|p| (chart_time_of(cuts, p.2), if kind == 0 { p.0 } else { p.1 }))
                    .unzip();
                resample_time(&ts, &vals, grid)
            }
            None => vec![0.0; grid.len()],
        }
    };
    let alive_set: std::collections::HashSet<&String> = alive.iter().copied().collect();
    // 每组取活成员;全灭的组不占段(段位空着,与单表时代掉线节点同款)
    let buckets: Vec<(String, Vec<&String>)> = view
        .groups
        .iter()
        .map(|g| {
            (
                g.name.clone(),
                g.targets
                    .iter()
                    .filter(|t| alive_set.contains(*t))
                    .collect::<Vec<&String>>(),
            )
        })
        .filter(|(_, v)| !v.is_empty())
        .collect();
    let mut color_of: HashMap<String, Color> = HashMap::new();
    let named = buckets.len().min(STACK_MAX_BANDS);
    let sum = |members: &[&String], kind: usize| -> Vec<f64> {
        members
            .iter()
            .map(|t| hist(t, kind))
            .fold(vec![0.0; grid.len()], |acc, v| {
                acc.iter().zip(v).map(|(a, b)| a + b).collect()
            })
    };
    let mut rx: Bands = Vec::new();
    let mut tx: Bands = Vec::new();
    for (i, (_name, members)) in buckets.iter().enumerate() {
        let col = if i < named {
            band_color(i)
        } else {
            palette().dim
        };
        for t in members.iter() {
            color_of.insert((*t).clone(), col);
        }
        if i < named {
            // 具名段:一段一组
            rx.push((sum(members, 0), col));
            tx.push((sum(members, 1), col));
        }
    }
    if buckets.len() > named {
        // 溢出组(声明序靠后)全体合成一个 dim 段——段的"其他"语义与
        // 单表时代同构,只是桶从节点变成了组
        let rest: Vec<&String> = buckets[named..]
            .iter()
            .flat_map(|(_, m)| m.iter().copied())
            .collect();
        rx.push((sum(&rest, 0), palette().dim));
        tx.push((sum(&rest, 1), palette().dim));
    }
    (rx, tx, color_of)
}

/// 一段 Σ 走线:`▼ RX 15.7KiB/s  peak 120KiB/s` 行头 + 盲文图
pub(crate) fn draw_plot(f: &mut Frame, p: Plot<'_>, sum: SumMode, mode: GraphMode) {
    let Plot {
        head,
        graph,
        hist,
        rate,
        peak,
        grad,
        mark,
        stacked,
    } = p;
    let col = grad.at(0.5);
    // 刻度 = max(台阶峰值, 窗口内 Σ 的最大值),三种形态与主监视器同一规则
    // (braille_graph 内部就是这么算的)。没有窗口最大值兜底的话,台阶峰值
    // 每拍砍半、很快落到窗内某个旧样本之下,那个样本就被贴顶裁剪——一次
    // 突发在头几拍里被削平,看不出它有多大,"旧样本保持形状"对堆叠图不成立
    let win_max = hist.iter().copied().fold(0.0f64, f64::max);
    let shown = peak.max(win_max);
    let scale = GRAPH_FLOOR.max(shown);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!(" {mark} "), bold(col)),
            Span::styled(fmt_speed(rate), bold(col)),
            // 首轮未回没有峰值可报(阻尼下限 1B/s 只是防零除,不是数据);
            // 报的是图实际用的刻度——只报台阶峰值的话,尖峰还在窗口里时
            // 标签会低于刻度(尖峰画在半高,标签却写着更小的数);流量整体
            // 低于 GRAPH_FLOOR 时同理——图按下限画,标签不能报一个更小的数
            Span::styled(
                if peak > 0.0 {
                    format!("   peak {}", fmt_speed(scale))
                } else {
                    String::new()
                },
                dim(),
            ),
        ])),
        head,
    );
    // 堆叠:每节点一段身份色;line 形态才放弃色带;hybrid 在色带顶部叠
    // 一条本系列色的 Σ 描线
    let lines = match (&stacked, sum) {
        (Some(bands), s) if !bands.is_empty() && s != SumMode::Line => {
            let line = if s == SumMode::Hybrid {
                Some(col)
            } else {
                None
            };
            crate::ui::graph::braille_stacked(
                bands,
                graph.width as usize,
                graph.height as usize,
                scale,
                line,
            )
        }
        _ => braille_graph(
            hist,
            graph.width as usize,
            graph.height as usize,
            scale,
            grad,
            mode,
            1.0,
        ),
    };
    f.render_widget(Paragraph::new(lines), graph);
}
