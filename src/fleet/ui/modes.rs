//! fleet 交互模式:轮询间隔档位、表排序、Σ 图形态、复制命令与键拆分。

use crate::fleet::model::NodeSample;

use super::*;
/// 间隔档位步进:+ 走到严格大于当前值的第一档,- 走到严格小于当前值的
/// 最近一档。当前值不在档位上(来自 fleet.conf,如 3s)时两个方向都不
/// 跳档(3s → + 是 5s、- 是 2s);已在最高档再 + 保持不动
pub fn step_interval(cur: u64, delta: i32) -> u64 {
    match delta.signum() {
        1 => INTERVALS.iter().copied().find(|&v| v > cur).unwrap_or(cur),
        -1 => INTERVALS
            .iter()
            .rev()
            .copied()
            .find(|&v| v < cur)
            .unwrap_or(INTERVALS[0]),
        _ => cur,
    }
}

/// 表排序模式:s 键循环;Cfg = fleet.conf/CLI 的声明序
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortMode {
    Cfg,
    Rx,
    Tx,
    Procs,
    Conns,
}

/// ¹fleet Σ 图形态:n 键循环;stack/hybrid 走堆叠色带(1..=8 节点),
/// line 走纯 Σ 线(与 >8 节点回落同一条 braille_graph 路)。
/// hybrid = 色带顶部叠一条 Σ 描线(总量轨迹,主监视器 hybrid 同款)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SumMode {
    Stack,
    Hybrid,
    Line,
}

impl SumMode {
    pub fn next(self) -> Self {
        match self {
            SumMode::Stack => SumMode::Hybrid,
            SumMode::Hybrid => SumMode::Line,
            SumMode::Line => SumMode::Stack,
        }
    }

    /// 反方向循环(菜单里的 ←)
    pub fn prev(self) -> Self {
        match self {
            SumMode::Stack => SumMode::Line,
            SumMode::Hybrid => SumMode::Stack,
            SumMode::Line => SumMode::Hybrid,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SumMode::Stack => "stack",
            SumMode::Hybrid => "hybrid",
            SumMode::Line => "line",
        }
    }
}

impl SortMode {
    pub fn next(self) -> Self {
        match self {
            SortMode::Cfg => SortMode::Rx,
            SortMode::Rx => SortMode::Tx,
            SortMode::Tx => SortMode::Procs,
            SortMode::Procs => SortMode::Conns,
            SortMode::Conns => SortMode::Cfg,
        }
    }

    /// 反方向循环(菜单里的 ←)
    pub fn prev(self) -> Self {
        match self {
            SortMode::Cfg => SortMode::Conns,
            SortMode::Rx => SortMode::Cfg,
            SortMode::Tx => SortMode::Rx,
            SortMode::Procs => SortMode::Tx,
            SortMode::Conns => SortMode::Procs,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortMode::Cfg => "cfg",
            SortMode::Rx => "rx",
            SortMode::Tx => "tx",
            SortMode::Procs => "procs",
            SortMode::Conns => "conns",
        }
    }
}

/// 展示序(纯函数):按模式降序排数值列;错误样本按 0 处理自然沉底,
/// 同值保持声明序(stable)。Cfg 直接返回声明序。
pub fn sorted_order(
    order: &[String],
    samples: &HashMap<String, NodeSample>,
    mode: SortMode,
) -> Vec<String> {
    let key = |s: &NodeSample| match mode {
        SortMode::Cfg => 0.0f64,
        SortMode::Rx => s.rx,
        SortMode::Tx => s.tx,
        SortMode::Procs => s.procs as f64,
        SortMode::Conns => s.conns as f64,
    };
    let mut v: Vec<String> = order.to_vec();
    if mode != SortMode::Cfg {
        v.sort_by(|a, b| {
            let va = samples.get(a).map(key).unwrap_or(0.0);
            let vb = samples.get(b).map(key).unwrap_or(0.0);
            vb.total_cmp(&va)
        });
    }
    v
}

/// c 键复制的控制命令(纯函数;pid 缺失给 None)。决策在 fleet,
/// 动手在用户终端——fleet 自身永不执行它。
pub fn kill_cmd(target: &str, pid: Option<u32>) -> Option<String> {
    let pid = pid?;
    // target/pid 全部来自本地状态(target 来自用户自己的配置,pid 是
    // u32),但仍按纪律 sanitize 一次
    Some(format!(
        "ssh {} 'kill {}'",
        crate::sanitize_text(target),
        pid
    ))
}

/// 告警键 `{规则}@{target}` → (规则, target)。规则永不含 @:取第一个 @
/// 的后段才是完整 target(可含 @,如 user@host;rsplit 会把它砍半)
pub fn split_key(k: &str) -> (String, String) {
    match k.split_once('@') {
        Some((rule, t)) => (rule.to_string(), t.to_string()),
        None => (k.to_string(), String::new()),
    }
}
