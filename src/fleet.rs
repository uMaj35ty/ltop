//! fleet:SSH 多机聚合(0.3.0-beta)。
//!
//! 管理机通过 SSH 周期拉取各节点的 `ltop --json`(schema v1),聚合为
//! 一张总览表;节点只需已装 ltop(任意 ≥0.2.3 版本),零新增软件。
//! 模块分工:`model` 纯函数(聚合/错误分类)、`poll` ssh 拉取、
//! `sched` 轮询调度(每节点独立节奏,走线与告警按节拍推进)、`cfg`
//! fleet.conf、`setup` 密钥 doctor、`ui` TUI 渲染;本文件是入口、
//! 共享态与两个前端的接线。凭据红线:BatchMode 密钥专用,不存
//! 不问密码(见 SECURITY.md fleet 段)。

mod alerts;
mod cfg;
pub(crate) mod model;
mod notify;
mod poll;
mod sched;
mod setup;
mod ui;

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::ui::disp_w;

use model::NodeSample;
use snapshot::Snapshot;

/// interval/timeout 的上界(秒):u64::MAX 会让 Instant + Duration 直接
/// panic,而且 1 小时以上的轮询间隔没有现实意义
const MAX_SECS: u64 = 3600;

fn clamp_secs(v: u64) -> u64 {
    v.clamp(1, MAX_SECS)
}

use crate::snapshot;

/// 轮询共享态:poller 线程写,前端(CLI 打印/TUI 绘制)读。
/// 失败轮保留上一轮 raw/last_ok(不"瞬时空白"),样本行换成错误行。
struct FleetShared {
    order: Vec<String>,
    /// 归组(UI 多盒与 Σ 组色带的依据;空 = 单表旧路径)。启动时解析
    /// 一次,节点表不变它就不变
    groups: Vec<cfg::Grouping>,
    samples: HashMap<String, NodeSample>,
    raws: HashMap<String, Snapshot>,
    last_ok: HashMap<String, u64>,
    /// 每个节点的入库序号:节拍据此分辨"这一拍有没有新样本"
    ver: HashMap<String, u64>,
    /// 每节点最近一份成功快照的指纹 (meta.ts, rx位, tx位):http 传输下
    /// serve 每个节点 tick 才发布一份,管理机拉得比它快时同一份快照会被
    /// 拉到多次——指纹不变就不推进 ver,否则迟滞会被一次测量喂满(发射
    /// 与解除都错)。光比 meta.ts 不够:ts 只有秒级分辨率,ssh 传输里
    /// r 键 kick 出的同秒新测量会被冤枉成缓存——速率位也比对,同秒的
    /// 两次真实测量速率几乎必然不同
    last_key: HashMap<String, (u64, u64, u64)>,
    /// Σ(非错误节点)rx/tx 走线,每个节拍一个样本(TUI 走线用)。
    /// 第三个位 = 拍的 unix 秒:绘制按真实时间重采样(见 ui::resample_time
    /// 的注释——拍距抖动不许扭曲 x 轴)
    sum_hist: Vec<(f64, f64, u64)>,
    /// 每节点 (rx, tx) 走线,每拍一个样本(堆叠走线用;失联拍推 0,
    /// 与 Σ 的"缺席即归零"口径一致)。ts 口径同 sum_hist
    node_hist: HashMap<String, Vec<(f64, f64, u64)>>,
    /// 当前活跃告警(引擎 active():完整状态,poller 每拍更新)
    pub alerts: Vec<alerts::AlertActive>,
    /// 已推进的节拍数
    round: u64,
}

/// 走线历史按**时间跨度**留存:最近 HIST_HORIZON_S 秒内的样本全保留,
/// 更老的按 ts 丢掉(Σ 与每台节点同款)。按拍数留存的旧策略只有 240 拍
/// ——1s 节拍下只覆盖 4 分钟,调大间隔后的宽窗口(列数 × 新间隔秒)
/// 拿这点历史去铺,左侧必然大片补零;按时间留存之后,窗口有多宽就画
/// 多长的真实测量,左侧空着的只有「ltop 还没跑那么久」的部分。
/// 内存上限与跨度成正比:1s 节拍跑满 4 小时 = 14400 样本/序列
/// (24B → 345KB),Σ + 64 台节点 ≈ 22MB 封顶;间隔越大样本越少
const HIST_HORIZON_S: u64 = 4 * 3600;
/// 保险丝:跨度上限在最小节拍(1s)下的样本数是 14400,这里留足余量;
/// 只防时间倒流之类的病态输入把 Vec 撑爆
const SUM_HIST_CAP: usize = 16_384;

/// 走线历史推进一步:追加,然后按时间跨度丢最旧(Σ 与每台节点共用)
pub(crate) fn push_beat(hist: &mut Vec<(f64, f64, u64)>, rx: f64, tx: f64, ts: u64) {
    hist.push((rx, tx, ts));
    let horizon_start = ts.saturating_sub(HIST_HORIZON_S);
    let drop = hist.partition_point(|s| s.2 < horizon_start);
    // 至少留最新一个:长时间停走(休眠过夜)后的一步不能把历史清空
    let drop = drop.min(hist.len() - 1);
    if drop > 0 {
        hist.drain(..drop);
    }
    if hist.len() > SUM_HIST_CAP {
        let over = hist.len() - SUM_HIST_CAP;
        hist.drain(..over);
    }
}

impl FleetShared {
    fn new(nodes: &[cfg::NodeCfg], groups: Vec<cfg::Grouping>) -> Self {
        FleetShared {
            order: nodes.iter().map(|n| n.target.clone()).collect(),
            groups,
            samples: HashMap::new(),
            raws: HashMap::new(),
            last_ok: HashMap::new(),
            ver: HashMap::new(),
            last_key: HashMap::new(),
            sum_hist: Vec::new(),
            node_hist: HashMap::new(),
            alerts: Vec::new(),
            round: 0,
        }
    }

    /// 一个节点的一次拉取落地:谁先拉完谁先入库,不等别的节点。
    /// 成功才更新 raw/last_ok;指纹(meta.ts+速率位)与上一份成功快照
    /// 相同(serve 的缓存被重复拉到)则不推进 ver——那份样本当拍冻结,
    /// 不当新测量
    fn commit(&mut self, r: poll::NodeRound, now: u64) {
        let target = &r.sample.target;
        let mut fresh = true;
        if r.sample.error.is_none() {
            if let Some(raw) = &r.raw {
                let key = (raw.meta.ts, r.sample.rx.to_bits(), r.sample.tx.to_bits());
                fresh = self.last_key.get(target).copied() != Some(key);
                self.last_key.insert(target.clone(), key);
            }
            self.last_ok.insert(target.clone(), now);
        }
        if let Some(raw) = r.raw {
            self.raws.insert(r.sample.target.clone(), raw);
        }
        if fresh {
            *self.ver.entry(r.sample.target.clone()).or_insert(0) += 1;
        }
        self.samples.insert(r.sample.target.clone(), r.sample);
    }

    /// Σ 走线推进一步:合计当前所有非错误节点的最新样本;每节点
    /// (rx, tx) 走线同步推一个点(失联/未回拍 = 0,堆叠段塌缩)。
    /// 每点带拍的 unix 秒:绘制按真实时间重采样,x 轴 = 时间而非拍序
    fn push_sum(&mut self, now: u64) {
        let mut sum = (0.0f64, 0.0f64);
        for t in &self.order {
            if let Some(s) = self.samples.get(t).filter(|s| s.error.is_none()) {
                sum.0 += s.rx;
                sum.1 += s.tx;
            }
            let pt = match self.samples.get(t).filter(|s| s.error.is_none()) {
                Some(s) => (s.rx, s.tx, now),
                None => (0.0, 0.0, now),
            };
            let h = self.node_hist.entry(t.clone()).or_default();
            push_beat(h, pt.0, pt.1, pt.2);
        }
        self.round += 1;
        push_beat(&mut self.sum_hist, sum.0, sum.1, now);
    }

    /// 一组拉取一起落地再推进一步(测试的直连路径)
    #[cfg(test)]
    fn apply(&mut self, rounds: Vec<poll::NodeRound>, now: u64) {
        for r in rounds {
            self.commit(r, now);
        }
        self.push_sum(now);
    }

    /// UI 每帧取的小视图:raws 只带本帧要展开的那几个节点(选中行与
    /// 详情弹窗),避免整帧克隆全部快照
    fn view(&self, want: &[String], now: u64, interval: u64) -> ui::UiView {
        let mut raws = HashMap::new();
        for t in want {
            if let Some(r) = self.raws.get(t) {
                raws.insert(t.clone(), r.clone());
            }
        }
        // 图只画在线节点的走线(stack_bands 只吃 alive),node_hist 就只
        // 带在线的:留存上限从 240 提到 2048 之后,整表克隆的尺寸不再是
        // 小数(64 台 × 上限 ≈ 3MB/帧)
        let node_hist = self
            .node_hist
            .iter()
            .filter(|(t, _)| self.samples.get(*t).is_some_and(|s| s.error.is_none()))
            .map(|(t, h)| (t.clone(), h.clone()))
            .collect();
        ui::UiView {
            order: self.order.clone(),
            groups: self.groups.clone(),
            samples: self.samples.clone(),
            node_hist,
            raws,
            round: self.round,
            sum_hist: self.sum_hist.clone(),
            alerts: self.alerts.clone(),
            last_ok: self.last_ok.clone(),
            now,
            interval,
        }
    }
}

/// 一个节拍的账本(TUI/CLI 共用):失联连击 → 告警评估 → Σ 走线 →
/// 活跃告警,返回待发事件。速率类规则只拿"这一拍有新样本"的节点评估:
/// 同一份样本被连续两拍看到,迟滞会把一次测量算成两次(慢节点、小间隔
/// 下必然发生);node-down 例外,它数的是节拍不是测量
fn evaluate(
    shared: &mut FleetShared,
    engine: &mut alerts::AlertEngine,
    miss: &mut HashMap<String, u32>,
    seen: &mut HashMap<String, u64>,
    now: u64,
) -> Vec<alerts::AlertEvent> {
    // 逐节点失败节拍连击(node-down 用;成功归零)。还没有样本的节点
    // (首次拉取在飞)不算失联
    for t in &shared.order {
        match shared.samples.get(t).map(|x| x.error.is_some()) {
            Some(true) => *miss.entry(t.clone()).or_insert(0) += 1,
            Some(false) => {
                miss.insert(t.clone(), 0);
            }
            None => {}
        }
    }
    let evals: Vec<alerts::NodeEval> = shared
        .order
        .iter()
        .map(|t| {
            let ver = shared.ver.get(t).copied().unwrap_or(0);
            let fresh = ver > 0 && seen.insert(t.clone(), ver).is_none_or(|old| old != ver);
            let m = miss.get(t).copied().unwrap_or(0);
            if fresh {
                alerts::NodeEval {
                    target: t,
                    sample: shared.samples.get(t),
                    snap: shared.raws.get(t),
                    miss: m,
                }
            } else {
                alerts::NodeEval {
                    target: t,
                    sample: None,
                    snap: None,
                    miss: m,
                }
            }
        })
        .collect();
    let evs = engine.evaluate(&evals, now);
    shared.push_sum(now);
    shared.alerts = engine.active();
    evs
}

/// --once:所有节点同步各拉一次后一起评估(脚本语义)。每一份都是新
/// 样本,所以不经过"只评估新样本"的闸门
fn apply_round(
    shared: &mut FleetShared,
    engine: &mut alerts::AlertEngine,
    miss: &mut HashMap<String, u32>,
    rounds: Vec<poll::NodeRound>,
    now: u64,
) -> Vec<alerts::AlertEvent> {
    for r in rounds {
        shared.commit(r, now);
    }
    evaluate(shared, engine, miss, &mut HashMap::new(), now)
}

/// 事件 → 双语通知话术(TUI/CLI 共用)。键 = "{规则}@{target}",按第一个
/// @ 切开(见 ui::split_key:target 自身可含 @,如 user@host)
fn alert_notice(ev: alerts::AlertEvent, zh: bool) -> (String, String) {
    match ev {
        alerts::AlertEvent::Fire(_, m) | alerts::AlertEvent::ReFire(_, m) => {
            // 话术进通知与 stdout:proc 名/节点名来自 fleet.conf(用户手
            // 写),出口统一过一道 sanitize(状态话术内部已sanitize 远端
            // 字符串,这里是最后的闸门)
            ("⚠ ltop fleet".to_string(), crate::sanitize_text(&m))
        }
        alerts::AlertEvent::Clear(k, appendix) => {
            // 节点和规则都报:一台挂着多条规则时,"已解除"才说得清是哪条
            let (rule, target) = ui::split_key(&k);
            let (rule, target) = (crate::sanitize_text(&rule), crate::sanitize_text(&target));
            // 附录(new-device 段中检测到但没来得及通告的设备,内容已
            // 在引擎侧 sanitize):解除时一并交代,不许检测了没人知道
            let extra = appendix
                .map(|a| {
                    crate::pick_s(
                        zh,
                        &format!(" (also seen: {a})"),
                        &format!("(期间还见到:{a})"),
                    )
                })
                .unwrap_or_default();
            (
                "✓ ltop fleet".to_string(),
                crate::pick_s(
                    zh,
                    &format!("resolved: {target} — {rule}{extra}"),
                    &format!("已解除:{target}({rule}){extra}"),
                ),
            )
        }
    }
}

/// --once 用的一轮:逐节点并发拉取(每节点一个线程),按节点表顺序返回
fn poll_round(
    nodes: &[cfg::NodeCfg],
    poll: Duration,
    master: bool,
    zh: bool,
    stop: Option<&AtomicBool>,
) -> Vec<poll::NodeRound> {
    // 并发闸:与常驻 Sched 同一条 32 在飞的防线(256 台 --once 不许
    // 变成 256 个并发 ssh——fork bomb 防线的二轮评审后门,已焊死)。
    // 闸在 scope 外层:scope 体内的局部量活不过 'env,进不了线程
    let gate = sched::PullGate::new();
    std::thread::scope(|s| {
        let g = &gate;
        let handles: Vec<_> = nodes
            .iter()
            .map(|n| {
                s.spawn(move || {
                    let _permit = g.acquire();
                    poll::pull_node(n, poll, master, zh, stop)
                })
            })
            .collect();
        handles
            .into_iter()
            .zip(nodes)
            .map(|(h, n)| match h.join() {
                Ok(round) => round,
                // 拉取线程 panic:按失败样本入库(退出码如实反映、表格有
                // 一行 ⚠),不许当「没拉过」——节点凭空消失且 --once 的
                // 退出码不反映事故。轮询调度的 reap 对 join Err 同口径
                Err(_) => poll::NodeRound {
                    sample: model::failed_parts(
                        &n.target,
                        model::fail_parts(
                            zh,
                            model::FailKind::Other,
                            &n.target,
                            "pull thread panicked",
                        ),
                    ),
                    raw: None,
                },
            })
            .collect()
    })
}

/// poller 控制信号(TUI 事件循环写):三个独立布尔。
/// 刻意不用单个 u8 命令字——swap 消费模式会把 PAUSE 当一次性命令
/// 吞掉(UI 显示已暂停、poller 照跑的假死,冒烟实测抓到)。
/// pause/stop 是电平信号谁读都行;refresh 是一次性脉冲,由 poller
/// 独占消费(swap false)。
#[derive(Clone, Default)]
struct PollerCtl {
    stop: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    refresh: Arc<AtomicBool>,
    /// 当前轮询间隔(秒):- / + 键在运行中改,下一个节拍生效
    interval: Arc<AtomicU64>,
}

/// 真拉取:按节点的传输方式分派(调度器到点调用,各在各的线程里)
fn fetch_fn(timeout: u64, master: bool, zh: bool) -> sched::FetchFn {
    Arc::new(move |n, stop| poll::pull_node(n, Duration::from_secs(timeout), master, zh, stop))
}

/// 后台轮询线程(TUI):调度器按真实时钟推进,每个节拍把告警事件发出去。
/// 通知在锁外发:notify-send/osascript 是子进程,不占共享态
fn spawn_poller(
    nodes: Vec<cfg::NodeCfg>,
    timeout: u64,
    master: bool,
    zh: bool,
    shared: Arc<Mutex<FleetShared>>,
    ctl: PollerCtl,
    rules: Vec<alerts::AlertRule>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let on_tick = |events: Vec<alerts::AlertEvent>| {
            for ev in events {
                let (title, body) = alert_notice(ev, zh);
                notify::send(&title, &body);
            }
        };
        sched::Sched::new(nodes, ctl, rules, zh, fetch_fn(timeout, master, zh))
            .run(&shared, on_tick)
    })
}

const FLEET_USAGE: &str = "ltop fleet [OPTIONS]        poll nodes and aggregate
ltop fleet setup <TARGET> [--cmd <COMMAND>]
                            install a key on a node and verify it

OPTIONS:
    --host <TARGET>   node to poll, repeatable (SSH target; key auth
                      required; reads ~/.config/ltop/fleet.conf when
                      omitted)
    --cmd <COMMAND>   remote command for the most recent --host (or the
                      default for later ones). default: ltop --json — on
                      macOS give the full path, non-interactive ssh has no
                      PATH additions. ssh transport only
    --transport <T>   ssh (default) or http for the most recent --host.
                      http pulls the node's `ltop serve` endpoint through
                      an `ssh -W` tunnel — the node must run `ltop serve`
    --port <N>        serve port for the most recent http host (default 7777)
    --token <HEX>     serve Bearer token for the most recent http host
                      (required; node side: ~/.local/state/ltop/serve-token)
                      like --cmd, --transport/--port/--token given before
                      any --host arm the default for later hosts; explicit
                      --transport/--port values override fleet.conf on
                      --save, unset ones keep it
    --save            persist the effective node list to fleet.conf
    --once            one round and exit, non-interactive (default: TUI
                      when on a terminal, else the same table-per-round
                      loop). Alerts evaluate this single round (hysteresis
                      and node-down thresholds drop to 1; `new-device`
                      still needs the resident daemon's baseline) and the
                      process exits 1 when any node failed or an alert
                      fired — cron/CI can gate on the exit code
    --interval <S>    seconds between rounds (default 2, min 1)
    --timeout <S>     per-node pull timeout (default 15)
    --theme <FILE>    theme file for the TUI (default: the theme saved by the
                      main ltop view)
    -h, --help        this help";

pub struct FleetOpts {
    /// None = 用 fleet.conf 的节点表
    pub hosts: Option<Vec<cfg::NodeCfg>>,
    pub once: bool,
    pub interval: Option<u64>,
    pub timeout: Option<u64>,
    pub save: bool,
    /// CLI 表只看 rx 最高的 N 行(百机下 head 脚本的带宽阀);None = 全表
    pub top: Option<usize>,
    /// CLI 表只看 target 以它开头的行;None = 不过滤
    pub node: Option<String>,
}

/// --host/--cmd 会原样写进 fleet.conf:控制字符(换行/回车/NUL)能凭一次
/// --save 注入任意行,解析期直接拒掉;长度同样封顶(1024 字符对合法的
/// ssh target/远端命令绰绰有余),别让一行塞爆 conf 或模板
fn reject_control_chars(v: &str) -> Result<()> {
    const MAX_LEN: usize = 1024;
    if v.chars().any(|c| c == '\n' || c == '\r' || c == '\0') {
        bail!(
            "{}",
            crate::pick_s(
                zh_lazy(),
                "ltop fleet: --host/--cmd must not contain control characters (newline/CR/NUL)",
                "ltop fleet: --host/--cmd 不能含控制字符(换行/回车/NUL)",
            )
        );
    }
    if v.chars().count() > MAX_LEN {
        bail!(
            "{}",
            crate::pick_s(
                zh_lazy(),
                &format!("ltop fleet: --host/--cmd must be at most {MAX_LEN} characters"),
                &format!("ltop fleet: --host/--cmd 最长 {MAX_LEN} 字符"),
            )
        );
    }
    Ok(())
}

/// parse_args 还没拿到 zh,单独取一次
fn zh_lazy() -> bool {
    crate::cli_lang_zh()
}

/// None = 已打印 help(正常退出路径)
pub fn parse_args(args: &[String]) -> Result<Option<FleetOpts>> {
    let zh = crate::cli_lang_zh();
    let mut hosts: Vec<cfg::NodeCfg> = Vec::new();
    let mut cmd = cfg::DEFAULT_CMD.to_string();
    // 最近一个 --host 的 http 侧属性(--transport/--port/--token 同 --cmd
    // 的配对规则;其前则成为后续主机的默认)。*_set = 值是显式给的:
    // merge_hosts 只认显式值,Ssh/7777 既是默认又是合法选项,把默认当
    // 显式会让 `--transport ssh --save` 永远改不回 ssh
    let mut transport = cfg::Transport::Ssh;
    let mut transport_set = false;
    let mut port = cfg::DEFAULT_PORT;
    let mut port_set = false;
    let mut token: Option<String> = None;
    let mut once = false;
    let mut interval = None;
    let mut timeout = None;
    let mut save = false;
    let mut top = None;
    let mut node = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{FLEET_USAGE}");
                return Ok(None);
            }
            "--host" => {
                let v = args.get(i + 1).context(crate::pick_s(
                    zh,
                    "--host needs a target",
                    "--host 需要一个目标",
                ))?;
                reject_control_chars(v)?;
                if cfg::NodeCfg::target_rejected(v) {
                    bail!(
                        "{}",
                        crate::pick_s(
                            zh,
                            "--host target may not start with '-' (ssh would parse it as an option)",
                            "--host 的 target 不能以 '-' 开头(ssh 会把它当成自己的选项)"
                        )
                    );
                }
                if hosts.len() >= cfg::MAX_NODES {
                    bail!(
                        "{}",
                        crate::pick_s(
                            zh,
                            &format!("--host: node table is capped at {} nodes", cfg::MAX_NODES),
                            &format!("--host: 节点表上限 {} 台", cfg::MAX_NODES)
                        )
                    );
                }
                hosts.push(cfg::NodeCfg {
                    target: v.clone(),
                    cmd: Some(cmd.clone()).filter(|c| *c != cfg::DEFAULT_CMD),
                    transport,
                    port,
                    token: token.clone(),
                    transport_set,
                    port_set,
                });
                // cmd 保持"其前则成为后续主机的默认"(帮助所说);transport/
                // port/token 只属于刚入表的这台,不许泄给之后的 --host
                // (旧版会把 air 的 token 静默配到 fedora 上)
                transport = cfg::Transport::Ssh;
                transport_set = false;
                port = cfg::DEFAULT_PORT;
                port_set = false;
                token = None;
                i += 1;
            }
            // --cmd 应用于最近一个 --host(其前则成为后续主机的默认)
            "--cmd" => {
                let v = args
                    .get(i + 1)
                    .context(crate::pick_s(zh, "--cmd needs a value", "--cmd 需要一个值"))?
                    .clone();
                reject_control_chars(&v)?;
                match hosts.last_mut() {
                    Some(h) => h.cmd = Some(v),
                    None => cmd = v,
                }
                i += 1;
            }
            "--transport" => {
                let v = args.get(i + 1).context(crate::pick_s(
                    zh,
                    "--transport needs ssh or http",
                    "--transport 需要 ssh 或 http",
                ))?;
                let tr = cfg::Transport::parse(v).context(crate::pick_s(
                    zh,
                    &format!("--transport must be ssh or http, got {v:?}"),
                    &format!("--transport 只能是 ssh 或 http,实得 {v:?}"),
                ))?;
                // 已有 host:只改最近那台(帮助所说 "for the most recent
                // --host"),不许再把值 arm 给之后的 --host;还没有 host:
                // 才成为后续主机的默认
                match hosts.last_mut() {
                    Some(h) => {
                        h.transport = tr;
                        h.transport_set = true;
                    }
                    None => {
                        transport = tr;
                        transport_set = true;
                    }
                }
                i += 1;
            }
            "--port" => {
                let p = args
                    .get(i + 1)
                    .and_then(|v| v.parse::<u16>().ok())
                    .filter(|p| *p > 0)
                    .context(crate::pick_s(
                        zh,
                        "--port needs a TCP port number",
                        "--port 需要一个 TCP 端口号",
                    ))?;
                match hosts.last_mut() {
                    Some(h) => {
                        h.port = p;
                        h.port_set = true;
                    }
                    None => {
                        port = p;
                        port_set = true;
                    }
                }
                i += 1;
            }
            "--token" => {
                let v = args
                    .get(i + 1)
                    .context(crate::pick_s(zh, "--token needs a value", "--token 需要一个值"))?
                    .clone();
                reject_control_chars(&v)?;
                match hosts.last_mut() {
                    Some(h) => h.token = Some(v),
                    None => token = Some(v),
                }
                i += 1;
            }
            // --theme <file> 由 theme::init() 自己从进程参数里取(与主 TUI
            // 同一入口);这里只认下这个选项并跳过它的值
            "--theme" => {
                args.get(i + 1).context(crate::pick_s(
                    zh,
                    "--theme needs a file",
                    "--theme 需要一个文件",
                ))?;
                i += 1;
            }
            "--save" => save = true,
            "--once" => once = true,
            "--interval" => {
                interval = Some(
                    args.get(i + 1)
                        .and_then(|v| v.parse::<u64>().ok())
                        .context(crate::pick_s(
                            zh,
                            "--interval needs a number of seconds",
                            "--interval 需要一个秒数",
                        ))?
                        .clamp(1, MAX_SECS),
                );
                i += 1;
            }
            "--timeout" => {
                timeout = Some(
                    args.get(i + 1)
                        .and_then(|v| v.parse::<u64>().ok())
                        .context(crate::pick_s(
                            zh,
                            "--timeout needs a number of seconds",
                            "--timeout 需要一个秒数",
                        ))?
                        .clamp(1, MAX_SECS),
                );
                i += 1;
            }
            "--top" => {
                top = Some(
                    args.get(i + 1)
                        .and_then(|v| v.parse::<usize>().ok())
                        .filter(|&n| n > 0)
                        .context(crate::pick_s(
                            zh,
                            "--top needs a positive row count",
                            "--top 需要一个正整数行数",
                        ))?,
                );
                i += 1;
            }
            "--node" => {
                let v = args
                    .get(i + 1)
                    .context(crate::pick_s(zh, "--node needs a prefix", "--node 需要一个前缀"))?;
                reject_control_chars(v)?;
                node = Some(v.clone());
                i += 1;
            }
            a if a.starts_with('-') => {
                bail!("ltop fleet: unknown option {a} (try --help)");
            }
            a => bail!(
                "{}",
                crate::pick_s(
                    zh,
                    &format!(
                        "ltop fleet: unexpected argument {a:?} (options only; to set up a node use `ltop fleet setup`)",
                    ),
                    &format!(
                        "ltop fleet: 多余的参数 {a:?}(只收选项;配置节点用 `ltop fleet setup`)"
                    )
                )
            ),
        }
        i += 1;
    }
    let hosts = if hosts.is_empty() { None } else { Some(hosts) };
    Ok(Some(FleetOpts {
        hosts,
        once,
        interval,
        timeout,
        save,
        top,
        node,
    }))
}

pub fn run(args: &[String]) -> Result<()> {
    // cli_main 为 `ltop --dump | head` 把 SIGPIPE 设回了默认(进程死);
    // fleet 是常驻形态:恢复 Rust 默认的忽略,断管走 EPIPE 错误——CLI 的
    // writeln 守卫和 pull_http 往子进程 stdin 写请求才不会把整个进程
    // 连同在飞的其他节点拉取一起带走(CPU 争用下 300 连拉可复现 1 次
    // exit 141 = SIGPIPE)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    // fleet TUI/CLI 都从这里分发:装上 SIGTERM/SIGHUP 旗标,外部 kill
    // 走正常退出路径还原终端(主监视器在 lib.rs 装)
    crate::install_term_flag();
    // `ltop fleet setup <target>`:密钥 doctor,独立路径,不进轮询
    if args.first().map(String::as_str) == Some("setup") {
        return setup::run(&args[1..]);
    }

    let Some(opts) = parse_args(args)? else {
        return Ok(());
    };
    let zh = crate::cli_lang_zh();

    // 节点表:CLI 覆盖配置;--save 把生效表写回 fleet.conf
    let mut conf = cfg::FleetConf::load();
    if let Some(hosts) = &opts.hosts {
        let dropped = conf.merge_hosts(hosts);
        if dropped > 0 {
            eprintln!(
                "{}",
                crate::pick_s(
                    zh,
                    &format!(
                        "ltop fleet: node table is full ({}) — {dropped} --host entries not polled and not saved",
                        cfg::MAX_NODES
                    ),
                    &format!(
                        "ltop fleet: 节点表已满({})——{dropped} 个 --host 未参与轮询也未保存",
                        cfg::MAX_NODES
                    )
                )
            );
        }
    }
    if conf.nodes.is_empty() {
        bail!(
            "{}",
            crate::pick_s(
                zh,
                &format!(
                    "ltop fleet: no nodes — pass --host or add nodes to {}; to set up a node run `ltop fleet setup <target>`",
                    cfg::FleetConf::path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "~/.config/ltop/fleet.conf".to_string())
                ),
                &format!(
                    "ltop fleet: 没有节点 — 用 --host 或在 {} 添加;配置新节点用 `ltop fleet setup <目标>`",
                    cfg::FleetConf::path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "~/.config/ltop/fleet.conf".to_string())
                )
            )
        );
    }
    // token 校验必须在 --save 之前:一次试探性的 `--transport http --save`
    // (忘了 --token)不能把没 token 的 http 节点写进 fleet.conf——写进去
    // 之后每一轮都起不来,只能手工修文件
    ensure_http_tokens(&conf.nodes, zh)?;
    if opts.save {
        conf.save().map_err(|e| {
            anyhow::anyhow!(
                "{}",
                crate::pick_s(
                    zh,
                    &format!("ltop fleet: cannot write fleet.conf: {e}"),
                    &format!("ltop fleet: 写 fleet.conf 失败:{e}")
                )
            )
        })?;
        println!(
            "{}",
            crate::pick_s(
                zh,
                &format!(
                    "saved {} node(s) to {}",
                    conf.nodes.len(),
                    cfg::FleetConf::path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                ),
                &format!(
                    "已保存 {} 个节点到 {}",
                    conf.nodes.len(),
                    cfg::FleetConf::path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                )
            )
        );
    }

    for bad in &conf.bad_alerts {
        // 原行来自用户手写的 conf:进终端前过 sanitize(控制符不许落终端)
        let bad = crate::sanitize_text(bad);
        eprintln!(
            "{}",
            crate::pick_s(
                zh,
                &format!("ltop fleet: unrecognized alert line ignored: {bad}"),
                &format!("ltop fleet: 无法识别的告警行已忽略:{bad}")
            )
        );
    }
    for bad in &conf.capped_alerts {
        // 超出 64 条硬顶的告警行:不评估也不静默消失
        let bad = crate::sanitize_text(bad);
        eprintln!(
            "{}",
            crate::pick_s(
                zh,
                &format!(
                    "ltop fleet: alert rule cap ({}) reached, extra line ignored: {bad}",
                    cfg::MAX_ALERTS
                ),
                &format!(
                    "ltop fleet: 告警规则已达 {} 条上限,多余行已忽略:{bad}",
                    cfg::MAX_ALERTS
                )
            )
        );
    }
    for bad in &conf.bad_nodes {
        // 原行进终端前过 sanitize;拒绝原因从行本身推:target 以 `-` 开头
        // / 节点表已满(64 上限)/ 重复节点(首见为准,这行是输家)
        let bad = crate::sanitize_text(bad);
        let target = bad.split_once('=').map(|(_, v)| v.trim()).unwrap_or("");
        let msg = if cfg::NodeCfg::target_rejected(target) {
            crate::pick_s(
                zh,
                &format!(
                    "ltop fleet: rejected node line — target may not start with '-' (ssh would parse it as an option): {bad}"
                ),
                &format!(
                    "ltop fleet: 已拒绝的节点行——target 不能以 '-' 开头(ssh 会把它当成自己的选项):{bad}"
                ),
            )
        } else if conf.nodes.iter().any(|n| n.target == target) {
            crate::pick_s(
                zh,
                &format!(
                    "ltop fleet: duplicate node line — the first one wins, this line is dropped on the next save: {bad}"
                ),
                &format!(
                    "ltop fleet: 重复的节点行——以首见为准,这行下次 --save 会被收敛掉:{bad}"
                ),
            )
        } else {
            crate::pick_s(
                zh,
                &format!(
                    "ltop fleet: node table is full ({} nodes) — this line is not polled but stays in the file: {bad}",
                    cfg::MAX_NODES
                ),
                &format!(
                    "ltop fleet: 节点表已满({} 台)——这行不参与轮询,原行仍保留在文件里:{bad}",
                    cfg::MAX_NODES
                ),
            )
        };
        eprintln!("{msg}");
    }
    for bad in &conf.bad_groups {
        let bad = crate::sanitize_text(bad);
        eprintln!(
            "{}",
            crate::pick_s(
                zh,
                &format!(
                    "ltop fleet: rejected group line — need `group NAME = member...` (exact target or prefix*, NAME may not be \"{name}\"): {bad}",
                    name = cfg::OTHER_GROUP
                ),
                &format!(
                    "ltop fleet: 已拒绝的分组行——格式是 `group 名字 = 成员...`(精确 target 或 前缀*,名字不能用保留名「{name}」):{bad}",
                    name = cfg::OTHER_GROUP
                )
            )
        );
    }
    for bad in &conf.capped_groups {
        let bad = crate::sanitize_text(bad);
        eprintln!(
            "{}",
            crate::pick_s(
                zh,
                &format!(
                    "ltop fleet: group table is full ({} groups) — this line is not applied but stays in the file: {bad}",
                    cfg::MAX_GROUPS
                ),
                &format!(
                    "ltop fleet: 分组表已满({} 组)——这行不生效,原行仍保留在文件里:{bad}",
                    cfg::MAX_GROUPS
                )
            )
        );
    }
    for bad in &conf.bad_keys {
        let bad = crate::sanitize_text(bad);
        eprintln!(
            "{}",
            crate::pick_s(
                zh,
                &format!(
                    "ltop fleet: config line not in effect — a bad value keeps the default, a duplicate key keeps the later line: {bad}"
                ),
                &format!(
                    "ltop fleet: 配置行未生效——值非法沿用默认,键重复以靠后的行为准:{bad}"
                )
            )
        );
    }
    let interval = clamp_secs(opts.interval.unwrap_or(conf.interval));
    let timeout = clamp_secs(opts.timeout.unwrap_or(conf.timeout));
    let master = conf.master;
    let nodes: Vec<cfg::NodeCfg> = conf.nodes.clone();
    // 归组解析一次(UI 多盒与 Σ 组色带的依据;None/空 = 单表旧路径)
    let groupings: Vec<cfg::Grouping> =
        cfg::resolve_groups(&nodes, &conf.groups).unwrap_or_default();

    // --once 永远走非交互(脚本/CI 语义);tty 上默认 TUI,否则逐轮打印
    let interactive = !opts.once && std::io::IsTerminal::is_terminal(&std::io::stdout());
    if interactive {
        run_tui(
            nodes,
            interval,
            timeout,
            master,
            zh,
            conf.alerts.clone(),
            groupings,
        )
    } else {
        run_cli(
            nodes,
            interval,
            timeout,
            master,
            zh,
            opts.once,
            conf.alerts,
            groupings,
            (opts.top, opts.node),
        )
    }
}

/// CLI 的告警行:符号 + 正文(正文已带 "fleet: " 前缀);系统通知照发。
/// stdout 断了返回 false(调用方置 stop 收场)——SIGPIPE 已被 run() 忽略,
/// println! 的"断管即 panic"不能容忍,这里的 writeln 守卫才是真闸门
fn report_event(ev: alerts::AlertEvent, zh: bool) -> bool {
    let (title, body) = alert_notice(ev, zh);
    notify::send(&title, &body);
    let sym = title.chars().next().unwrap_or('⚠');
    let mut out = std::io::stdout().lock();
    writeln!(&mut out, "{sym} {body}").is_ok()
}

/// CLI 前端:非 tty 的形态(也是将来无头 daemon 的雏形)。`--once` =
/// 所有节点同步各拉一次后退出;否则常驻,每个节拍打印一张表——与 TUI
/// 共用同一个调度器,慢节点同样拖不住打印的节奏
#[allow(clippy::too_many_arguments)]
fn run_cli(
    nodes: Vec<cfg::NodeCfg>,
    interval: u64,
    timeout: u64,
    master: bool,
    zh: bool,
    once: bool,
    alert_rules: Vec<alerts::AlertRule>,
    groups: Vec<cfg::Grouping>,
    cli: (Option<usize>, Option<String>),
) -> Result<()> {
    if once {
        let mut state = FleetShared::new(&nodes, groups);
        let mut engine = alerts::AlertEngine::new(alert_rules, zh);
        // 脚本语义:一轮就是一次测量,迟滞与失联阈值都降到 1(常驻的
        // "连续 2 拍"防抖在只有一轮的 --once 里只会把告警全部吞掉);
        // new-device 仍需基线预热,天生是常驻会话的规则
        engine.hysteresis = 1;
        engine.node_down_rounds = 1;
        let rounds = poll_round(&nodes, Duration::from_secs(timeout), master, zh, None);
        let now = unix_now();
        let mut fired = false;
        for ev in apply_round(&mut state, &mut engine, &mut HashMap::new(), rounds, now) {
            fired = true;
            if !report_event(ev, zh) {
                bail!(crate::pick_s(
                    zh,
                    "ltop fleet: stdout closed before the alert was written",
                    "ltop fleet: 告警还没写完 stdout 就关闭了",
                ));
            }
        }
        let mut out = std::io::stdout().lock();
        let ok = writeln!(
            &mut out,
            "\n[t+{now}] round {}\n{}{}",
            state.round,
            render(&state, zh, &cli),
            render_alerts(&state, zh)
        )
        .is_ok()
            && out.flush().is_ok();
        if !ok {
            bail!(crate::pick_s(
                zh,
                "ltop fleet: stdout closed before the table was written",
                "ltop fleet: 表还没写完 stdout 就关闭了",
            ));
        }
        // 脚本消费者用退出码判断:有节点失败或告警触发 → 1
        let failed = state.samples.values().any(|s| s.error.is_some());
        if failed || fired {
            std::process::exit(1);
        }
        return Ok(());
    }
    let shared = Arc::new(Mutex::new(FleetShared::new(&nodes, groups)));
    let ctl = PollerCtl {
        interval: Arc::new(AtomicU64::new(interval)),
        ..PollerCtl::default()
    };
    // SIGPIPE 已在 run() 恢复为忽略:下游(head)退出后 writeln 报 EPIPE,
    // 据此置 stop 安静收场,和 q 退出同一条路(drain 在飞的拉取)
    let stop = Arc::clone(&ctl.stop);
    let shared_for_tick = Arc::clone(&shared);
    let on_tick = move |events: Vec<alerts::AlertEvent>| {
        let (round, table, tail) = {
            let g = shared_for_tick.lock().unwrap_or_else(|e| e.into_inner());
            (g.round, render(&g, zh, &cli), render_alerts(&g, zh))
        };
        for ev in events {
            if !report_event(ev, zh) {
                stop.store(true, Ordering::Relaxed);
                break;
            }
        }
        let mut out = std::io::stdout().lock();
        let ok = writeln!(
            &mut out,
            "\n[t+{}] round {}\n{}{}",
            unix_now(),
            round,
            table,
            tail
        )
        .is_ok()
            && out.flush().is_ok();
        drop(out);
        if !ok {
            stop.store(true, Ordering::Relaxed);
        }
    };
    sched::Sched::new(nodes, ctl, alert_rules, zh, fetch_fn(timeout, master, zh))
        .run(&shared, on_tick);
    Ok(())
}

/// CLI 尾部:活跃告警一行一条(纯展示)
fn render_alerts(state: &FleetShared, zh: bool) -> String {
    if state.alerts.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let label = crate::pick_s(zh, "active alerts", "活跃告警");
    out.push_str(&format!("{label}: {}\n", state.alerts.len()));
    for a in &state.alerts {
        // rule/target 来自 fleet.conf(用户手写):进终端前过 sanitize
        let (rule, target) = (
            crate::sanitize_text(&a.rule),
            crate::sanitize_text(&a.target),
        );
        if a.message.is_empty() {
            out.push_str(&format!("  ⚠ {rule} — {target}\n"));
        } else {
            out.push_str(&format!(
                "  ⚠ {rule} — {target} ({})\n",
                crate::sanitize_text(&a.message)
            ));
        }
    }
    out
}

/// 当前 unix 秒:告警时钟与"上次成功距今"共用同一口径
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// TUI 前端:poller 后台线程 + 自有事件循环(AlternateScreen)。
/// 键位沿用主 TUI 的习惯:↑↓ 选择 / ←→ 换焦点盒 / enter 详情 / s 排序 /
/// space 暂停 / r 立即刷新 / - + 轮询间隔 / Tab 布局 / 1-3 显隐盒子 /
/// z 放大 / c 复制 ssh kill 命令(OSC52,只复制不执行)/ h 帮助 / q 退出。
/// http 节点必须带 token(serve 的 Bearer 门禁没有免认证形态);在
/// --save 之前调用。target 来自 conf(用户手写,只挡了前导 -):进
/// 终端前过 sanitize
fn ensure_http_tokens(nodes: &[cfg::NodeCfg], zh: bool) -> Result<()> {
    for n in nodes {
        if n.transport == cfg::Transport::Http && n.token.is_none() {
            let t = crate::sanitize_text(&n.target);
            bail!(
                "{}",
                crate::pick_s(
                    zh,
                    &format!(
                        "ltop fleet: node {t} uses transport http but has no token — put `token {t} = <hex>` in fleet.conf (the token is in the node's ~/.local/state/ltop/serve-token)",
                    ),
                    &format!(
                        "ltop fleet: 节点 {t} 用了 http 传输但没有 token——在 fleet.conf 写 `token {t} = <hex>`(token 在节点 ~/.local/state/ltop/serve-token)",
                    ),
                )
            );
        }
    }
    Ok(())
}

fn run_tui(
    nodes: Vec<cfg::NodeCfg>,
    interval: u64,
    timeout: u64,
    master: bool,
    zh: bool,
    alert_rules: Vec<alerts::AlertRule>,
    groups: Vec<cfg::Grouping>,
) -> Result<()> {
    use crossterm::event::{
        DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
        KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    };
    use crossterm::execute;
    use crossterm::terminal::{
        disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
    };
    use ratatui::{backend::CrosstermBackend, Terminal};

    crate::theme::init(); // fleet 路径不经过主 TUI 的初始化,这里补上
                          // 与主 TUI 同样恢复上次选定的内嵌主题;--theme 直载时以命令行为准
    let boot = crate::config::Config::load();
    if !std::env::args().any(|a| a == "--theme") && boot.theme != "omarchy" {
        let _ = crate::theme::apply_by_name(&boot.theme);
    }

    type Tui = Terminal<CrosstermBackend<std::io::Stdout>>;
    fn setup() -> Result<Tui> {
        enable_raw_mode()?;
        // 与主 TUI 同款:DISAMBIGUATE_ESCAPE_CODES 消除 ssh 分包下 esc
        // 与 CSI 序列的歧义;鼠标事件交 ui::on_mouse(点盒聚焦/点行选中/
        // 双击详情/滚轮/滚动条拖拽)
        execute!(
            std::io::stdout(),
            EnterAlternateScreen,
            EnableMouseCapture,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
        Ok(Terminal::new(CrosstermBackend::new(std::io::stdout()))?)
    }
    fn restore() {
        let _ = disable_raw_mode();
        let _ = execute!(
            std::io::stdout(),
            DisableMouseCapture,
            PopKeyboardEnhancementFlags,
            LeaveAlternateScreen
        );
    }
    // panic/错误路径也要还终端:守卫兜底恢复
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            restore();
        }
    }

    let _guard = Guard;
    // 终端先行:stdin 不是 tty 时把控制终端接到 fd 0(mac 上 crossterm 的
    // 事件源在这条路直接起不来)。旗标先于 setup():动终端之后才装的话,
    // 中间来一个外部 kill -INT 会把终端留在 raw + 备用屏上。看门狗紧接着
    // 装:它盯的就是 fd 0,越早越好
    crate::attach_tty_stdin()?;
    crate::install_interrupt_flag();
    crate::spawn_tty_watchdog();
    let mut terminal = setup()?;

    let shared = Arc::new(Mutex::new(FleetShared::new(&nodes, groups)));
    let ctl = PollerCtl {
        interval: Arc::new(AtomicU64::new(interval)),
        ..PollerCtl::default()
    };
    let poller = spawn_poller(
        nodes,
        timeout,
        master,
        zh,
        Arc::clone(&shared),
        ctl.clone(),
        alert_rules,
    );
    // - / + 走间隔档位;poller 每轮睡前重读,改完下一轮生效
    let step_poll = |delta: i32| {
        let cur = ctl.interval.load(Ordering::Relaxed);
        ctl.interval
            .store(ui::step_interval(cur, delta), Ordering::Relaxed);
    };

    let mut ui = ui::UiState::new();
    let res = (|| -> Result<()> {
        loop {
            // 每帧只带出要展开的节点快照(选中行 + 详情弹窗的那一两个)
            let now = unix_now();
            let view = {
                let want = [ui.sel_target.clone(), ui.detail.clone().unwrap_or_default()];
                shared
                    .lock()
                    .map(|s| s.view(&want, now, ctl.interval.load(Ordering::Relaxed)))
                    .unwrap_or_else(|e| {
                        let s = e.into_inner();
                        s.view(&want, now, ctl.interval.load(Ordering::Relaxed))
                    })
            };
            // SIGTERM/SIGHUP:走正常退出路径,终端由守卫还原
            if crate::term_requested() {
                return Ok(());
            }
            // 展示序按当前排序模式算;选中/移动都锚定 target 字符串
            let displayed = ui::display_order(&view, ui.sort);
            terminal.draw(|f| ui::draw(f, &view, &mut ui, zh))?;

            if !crossterm::event::poll(Duration::from_millis(250))? {
                continue;
            }
            // Mouse 全部交给 on_mouse(点盒聚焦/点行选中/双击详情/滚轮/
            // 滚动条拖拽);Resize 等其他事件回到循环头按新尺寸重画
            let ev = crossterm::event::read()?;
            let Event::Key(k) = ev else {
                if let Event::Mouse(m) = ev {
                    ui::on_mouse(&mut ui, &view, &m);
                }
                continue;
            };
            if k.kind != KeyEventKind::Press {
                continue;
            }
            // ssh 下 esc 序列可能被解析成带 ALT 修饰的幽灵字符键(主 TUI
            // 同款防护):数字键只响应无 ALT/CTRL 的
            let ghost = k
                .modifiers
                .intersects(KeyModifiers::ALT | KeyModifiers::CONTROL);
            match k.code {
                // 弹窗开着时 q 先关弹窗(主 TUI 同款习惯):一记 q 直接
                // 退出整个 TUI,失去的却是正在看的详情;真要退还有 Ctrl-C。
                // 关闭走 close_modal:滚动位归零、双击余温清掉,与鼠标
                // 关闭同一条收敛路径
                KeyCode::Char('q')
                    if ui.help
                        || ui.detail.is_some()
                        || ui.alert_detail.is_some()
                        || ui.menu.is_some() =>
                {
                    ui::close_modal(&mut ui);
                }
                KeyCode::Char('q') => return Ok(()),
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
                // 帮助弹窗:只收关闭键与上下滚动
                _ if ui.help => match k.code {
                    KeyCode::Char('h') | KeyCode::Char('?') | KeyCode::Esc | KeyCode::Enter => {
                        ui::close_modal(&mut ui)
                    }
                    KeyCode::Up => ui.help_scroll = ui.help_scroll.saturating_sub(1),
                    KeyCode::Down => ui.help_scroll = ui.help_scroll.saturating_add(1),
                    _ => {}
                },
                // 详情弹窗:esc / enter 关,↑↓ 滚动;其余按键不透传到背后的表
                _ if ui.detail.is_some() => match k.code {
                    KeyCode::Esc | KeyCode::Enter => ui::close_modal(&mut ui),
                    KeyCode::Up => ui.detail_scroll = ui.detail_scroll.saturating_sub(1),
                    KeyCode::Down => ui.detail_scroll = ui.detail_scroll.saturating_add(1),
                    _ => {}
                },
                // 告警详情弹窗:esc 关,enter 跳该节点详情,↑↓ 滚
                _ if ui.alert_detail.is_some() => match k.code {
                    KeyCode::Esc => ui::close_modal(&mut ui),
                    KeyCode::Enter => {
                        if let Some(a) = view
                            .alerts
                            .iter()
                            .find(|a| ui.alert_detail.as_deref() == Some(a.key.as_str()))
                        {
                            ui::close_modal(&mut ui);
                            ui.sel_target = a.target.clone();
                            ui.detail = Some(a.target.clone());
                        }
                    }
                    KeyCode::Up => {
                        ui.alert_detail_scroll = ui.alert_detail_scroll.saturating_sub(1)
                    }
                    KeyCode::Down => {
                        ui.alert_detail_scroll = ui.alert_detail_scroll.saturating_add(1)
                    }
                    _ => {}
                },
                // m 设置菜单:路由在 ui::on_menu_key(↑/k ↓/j 选、enter/→/l/
                // space 正循环、← 反循环、行首标的键 n/s/Tab/h 直通对应行);
                // esc/m 关,q 的守卫臂在上面已兜
                _ if ui.menu.is_some() => {
                    // ssh 的 esc 序列会被解析成带 ALT/CTRL 的幽灵键:不进菜单
                    if !ghost {
                        ui::on_menu_key(&mut ui, k.code);
                    }
                }
                KeyCode::Esc => ui.zoom = None,
                KeyCode::Char('m') if !ghost => ui.menu = Some(0),
                KeyCode::Char('h') | KeyCode::Char('?') => ui::open_help(&mut ui),
                KeyCode::Char('s') => ui.sort = ui.sort.next(),
                // Σ 图形态:stack(色带)→ hybrid(色带+Σ 描线)→ line(纯线)
                KeyCode::Char('n') => ui.sum_mode = ui.sum_mode.next(),
                KeyCode::Char(' ') => {
                    ui.paused = !ui.paused;
                    ctl.pause.store(ui.paused, Ordering::Relaxed);
                }
                KeyCode::Char('r') => ctl.refresh.store(true, Ordering::Relaxed),
                // 决策在 fleet,动手在用户终端:只复制,永不执行
                KeyCode::Char('c') => {
                    let pid = view
                        .samples
                        .get(&ui.sel_target)
                        .and_then(|s| s.top.as_ref())
                        .and_then(|t| t.pid);
                    if let Some(cmd) = ui::kill_cmd(&ui.sel_target, pid) {
                        crate::osc52_copy(&cmd);
                    }
                }
                // 与主 TUI 同向:+ 把间隔调大、- 调小
                KeyCode::Char('+') | KeyCode::Char('=') => step_poll(1),
                KeyCode::Char('-') | KeyCode::Char('_') => step_poll(-1),
                KeyCode::Tab => ui.layout = ui.layout.next(),
                KeyCode::Char(c @ '1'..='3') if !ghost => ui.toggle_box(c as usize - '1' as usize),
                KeyCode::Char('z') => ui.toggle_zoom(),
                KeyCode::Left => ui.move_focus(-1),
                KeyCode::Right => ui.move_focus(1),
                // ³alerts 持焦 → 选中告警行(滚动跟着选中走);其余盒子
                // 持焦 → 移动节点选中(走线盒的状态条也高亮选中节点,
                // 焦点在 ¹fleet 时照样跟动)
                KeyCode::Up | KeyCode::Down => {
                    let d = if k.code == KeyCode::Down { 1 } else { -1 };
                    if ui.is_focused(ui::BOX_ALERTS) {
                        ui.move_alert_sel(&view, d);
                    } else {
                        ui.move_selection(&displayed, d);
                    }
                }
                // ³alerts 持焦 → 开告警详情;其余盒子 → 节点详情;
                // 弹窗开着时的 enter = 关闭(见上面的分支)
                KeyCode::Enter => {
                    if ui.is_focused(ui::BOX_ALERTS) {
                        if let Some(k) = ui.sel_alert.clone() {
                            ui.alert_detail = Some(k);
                            ui.alert_detail_scroll = 0;
                        }
                    } else {
                        ui.detail = Some(ui.sel_target.clone());
                        ui.detail_scroll = 0;
                    }
                }
                _ => {}
            }
        }
    })();

    ctl.stop.store(true, Ordering::Relaxed);
    let poller_gone = poller.join().is_err();
    // 终端挂断(事件循环里的 draw/poll 报了 EIO):没有可还原的对象,
    // 也没有可报告的对象——按正常退出收场,与看门狗的 _exit(0) 同义。
    // 先接走 1/2:后面的 restore、Terminal::drop(它会 eprintln!
    // 「Failed to show the cursor」)对死终端写一律 EIO,eprintln! 写
    // 失败就是 panic,干净退出就变成 panic 101
    let terminal_dead = crate::terminal_hung_up();
    if terminal_dead {
        crate::neuter_dead_terminal();
    }
    drop(terminal);
    restore();
    std::io::stdout().flush().ok();
    if poller_gone && !terminal_dead {
        // TUI 里 poller 崩溃曾被 join() 静默吞掉:画面停在 …、退出码 0、
        // 零诊断。panic 本身的报错已经在 stderr,这里补一条指引
        eprintln!(
            "{}",
            crate::pick_s(
                zh,
                "ltop fleet: the poller thread crashed — the panic details are above",
                "ltop fleet: 轮询线程崩溃了——panic 详情见上方输出",
            )
        );
    }
    if terminal_dead {
        return Ok(());
    }
    res
}

/// 按显示宽度补齐(CJK 双宽,{:<24} 按字符数补会把表格挤歪)
fn pad_w(s: &str, w: usize) -> String {
    let dw = disp_w(s);
    if dw >= w {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(w - dw))
    }
}

/// CLI 总览表(非 tty 形态)。远端字符串全部 sanitize 后才落表。
fn render(state: &FleetShared, zh: bool, cli: &(Option<usize>, Option<String>)) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{} {:>10} {:>10} {:>10} {:>6} {:>6}  {}\n",
        pad_w("node", 24),
        "rx",
        "tx",
        "net procs",
        "conns",
        "ms",
        "top talker"
    ));
    let (rows, matched) = cli_rows(&state.order, &state.samples, cli.clone());
    let total = rows.len();
    for target in rows {
        // node 列全行统一用 target(fleet.conf 里的身份,与 TUI 节点表、
        // 告警键 "rule@target"、--save 语义同锚):成功/失败/未回三种轮
        // 次一行一个名字,脚本按 target grep 全行可命中。不放 hostname:
        // 它是远端可控字符串,进主键列等于给敌意节点一个伪装成其他节点
        // 行的通道(TUI 里 hostname 只作浮层/详情的注解,同一约定)。
        // 进终端前照纪律过 sanitize
        let shown = crate::sanitize_text(target);
        let Some(r) = state.samples.get(target) else {
            out.push_str(&format!("{} …\n", pad_w(&shown, 24)));
            continue;
        };
        match &r.error {
            Some(e) => out.push_str(&format!("{} ⚠ {}\n", pad_w(&shown, 24), e.text())),
            None => {
                let (tn, tv) = r
                    .top
                    .as_ref()
                    .map(|t| (crate::sanitize_text(&t.name), t.bps))
                    .unwrap_or(("-".to_string(), 0.0));
                let ms = r
                    .latency_ms
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".into());
                // 连接扫描降级:节点格里一枚 ⚠(列宽内,不挤歪表格),行尾
                // 带原因——0 conns 是采集坏了不是安静,--once 的消费者得
                // 看得见
                let cell_name = if r.degraded.is_some() {
                    format!("{shown} ⚠")
                } else {
                    shown
                };
                let tail = match &r.degraded {
                    Some(e) => format!("  ⚠ conn scan degraded: {}", crate::sanitize_text(e)),
                    None => String::new(),
                };
                out.push_str(&format!(
                    "{} {:>10} {:>10} {:>10} {:>6} {:>6}  {} ({}/s){}\n",
                    pad_w(&cell_name, 24),
                    crate::fmt_human(r.rx),
                    crate::fmt_human(r.tx),
                    r.procs,
                    r.conns,
                    ms,
                    tn,
                    crate::fmt_human(tv),
                    tail,
                ));
            }
        }
    }
    if let Some(n) = cli.0 {
        // 隐藏数 = 前缀过滤后仍被 --top 截掉的行(--node 滤掉的行不算
        // "more":用户显式说不要它们)
        let hidden = matched.saturating_sub(total);
        if hidden > 0 {
            out.push_str(&format!(
                "{}\n",
                crate::pick_s(
                    zh,
                    &format!("… +{hidden} more (top {n} by rx; --node filters first)"),
                    &format!("… 还有 {hidden} 行未显示(按 rx 取前 {n};--node 先过滤)"),
                )
            ));
        }
    }
    let _ = zh;
    out
}

/// CLI 表的行裁剪:`--node 前缀` 先过滤(身份锚定不变),`--top N` 再按
/// rx 降序截前 N。失败/未回行没有速率可排,沉底——但告警语义由
/// render_alerts 的尾部独立承担,不因 top 丢失
fn cli_rows<'a>(
    order: &'a [String],
    samples: &HashMap<String, NodeSample>,
    (top, prefix): (Option<usize>, Option<String>),
) -> (Vec<&'a String>, usize) {
    let mut rows: Vec<&String> = order
        .iter()
        .filter(|t| prefix.as_deref().is_none_or(|p| t.starts_with(p)))
        .collect();
    let matched = rows.len();
    if let Some(n) = top {
        rows.sort_by(|a, b| {
            let rx = |t: &String| {
                samples
                    .get(t)
                    .map(|s| if s.error.is_none() { s.rx } else { 0.0 })
                    .unwrap_or(0.0)
            };
            rx(b)
                .partial_cmp(&rx(a))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        rows.truncate(n);
    }
    (rows, matched)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_state(n: usize) -> FleetShared {
        let nodes: Vec<cfg::NodeCfg> = (0..n)
            .map(|i| cfg::NodeCfg::ssh(&format!("host{i}")))
            .collect();
        FleetShared::new(&nodes, Vec::new())
    }

    fn beat(st: &mut FleetShared, t: &str, rx: f64) {
        let raw = crate::snapshot::Snapshot::default();
        st.commit(
            poll::NodeRound {
                sample: model::aggregate(t, &raw, 1),
                raw: None,
            },
            1,
        );
        if let Some(s) = st.samples.get_mut(t) {
            s.rx = rx;
        }
    }

    #[test]
    fn cli_rows_filter_prefix_then_top_by_rx() {
        let mut st = mk_state(5);
        for (i, t) in st.order.clone().iter().enumerate() {
            let t = t.clone();
            // rx 峰值故意放在声明序尾部:top 必须按速率而不是声明序
            let rx = if i == 4 { 500.0 } else { 10.0 * (i + 1) as f64 };
            beat(&mut st, &t, rx);
        }
        let (rows, _) = cli_rows(&st.order, &st.samples, (None, Some("host".into())));
        assert_eq!(rows.len(), 5, "前缀命中全员");
        let (rows, matched) = cli_rows(&st.order, &st.samples, (None, Some("host1".into())));
        assert_eq!(rows, [&"host1".to_string()][..], "前缀过滤");
        assert_eq!(matched, 1, "前缀命中的总数");
        // --top 2:按 rx 降序 = host4(500) + host3(40)
        let (rows, matched) = cli_rows(&st.order, &st.samples, (Some(2), None));
        assert_eq!(matched, 5, "过滤后总数(top 之前的口径)");
        assert_eq!(rows, [&"host4".to_string(), &"host3".to_string()][..]);
    }

    #[test]
    fn top_truncation_hides_rows_but_says_so() {
        let mut st = mk_state(3);
        let order = st.order.clone();
        for t in &order {
            beat(&mut st, t, 10.0);
        }
        if let Some(s) = st.samples.get_mut("host0") {
            s.error = Some(
                model::failed("host0", "boom".into())
                    .error
                    .expect("failed has error"),
            );
        }
        // --top 2:失败行没有速率,沉底被截;截断必须说话(+N),不许假装全表
        let (rows, matched) = cli_rows(&st.order, &st.samples, (Some(2), None));
        assert!(!rows.iter().any(|t| **t == "host0"), "失败行沉底");
        assert_eq!(matched, 3, "过滤后的总数与 top 无关");
        let out = render(&st, false, &(Some(2), None));
        assert!(out.contains("+1 more"), "截断行数要显式说出来");
        let out = render(&st, false, &(None, None));
        assert!(out.contains("host0"), "不带 --top 时全表原样");
    }

    #[test]

    fn http_node_without_token_is_rejected_before_any_save() {
        let nodes = vec![cfg::NodeCfg::ssh("a"), {
            let mut n = cfg::NodeCfg::ssh("b");
            n.transport = cfg::Transport::Http;
            n.token = None;
            n
        }];
        let err = ensure_http_tokens(&nodes, false).expect_err("没 token 的 http 节点必须被拒");
        assert!(err.to_string().contains("b"), "报错点名节点: {err}");
        // 配了 token 的 http 节点放行
        let mut ok = cfg::NodeCfg::ssh("c");
        ok.transport = cfg::Transport::Http;
        ok.token = Some("abcd".into());
        assert!(ensure_http_tokens(&[ok], false).is_ok());
    }

    fn arglist(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_host_cmd_pairing_and_flags() {
        let o = parse_args(&arglist(&[
            "--host",
            "air",
            "--cmd",
            "/opt/homebrew/bin/ltop --json",
            "--host",
            "fedora",
            "--interval",
            "3",
            "--timeout",
            "9",
            "--save",
            "--once",
            "--theme",
            "/tmp/t.theme",
        ]))
        .unwrap()
        .unwrap();
        let hosts = o.hosts.unwrap();
        assert_eq!(hosts[0].target, "air");
        assert_eq!(
            hosts[0].cmd.as_deref(),
            Some("/opt/homebrew/bin/ltop --json")
        );
        assert_eq!(hosts[0].transport, cfg::Transport::Ssh);
        assert_eq!(
            hosts[1].target, "fedora",
            "--cmd 只作用于最近一个 --host,后续主机拿默认命令"
        );
        assert_eq!(hosts[1].cmd, None, "后续主机拿默认命令(None = DEFAULT_CMD)");
        assert_eq!(o.interval, Some(3));
        assert_eq!(o.timeout, Some(9));
        assert!(o.save);
        assert!(o.once);
        assert!(parse_args(&arglist(&["--theme"])).is_err(), "--theme 缺值");
    }

    #[test]
    fn control_chars_in_host_or_cmd_are_rejected() {
        // --host/--cmd 会原样写进 fleet.conf:换行 = 凭一次 --save 注入任意行
        for bad in ["a\nb", "a\rb", "a\0b"] {
            assert!(parse_args(&arglist(&["--host", bad])).is_err(), "{bad:?}");
            assert!(
                parse_args(&arglist(&["--host", "a", "--cmd", bad])).is_err(),
                "{bad:?}"
            );
        }
        assert!(parse_args(&arglist(&["--host", "a b", "--cmd", "x y"])).is_ok());
    }

    #[test]
    fn dash_prefixed_host_is_rejected() {
        // ssh 用 getopt 解析:target 里的前导 `-` 会变成 ssh 自己的选项,
        // 排在本程序钉死的加固旗标之后(可覆盖它们)
        for bad in ["-oProxyCommand=calc", "-", "--foo"] {
            assert!(
                parse_args(&arglist(&["--host", bad])).is_err(),
                "{bad:?} 必须被拒"
            );
        }
    }

    #[test]
    fn host_table_cap_is_enforced() {
        let cap = crate::fleet::cfg::MAX_NODES;
        let mut args = vec![];
        for i in 0..cap + 1 {
            args.push("--host".into());
            args.push(format!("h{i}"));
        }
        assert!(parse_args(&args).is_err(), "第 {} 台必须被拒", cap + 1);
    }

    #[test]
    fn interval_and_timeout_are_clamped() {
        assert_eq!(clamp_secs(0), 1);
        assert_eq!(clamp_secs(5), 5);
        assert_eq!(
            clamp_secs(u64::MAX),
            3600,
            "Instant + Duration 会溢出 panic"
        );
        // 解析端同样钳住
        let o = parse_args(&arglist(&["--interval", "999999999999", "--timeout", "0"]))
            .unwrap()
            .unwrap();
        assert_eq!(o.interval, Some(3600));
        assert_eq!(o.timeout, Some(1));
    }

    #[test]
    fn no_hosts_means_use_config() {
        let o = parse_args(&arglist(&["--once"])).unwrap().unwrap();
        assert!(o.hosts.is_none());
    }

    #[test]
    fn rejects_unknown_options_and_positionals() {
        assert!(parse_args(&arglist(&["--wat"])).is_err());
        assert!(parse_args(&arglist(&["fedora"])).is_err());
        assert!(parse_args(&arglist(&["--interval"])).is_err(), "缺值");
    }

    #[test]
    fn help_short_circuits() {
        let o = parse_args(&arglist(&["-h"])).unwrap();
        assert!(o.is_none(), "help 打印后返回 None");
    }

    #[test]
    fn apply_round_bookkeeps_misses_and_events() {
        let nodes = vec![cfg::NodeCfg::ssh("a")];
        let mut sh = FleetShared::new(&nodes, Vec::new());
        let mut eng = alerts::AlertEngine::new(Vec::new(), false);
        let mut miss: HashMap<String, u32> = HashMap::new();
        let ok = poll::NodeRound {
            sample: model::aggregate("a", &model::fixture::snap("h", 1.0, 2.0), 3),
            raw: Some(model::fixture::snap("h", 1.0, 2.0)),
        };
        let ev = apply_round(&mut sh, &mut eng, &mut miss, vec![ok], 10);
        assert!(ev.is_empty(), "无规则无事件");
        assert_eq!(sh.round, 1);
        assert_eq!(miss["a"], 0, "成功轮归零");
        assert_eq!(sh.alerts.len(), 0);
        let bad = poll::NodeRound {
            sample: model::failed("a", "x".into()),
            raw: None,
        };
        apply_round(&mut sh, &mut eng, &mut miss, vec![bad], 20);
        assert_eq!(miss["a"], 1, "失败轮连击 +1");
        assert_eq!(sh.last_ok.get("a"), Some(&10), "last_ok 不被失败轮覆盖");
    }

    #[test]
    fn alert_notice_maps_events_bilingually() {
        let (t, b) = alert_notice(alerts::AlertEvent::Fire("r@a".into(), "boom".into()), false);
        assert_eq!(t, "⚠ ltop fleet");
        assert_eq!(b, "boom");
        // target = 第一个 @ 之后的整段(target 可含 @,如 user@host)
        let (t, b) = alert_notice(
            alerts::AlertEvent::Clear("alert node-down@user@host".into(), None),
            true,
        );
        assert_eq!(t, "✓ ltop fleet");
        assert_eq!(
            b, "已解除:user@host(alert node-down)",
            "解除通知要报节点和规则"
        );
        let (t, b) = alert_notice(
            alerts::AlertEvent::ReFire("r@a".into(), "still".into()),
            false,
        );
        assert_eq!(t, "⚠ ltop fleet");
        assert_eq!(b, "still");
    }

    #[test]
    fn retention_keeps_the_horizon_by_time_not_by_count() {
        // 1s 节拍推 2 万拍(5.5 小时):留存的是最近 4 小时(14400 个
        // 样本),不是「最后 N 个样本」——跨度恒定,与节拍快慢无关
        let mut h = Vec::new();
        for i in 0..20u64 {
            push_beat(&mut h, 10.0, 5.0, 1_000 + i);
        }
        assert_eq!(h.len(), 20, "跨度之内一个不少");
        for i in 20..20_000u64 {
            push_beat(&mut h, 10.0, 5.0, 1_000 + i);
        }
        assert_eq!(h.last().map(|s| s.2), Some(20_999), "最新样本在");
        assert_eq!(
            h.first().map(|s| s.2),
            Some(1_000 + 20_000 - 1 - HIST_HORIZON_S),
            "最老样本 = 视界边缘:留存按时间,不按拍数"
        );
        assert_eq!(h.len(), (HIST_HORIZON_S + 1) as usize);
        assert!(
            h.windows(2).all(|w| w[0].2 < w[1].2),
            "ts 严格递增(重采样与断档折叠的前提)"
        );
        assert!(
            h.iter().all(|s| s.0 == 10.0 && s.1 == 5.0),
            "值原样保留,没有合并/插值"
        );
    }

    #[test]
    fn a_slow_cadence_keeps_its_span_and_a_fast_one_appends_without_loss() {
        // 60s 节拍采 100 拍(跨度 5940s),再切 1s 节拍:慢节拍的历史
        // 原样都在(跨度没出视界),快节拍从后面接上——两种节拍的样本
        // 共存于同一条走线,谁也不挤掉谁
        let mut h = Vec::new();
        for i in 0..100u64 {
            push_beat(&mut h, 10.0, 5.0, 1_000 + i * 60);
        }
        assert_eq!(h.len(), 100);
        for i in 0..600u64 {
            push_beat(&mut h, 20.0, 10.0, 1_000 + 99 * 60 + i);
        }
        assert_eq!(h.len(), 700, "跨度 9940s < 视界:一个不丢");
        assert_eq!(h.first().map(|s| (s.2, s.0)), Some((1_000, 10.0)));
        assert_eq!(h.last().map(|s| (s.2, s.0)), Some((7_539, 20.0)));
    }

    #[test]
    fn a_long_sleep_collapses_to_the_last_sample_not_to_zero() {
        // 休眠过夜:重启后第一步只留最新样本(不许把整个 Vec 清空,
        // 也不许把停走前的老样本当成「刚刚」画出来)
        let mut h = Vec::new();
        for i in 0..50u64 {
            push_beat(&mut h, 10.0, 5.0, 1_000 + i);
        }
        push_beat(&mut h, 7.0, 3.0, 1_000 + 86_400);
        assert_eq!(h.len(), 1);
        assert_eq!(h.last().map(|s| (s.2, s.0)), Some((87_400, 7.0)));
    }

    #[test]
    fn shared_apply_keeps_last_good_and_sums() {
        let nodes = vec![cfg::NodeCfg::ssh("a")];
        let mut sh = FleetShared::new(&nodes, Vec::new());
        let ok = poll::NodeRound {
            sample: model::aggregate("a", &model::fixture::snap("host-a", 10.0, 5.0), 7),
            raw: Some(model::fixture::snap("host-a", 10.0, 5.0)),
        };
        sh.apply(vec![ok], 1);
        assert_eq!(sh.round, 1);
        assert_eq!(sh.sum_hist.last().map(|s| (s.0, s.1)), Some((10.0, 5.0)));
        assert_eq!(sh.last_ok.get("a"), Some(&1));

        // 失败轮:样本换错误行,raw/last_ok 保留
        let bad = poll::NodeRound {
            sample: model::failed("a", "pull timed out".into()),
            raw: None,
        };
        sh.apply(vec![bad], 2);
        let view = sh.view(&["a".to_string()], 2, 5);
        assert!(view.samples.get("a").unwrap().error.is_some());
        assert!(view.raws.contains_key("a"), "raw 保留");
        assert_eq!(sh.last_ok.get("a"), Some(&1), "last_ok 不被失败轮覆盖");
        assert_eq!(
            sh.sum_hist.last().map(|s| (s.0, s.1)),
            Some((0.0, 0.0)),
            "错误节点不计入合计"
        );
    }

    #[test]
    fn render_sanitizes_remote_strings() {
        let nodes = vec![cfg::NodeCfg::ssh("t")];
        let mut s = model::fixture::snap("\x1b]0;evil\x07node", 10.0, 5.0);
        if let Some(p) = s.procs.first_mut() {
            p.name = "\x1b[31msneaky\x1b[0m".into();
        }
        let mut sh = FleetShared::new(&nodes, Vec::new());
        sh.apply(
            vec![poll::NodeRound {
                sample: model::aggregate("t", &s, 5),
                raw: None,
            }],
            1,
        );
        let out = render(&sh, false, &(None, None));
        assert!(!out.contains('\x1b'), "控制符必须被剥掉:{out:?}");
        assert!(out.contains("sneaky"), "top talker 名字要出现(sanitize 后)");
        // 远端 hostname 不进 CLI 表的 node 列(target 全行统一):控制符
        // 连同整个 hostname 一起到不了这张表
        assert!(!out.contains("evilnode"), "{out:?}");
    }

    #[test]
    fn render_shows_pending_placeholder_before_first_round() {
        let nodes = vec![cfg::NodeCfg::ssh("nas")];
        let sh = FleetShared::new(&nodes, Vec::new());
        let out = render(&sh, false, &(None, None));
        assert!(out.contains("nas"), "首帧前节点就要在表上: {out:?}");
    }

    #[test]
    fn render_speaks_target_for_every_round_type() {
        // node 列全行统一 target:成功、失败、未回三种轮次一行一个名字,
        // 远端 hostname 不进主键列(TUI 同约定;防 hostname 伪装)
        let nodes = vec![cfg::NodeCfg::ssh("alias")];
        let mut sh = FleetShared::new(&nodes, Vec::new());
        sh.apply(
            vec![poll::NodeRound {
                sample: model::aggregate("alias", &model::fixture::snap("real-host", 10.0, 5.0), 1),
                raw: Some(model::fixture::snap("real-host", 10.0, 5.0)),
            }],
            1,
        );
        sh.apply(
            vec![poll::NodeRound {
                sample: model::failed("alias", "boom".into()),
                raw: None,
            }],
            2,
        );
        let out = render(&sh, false, &(None, None));
        for (k, line) in out.lines().skip(1).enumerate() {
            assert!(
                line.contains("alias"),
                "第 {k} 行必须以 target 出现: {line:?}"
            );
            assert!(
                !line.contains("real-host"),
                "远端 hostname 不许进 node 列: {line:?}"
            );
        }
        // 未回过的节点同样是 target
        let sh = FleetShared::new(&[cfg::NodeCfg::ssh("never-up")], Vec::new());
        let out = render(&sh, false, &(None, None));
        assert!(
            out.lines().nth(1).unwrap().contains("never-up"),
            "未回过的节点显示 target: {out:?}"
        );
    }

    #[test]
    fn render_flags_a_degraded_conn_scan() {
        // 节点自报连接扫描降级:节点格里 ⚠(列宽内)+ 行尾原因——0 conns
        // 是采集坏了不是安静;干净行不受影响
        let nodes = vec![cfg::NodeCfg::ssh("bad"), cfg::NodeCfg::ssh("ok")];
        let mut sh = FleetShared::new(&nodes, Vec::new());
        let mut bad = model::fixture::snap("hb", 10.0, 5.0);
        bad.meta.conn_degraded = Some("socket".into());
        sh.apply(
            vec![
                poll::NodeRound {
                    sample: model::aggregate("bad", &bad, 1),
                    raw: Some(bad),
                },
                poll::NodeRound {
                    sample: model::aggregate("ok", &model::fixture::snap("ho", 1.0, 1.0), 1),
                    raw: None,
                },
            ],
            1,
        );
        let out = render(&sh, false, &(None, None));
        let bad_row = out.lines().nth(1).unwrap();
        assert!(bad_row.contains("bad ⚠"), "降级行要有标记: {bad_row:?}");
        assert!(
            bad_row.contains("conn scan degraded: socket"),
            "行尾带原因: {bad_row:?}"
        );
        let ok_row = out.lines().nth(2).unwrap();
        assert!(!ok_row.contains('⚠'), "干净行不带标记: {ok_row:?}");
    }

    #[test]
    fn a_sample_is_evaluated_once_not_once_per_tick() {
        // 迟滞要的是两次"测量":同一份样本跨两拍不能算两次,否则慢节点
        // (或小间隔下)一次突发就能触发告警
        let nodes = vec![cfg::NodeCfg::ssh("a")];
        let mut sh = FleetShared::new(&nodes, Vec::new());
        let mut eng = alerts::AlertEngine::new(vec![alerts::AlertRule::NodeRx(50.0)], false);
        let (mut miss, mut seen) = (HashMap::new(), HashMap::new());
        let hot = || poll::NodeRound {
            sample: model::aggregate("a", &model::fixture::snap("h", 100.0, 0.0), 1),
            raw: None,
        };
        sh.commit(hot(), 1);
        assert!(
            evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 1).is_empty(),
            "第 1 拍:迟滞未满"
        );
        assert!(
            evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 2).is_empty(),
            "旧样本不推进迟滞"
        );
        assert_eq!(sh.round, 2, "节拍照常推进");
        sh.commit(hot(), 3);
        let ev = evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 3);
        assert!(
            matches!(ev.as_slice(), [alerts::AlertEvent::Fire(k, _)] if k.ends_with("@a")),
            "第二次测量才触发:{ev:?}"
        );
    }

    #[test]
    fn a_node_still_on_its_first_pull_is_not_down() {
        let nodes = vec![cfg::NodeCfg::ssh("fast"), cfg::NodeCfg::ssh("slow")];
        let mut sh = FleetShared::new(&nodes, Vec::new());
        let mut eng = alerts::AlertEngine::new(vec![alerts::AlertRule::NodeDown], false);
        let (mut miss, mut seen) = (HashMap::new(), HashMap::new());
        sh.commit(
            poll::NodeRound {
                sample: model::aggregate("fast", &model::fixture::snap("h", 1.0, 1.0), 1),
                raw: None,
            },
            1,
        );
        // slow 的首次拉取还在飞:一连几拍没有样本 ≠ 失联
        for now in 1..6 {
            let ev = evaluate(&mut sh, &mut eng, &mut miss, &mut seen, now);
            assert!(ev.is_empty(), "没有样本不该报 node-down:{ev:?}");
        }
        assert_eq!(miss.get("slow"), None, "没有样本不记失联");
        // 拉取失败落地之后才开始数
        sh.commit(
            poll::NodeRound {
                sample: model::failed("slow", "boom".into()),
                raw: None,
            },
            6,
        );
        evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 6);
        assert_eq!(miss["slow"], 1);
        assert_eq!(sh.sum_hist.len(), 6, "每一拍都有走线样本");
    }

    /// serve 的缓存被重复拉到时(http 传输,interval ≤ 节点 tick),同一份
    /// 快照(meta.ts 相同)不许被当两次测量:迟滞要真的两份不同测量,
    /// 一次回落读数也不许解除已触发的告警
    #[test]
    fn repeated_serve_snapshots_do_not_advance_hysteresis() {
        let nodes = vec![cfg::NodeCfg::ssh("a")];
        let mut sh = FleetShared::new(&nodes, Vec::new());
        let mut eng = alerts::AlertEngine::new(vec![alerts::AlertRule::NodeRx(50.0)], false);
        let (mut miss, mut seen) = (HashMap::new(), HashMap::new());
        let round = |snap: &crate::snapshot::Snapshot| poll::NodeRound {
            sample: model::aggregate("a", snap, 1),
            raw: Some(snap.clone()),
        };
        let mut hot = model::fixture::snap("h", 100.0, 0.0);
        hot.meta.ts = 100;
        sh.commit(round(&hot), 1);
        assert!(
            evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 1).is_empty(),
            "第 1 拍迟滞未满"
        );
        // 同一份缓存被再次拉到:当拍冻结,不许把迟滞喂满
        sh.commit(round(&hot), 2);
        let ev = evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 2);
        assert!(ev.is_empty(), "重复快照不许触发: {ev:?}");
        assert!(eng.active().is_empty());
        // 新测量(ts 变了)才推进迟滞 → 触发
        let mut hot2 = hot.clone();
        hot2.meta.ts = 101;
        sh.commit(round(&hot2), 3);
        let ev = evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 3);
        assert!(
            matches!(ev.as_slice(), [alerts::AlertEvent::Fire(_, _)]),
            "两份不同的测量才触发: {ev:?}"
        );
        // 回落侧对称:一次低读数 + 同 ts 重复,不许解除;两份不同的
        // 回落测量才解除
        let mut low = model::fixture::snap("h", 1.0, 0.0);
        low.meta.ts = 102;
        sh.commit(round(&low), 4);
        assert!(
            evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 4).is_empty(),
            "回落第 1 拍"
        );
        sh.commit(round(&low), 5);
        let ev = evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 5);
        assert!(ev.is_empty(), "重复的回落样本不许解除: {ev:?}");
        let mut low2 = low.clone();
        low2.meta.ts = 103;
        sh.commit(round(&low2), 6);
        let ev = evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 6);
        assert!(
            matches!(ev.as_slice(), [alerts::AlertEvent::Clear(_, _)]),
            "两份不同的回落测量才解除: {ev:?}"
        );
    }

    /// --once 的脚本语义:迟滞与失联阈值降到 1,一轮就能出告警
    /// (run_cli 的 once 分支对引擎做的就是这个配置)
    #[test]
    fn once_semantics_fire_on_a_single_round() {
        let mut eng = alerts::AlertEngine::new(
            vec![alerts::AlertRule::NodeRx(50.0), alerts::AlertRule::NodeDown],
            false,
        );
        eng.hysteresis = 1;
        eng.node_down_rounds = 1;
        let nodes = vec![cfg::NodeCfg::ssh("a"), cfg::NodeCfg::ssh("down")];
        let mut sh = FleetShared::new(&nodes, Vec::new());
        let mut hot = model::fixture::snap("h", 100.0, 0.0);
        hot.meta.ts = 1;
        let rounds = vec![
            poll::NodeRound {
                sample: model::aggregate("a", &hot, 1),
                raw: Some(hot),
            },
            poll::NodeRound {
                sample: model::failed("down", "boom".into()),
                raw: None,
            },
        ];
        let ev = apply_round(&mut sh, &mut eng, &mut HashMap::new(), rounds, 1);
        assert_eq!(ev.len(), 2, "超阈与失联都要在一轮内出事件: {ev:?}");
        assert!(
            ev.iter()
                .any(|e| matches!(e, alerts::AlertEvent::Fire(k, _) if k.contains("node rx"))),
            "速率规则一轮触发: {ev:?}"
        );
        assert!(
            ev.iter()
                .any(|e| matches!(e, alerts::AlertEvent::Fire(k, _) if k.contains("node-down"))),
            "失联规则一轮触发: {ev:?}"
        );
    }

    /// 同秒但**不同**的测量(ts 相同、速率位不同)不许被去重冻掉:
    /// r 键 kick 出的拉取落在上一份快照同一秒时,ts 分不开它们,
    /// 速率位分得开(同秒两次真实测量的速率和几乎必然不同)
    #[test]
    fn same_ts_but_new_measurement_still_counts_as_fresh() {
        let nodes = vec![cfg::NodeCfg::ssh("a")];
        let mut sh = FleetShared::new(&nodes, Vec::new());
        let mut eng = alerts::AlertEngine::new(vec![alerts::AlertRule::NodeRx(50.0)], false);
        let (mut miss, mut seen) = (HashMap::new(), HashMap::new());
        let round = |snap: &crate::snapshot::Snapshot| poll::NodeRound {
            sample: model::aggregate("a", snap, 1),
            raw: Some(snap.clone()),
        };
        let mut s1 = model::fixture::snap("h", 100.0, 0.0);
        s1.meta.ts = 200;
        sh.commit(round(&s1), 1);
        let _ = evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 1);
        // 同一秒、不同速率的真实测量:必须算新样本,迟滞才不被冤枉地冻住
        let mut s2 = model::fixture::snap("h", 10.0, 0.0);
        s2.meta.ts = 200;
        sh.commit(round(&s2), 2);
        let _ = evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 2);
        assert_eq!(sh.ver["a"], 2, "同秒不同测量 = 两次入库");
        // serve 缓存的重复(同 ts 且速率位相同)仍然冻结
        sh.commit(round(&s2), 3);
        let _ = evaluate(&mut sh, &mut eng, &mut miss, &mut seen, 3);
        assert_eq!(sh.ver["a"], 2, "同秒同速率的重复 = 冻结拍");
    }

    /// 对抗性复查(第三轮):--transport/--port/--token 的顺序矩阵。
    /// 选项在 --host **之前** = 后续主机的默认;在 **之后** = 只改最近
    /// 一台(帮助文本承诺的 "for the most recent --host")。修复过的
    /// 缺陷:改完最近一台后 pending 值仍被装填,下一台 --host 照样继承
    #[test]
    fn transport_port_token_order_matrix() {
        use cfg::Transport;
        // 选项在前:只属于那一台
        let o = parse_args(&arglist(&[
            "--transport",
            "http",
            "--port",
            "8000",
            "--token",
            "ff",
            "--host",
            "a",
            "--host",
            "b",
        ]))
        .unwrap()
        .unwrap();
        let h = o.hosts.unwrap();
        assert_eq!(h[0].transport, Transport::Http);
        assert_eq!(h[0].port, 8000);
        assert_eq!(h[0].token.as_deref(), Some("ff"));
        assert_eq!(h[1].transport, Transport::Ssh, "b 不继承(选项在前)");
        assert_eq!(h[1].port, cfg::DEFAULT_PORT);
        assert_eq!(h[1].token, None);
        // 选项在后:只改最近一台,下一台必须是干净的默认
        let o = parse_args(&arglist(&[
            "--host",
            "a",
            "--transport",
            "http",
            "--host",
            "b",
        ]))
        .unwrap()
        .unwrap();
        let h = o.hosts.unwrap();
        assert_eq!(h[0].transport, Transport::Http, "a 被改");
        assert_eq!(h[1].transport, Transport::Ssh, "b 必须仍是 ssh");
        let o = parse_args(&arglist(&["--host", "a", "--token", "ff", "--host", "b"]))
            .unwrap()
            .unwrap();
        let h = o.hosts.unwrap();
        assert_eq!(h[0].token.as_deref(), Some("ff"));
        assert_eq!(h[1].token, None, "b 必须无 token");
        let o = parse_args(&arglist(&["--host", "a", "--port", "9000", "--host", "b"]))
            .unwrap()
            .unwrap();
        let h = o.hosts.unwrap();
        assert_eq!(h[0].port, 9000);
        assert_eq!(h[1].port, cfg::DEFAULT_PORT, "b 必须仍是默认端口");
    }
}
