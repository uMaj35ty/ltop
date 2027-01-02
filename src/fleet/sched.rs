//! fleet 轮询调度:每个节点按自己的节奏拉,走线与告警按固定节拍推进。
//!
//! 旧版是整轮同步:一轮要等所有节点应答或超时才结束,一台慢节点就把
//! 整个 fleet 的刷新拖到它的节奏上(实测一台名字解析不出来的退役机器
//! 每轮白等 10 秒,interval=2 实际 12 秒一轮)。现在:
//! - 拉取:每个节点一份排期,到点各起一个线程,拉完立刻入库,不等别人;
//!   失败的节点按 间隔 ×2、×4 … 退避重试(封顶 max(间隔, 30 秒)),离线
//!   的机器不再每个间隔都来撞一次;r 键 / 暂停恢复立刻拉一次;
//! - 节拍:Σ 走线与告警评估每 interval 推进一次,与节点快慢无关;
//! - 对齐:正常节点在节拍前"上次耗时 + 余量"启动,新样本正好赶在节拍前
//!   落地(等间隔盲拉会让每一拍用的都是一整个间隔前的旧数)。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::alerts::{AlertEngine, AlertEvent, AlertRule};
use super::poll::NodeRound;
use super::{evaluate, unix_now, FleetShared, PollerCtl};

/// 一次拉取(生产 = ssh;测试换成假实现)
pub type FetchFn =
    Arc<dyn Fn(&super::cfg::NodeCfg, Option<&AtomicBool>) -> NodeRound + Send + Sync>;
type Job = JoinHandle<(NodeRound, Duration)>;

/// 退避重试的等待上限:恢复的节点最迟这么久后被发现
const BACKOFF_CAP: Duration = Duration::from_secs(30);
/// 节拍前的启动余量(排程抖动 + 入库延迟)
const LEAD: Duration = Duration::from_millis(250);
/// 还没有耗时记录时的估计(ltop --json 自己要采样两轮)
const GUESS: Duration = Duration::from_millis(1500);
/// 调度循环的最长睡眠:pause / refresh / stop 的响应粒度
const SLICE: Duration = Duration::from_millis(100);
/// 退出时等在飞拉取收刀的总上限(drain 并发轮询的 deadline)
const DRAIN_CAP: Duration = Duration::from_millis(1500);
/// 在飞拉取并发上限:百机下一拍最多这么多个 ssh 同时起——MAX_NODES 放开
/// 到 256 之后,fork bomb 防线从数量挪到这里。到点但被闸住的节点不丢
/// 排期,下一格(SLICE 粒度)有空位就先起它;样本晚到一拍 = 「拉取比
/// 节拍慢」的既有口径(seen 序号兜底,不会重复评估)
pub(crate) const MAX_INFLIGHT: usize = 32;

/// 失败后的等待:间隔 × 2^(失败次数−1),不超过 max(间隔, 30 秒)
pub fn backoff(fails: u32, interval: Duration) -> Duration {
    let shift = fails.saturating_sub(1).min(16);
    interval
        .saturating_mul(1 << shift)
        .min(interval.max(BACKOFF_CAP))
}

/// 距离该拉还有多久(None = 从没拉过,立刻拉)
fn wait_left(s: &Slot, tick_at: Instant, interval: Duration, now: Instant) -> Option<Duration> {
    let done = s.done?;
    if s.fails > 0 {
        return Some((done + backoff(s.fails, interval)).saturating_duration_since(now));
    }
    let lead = s.took + LEAD;
    if lead >= interval {
        // 拉取本身比节拍还慢:赶不上节拍,拉完歇半个节拍接着拉
        return Some((done + interval / 2).saturating_duration_since(now));
    }
    // 对齐节拍:在节拍前 lead 启动,新样本正好赶在节拍前落地。上一份
    // 样本已经能赶上这一拍时,这一拍不再拉,瞄准下一拍
    let mut start = tick_at.checked_sub(lead).unwrap_or(now);
    if start < done {
        start += interval;
    }
    Some(start.saturating_duration_since(now))
}

struct Slot {
    node: super::cfg::NodeCfg,
    /// 上次拉取结束的时刻(None = 还没拉过)
    done: Option<Instant>,
    /// 连续失败次数(成功归零)
    fails: u32,
    /// 上次拉取的实际耗时
    took: Duration,
    /// r 键 / 暂停恢复:立刻拉一次,不等排期
    kick: bool,
    handle: Option<Job>,
}

/// 推进一格的结果
pub struct Step {
    pub stopped: bool,
    pub ticked: bool,
    pub events: Vec<AlertEvent>,
}

/// 一次性轮次的并发闸(`--once`/CLI 轮用):线程先领许可再拉,Drop
/// 归还并唤醒下一个——拉取线程 panic 走 unwind 照样归还,许可不漏。
/// 与常驻 Sched 的计数闸同一条 32 的防线:不能让 `--once` 成为
/// fork bomb 防线的后门(P1 评审二轮实指)
pub(crate) struct PullGate {
    state: Arc<(Mutex<usize>, Condvar)>,
}

pub(crate) struct PullPermit<'a> {
    state: &'a (Mutex<usize>, Condvar),
}

impl Drop for PullPermit<'_> {
    fn drop(&mut self) {
        let (cur, cv) = self.state;
        *cur.lock().unwrap() -= 1;
        cv.notify_one();
    }
}

impl PullGate {
    pub(crate) fn new() -> Self {
        PullGate {
            state: Arc::new((Mutex::new(0), Condvar::new())),
        }
    }

    pub(crate) fn acquire(&self) -> PullPermit<'_> {
        let (cur, cv) = &*self.state;
        let mut c = cur.lock().unwrap();
        while *c >= MAX_INFLIGHT {
            c = cv.wait(c).unwrap();
        }
        *c += 1;
        PullPermit {
            state: &*self.state,
        }
    }
}

impl Step {
    fn new(stopped: bool, ticked: bool) -> Self {
        Step {
            stopped,
            ticked,
            events: Vec::new(),
        }
    }
}

pub struct Sched {
    slots: Vec<Slot>,
    fetch: FetchFn,
    ctl: PollerCtl,
    engine: AlertEngine,
    /// 逐节点连续失败节拍数(node-down 用;成功归零)
    miss: HashMap<String, u32>,
    /// 每个节点上次参与评估时的入库序号:没变 = 这一拍没有新样本
    seen: HashMap<String, u64>,
    next_tick: Instant,
    interval: u64,
    paused: bool,
    /// 并发闸的轮转扫描起点:每格从上次发完的位置继续,声明序靠前的
    /// 节点拉完再到期也抢不走后面节点的槽位(否则百机下恰好前 64 台
    /// 永远在线、后面的饿死——0.3.3-beta 冒烟实测)
    scan_cursor: usize,
}

impl Sched {
    pub fn new(
        nodes: Vec<super::cfg::NodeCfg>,
        ctl: PollerCtl,
        rules: Vec<AlertRule>,
        zh: bool,
        fetch: FetchFn,
    ) -> Self {
        Self::with_start(nodes, ctl, rules, zh, fetch, Instant::now())
    }

    /// `start` = 首个节拍的锚点(测试传假时钟)
    fn with_start(
        nodes: Vec<super::cfg::NodeCfg>,
        ctl: PollerCtl,
        rules: Vec<AlertRule>,
        zh: bool,
        fetch: FetchFn,
        start: Instant,
    ) -> Self {
        let interval = ctl.interval.load(Ordering::Relaxed).max(1);
        Sched {
            slots: nodes
                .into_iter()
                .map(|node| Slot {
                    node,
                    done: None,
                    fails: 0,
                    took: GUESS,
                    kick: false,
                    handle: None,
                })
                .collect(),
            fetch,
            ctl,
            engine: AlertEngine::new(rules, zh),
            miss: HashMap::new(),
            seen: HashMap::new(),
            next_tick: start + Duration::from_secs(interval),
            interval,
            paused: false,
            scan_cursor: 0,
        }
    }

    fn stopped(&self) -> bool {
        self.ctl.stop.load(Ordering::Relaxed)
    }

    /// 推进一格:`now` 由调用者给(生产 = Instant::now(),测试 = 假时钟)。
    /// 收割已完成的拉取 → 到点的节点起线程 → 到点的节拍评估告警。
    /// 暂停期间只收割(在飞的结果照常入库),不拉、不推进节拍
    pub fn step(&mut self, now: Instant, shared: &Mutex<FleetShared>) -> Step {
        if self.stopped() {
            return Step::new(true, false);
        }
        self.reap(now, shared);
        if self.ctl.pause.load(Ordering::Relaxed) {
            self.paused = true;
            return Step::new(false, false);
        }
        let interval = self.set_interval(now);
        if std::mem::take(&mut self.paused) {
            // 恢复:全部立刻拉一次,节拍从现在重新排
            self.kick_all();
            self.next_tick = now + interval;
        }
        if self.ctl.refresh.swap(false, Ordering::Relaxed) {
            self.kick_all();
        }
        self.spawn_due(now, interval);
        if now < self.next_tick {
            return Step::new(false, false);
        }
        // 错过的节拍只补一次:机器刚从睡眠里醒不来一阵连拍
        self.next_tick = now + interval;
        // 锁中毒(持锁线程曾 panic)不该瘫痪整个数据面:取回内部数据继续
        let mut g = match shared.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let events = evaluate(
            &mut g,
            &mut self.engine,
            &mut self.miss,
            &mut self.seen,
            unix_now(),
        );
        Step {
            stopped: false,
            ticked: true,
            events,
        }
    }

    /// 读当前间隔;改短 → 下一拍提前,改长 → 已排的下一拍不拖过新间隔
    fn set_interval(&mut self, now: Instant) -> Duration {
        let secs = self.ctl.interval.load(Ordering::Relaxed).max(1);
        let interval = Duration::from_secs(secs);
        if secs != self.interval {
            self.next_tick = self.next_tick.min(now + interval);
            self.interval = secs;
        }
        interval
    }

    /// 让没在飞的节点下一格就拉(在飞的马上就有结果,不重复拉)
    fn kick_all(&mut self) {
        for s in &mut self.slots {
            s.kick = s.handle.is_none();
        }
    }

    fn spawn_due(&mut self, now: Instant, interval: Duration) {
        let tick_at = self.next_tick;
        // 并发闸:在飞 + 本格已起 ≤ MAX_INFLIGHT。被闸住的节点排期原样
        // 保留(wait_left 仍 ≤ 0),下一格收割腾出空位就从它继续。扫描
        // 从轮转游标开始——固定从 0 号起扫的话,声明序靠前的节点拉完
        // 马上又到期,槽位永远被它们占满,靠后的节点饿死(百机实测:
        // 恰好前 64 台在线);轮转一圈人人有份
        let mut inflight = self.slots.iter().filter(|s| s.handle.is_some()).count();
        let n = self.slots.len();
        let mut last_spawned = None;
        for k in 0..n {
            if inflight >= MAX_INFLIGHT {
                break;
            }
            let i = (self.scan_cursor + k) % n;
            let s = &mut self.slots[i];
            if s.handle.is_some() {
                continue;
            }
            if !s.kick && !wait_left(s, tick_at, interval, now).is_none_or(|d| d.is_zero()) {
                continue;
            }
            s.kick = false;
            let node = s.node.clone();
            let (fetch, stop) = (Arc::clone(&self.fetch), Arc::clone(&self.ctl.stop));
            s.handle = Some(std::thread::spawn(move || {
                let t0 = Instant::now();
                (fetch(&node, Some(&stop)), t0.elapsed())
            }));
            inflight += 1;
            last_spawned = Some(i);
        }
        if let Some(i) = last_spawned {
            self.scan_cursor = (i + 1) % n;
        }
    }

    /// 收割:已结束的拉取线程取结果入库。每个节点一落地就入库,不等别人
    fn reap(&mut self, now: Instant, shared: &Mutex<FleetShared>) {
        for s in &mut self.slots {
            if !s.handle.as_ref().is_some_and(JoinHandle::is_finished) {
                continue;
            }
            let (ok, took) = match s.handle.take().and_then(|h| h.join().ok()) {
                Some((round, took)) => {
                    let ok = round.sample.error.is_none();
                    let mut g = match shared.lock() {
                        Ok(g) => g,
                        Err(e) => e.into_inner(),
                    };
                    g.commit(round, unix_now());
                    (ok, Some(took))
                }
                // 线程 panic = 这次没拉到:按失败记(走退避),耗时沿用旧值
                None => (false, None),
            };
            s.done = Some(now);
            s.took = took.unwrap_or(s.took);
            s.fails = if ok { 0 } else { s.fails.saturating_add(1) };
        }
    }

    /// 到下一个事件(节拍或某节点到点)还有多久,封顶 SLICE
    fn next_wake(&self, now: Instant) -> Duration {
        if self.paused {
            // 暂停期间 next_tick 停在过去,不特判的话 wake=0 → 2ms 空转
            return SLICE;
        }
        let interval = Duration::from_secs(self.interval);
        let mut wake = self.next_tick.saturating_duration_since(now);
        for s in &self.slots {
            if s.handle.is_some() || s.kick {
                continue;
            }
            if let Some(d) = wait_left(s, self.next_tick, interval, now) {
                wake = wake.min(d);
            }
        }
        wake.min(SLICE).max(Duration::from_millis(2))
    }

    /// stop 之后:在飞的拉取自己会看到 stop 立刻收刀,这里等它们落地并
    /// 丢弃结果(被截断的失败样本不入库——会伪造 node-down 连击)
    fn drain(&mut self) {
        // 并发等收刀,总上限 1.5s:串行 join 64 节点每槽 ~150-300ms,最坏
        // 20s,q 退出整个画面冻在 alt screen;卡死的拉取(对端不关管道)
        // 更是永不返回。子进程在各线程内已被 kill,到期未收刀的槽位直接
        // detach(drop JoinHandle),残留 fd/线程随进程退出由内核收尾
        let deadline = Instant::now() + DRAIN_CAP;
        let mut handles: Vec<_> = self
            .slots
            .iter_mut()
            .filter_map(|s| s.handle.take())
            .collect();
        while !handles.is_empty() && Instant::now() < deadline {
            handles.retain(|h| !h.is_finished());
            if !handles.is_empty() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// 生产循环:按真实时钟推进,每个节拍回调一次(通知 / CLI 打印)
    pub fn run(mut self, shared: &Mutex<FleetShared>, mut on_tick: impl FnMut(Vec<AlertEvent>)) {
        // headless 形态(CLI/once)没有事件循环去查 TERM 旗标,在这里补查:
        // systemd stop / 关窗不再只能等 KillTimeout 后被 SIGKILL。TUI 路径
        // 已在自己的循环里查旗标,这里重复读同一个原子,无害
        while !self.stopped() && !crate::term_requested() {
            let step = self.step(Instant::now(), shared);
            if step.stopped {
                break;
            }
            if step.ticked {
                on_tick(step.events);
            }
            std::thread::sleep(self.next_wake(Instant::now()));
        }
        self.drain();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::model;
    use std::sync::atomic::{AtomicU64, AtomicUsize};
    use std::sync::mpsc;

    type Counters = Arc<Mutex<HashMap<String, usize>>>;

    struct Rig {
        s: Sched,
        shared: Mutex<FleetShared>,
        counts: Counters,
        /// 放行 "slow*" 节点的闸门
        gate: mpsc::Sender<()>,
        /// 置位后 "bad*" 节点转为成功
        healed: Arc<AtomicBool>,
    }

    /// 假拉取(不碰 ssh):按节点名分流——"slow*" 阻塞到闸门放行,"bad*"
    /// 在 healed 之前一律失败,其余立刻返回成功。每次调用计数
    fn fake(
        counts: Counters,
        gate: Arc<Mutex<mpsc::Receiver<()>>>,
        healed: Arc<AtomicBool>,
    ) -> FetchFn {
        Arc::new(move |n, stop| {
            let t = &n.target;
            *counts.lock().unwrap().entry(t.to_string()).or_default() += 1;
            if t.starts_with("slow") {
                let rx = gate.lock().unwrap();
                loop {
                    if stop.is_some_and(|s| s.load(Ordering::Relaxed))
                        || rx.recv_timeout(Duration::from_millis(2)).is_ok()
                    {
                        break;
                    }
                }
            }
            if t.starts_with("bad") && !healed.load(Ordering::Relaxed) {
                return NodeRound {
                    sample: model::failed(t, "boom".into()),
                    raw: None,
                };
            }
            NodeRound {
                sample: model::aggregate(t, &model::fixture::snap("h", 10.0, 5.0), 1),
                raw: None,
            }
        })
    }

    fn rig(v: &[&str], rules: Vec<AlertRule>) -> Rig {
        let nodes: Vec<crate::fleet::cfg::NodeCfg> = v
            .iter()
            .map(|t| crate::fleet::cfg::NodeCfg::ssh(t))
            .collect();
        let (counts, healed) = (Counters::default(), Arc::new(AtomicBool::new(false)));
        let (tx, rx) = mpsc::channel();
        let shared = Mutex::new(FleetShared::new(&nodes, Vec::new()));
        let ctl = PollerCtl {
            interval: Arc::new(AtomicU64::new(1)),
            ..PollerCtl::default()
        };
        let s = Sched::with_start(
            nodes,
            ctl,
            rules,
            false,
            fake(
                Arc::clone(&counts),
                Arc::new(Mutex::new(rx)),
                Arc::clone(&healed),
            ),
            Instant::now(),
        );
        Rig {
            s,
            shared,
            counts,
            gate: tx,
            healed,
        }
    }

    fn count(c: &Counters, t: &str) -> usize {
        c.lock().unwrap().get(t).copied().unwrap_or(0)
    }

    /// 等某个节点的在飞拉取结束(真线程,轮询 is_finished)
    fn settle(s: &Sched, t: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let busy = s
                .slots
                .iter()
                .find(|x| x.node.target == t)
                .and_then(|x| x.handle.as_ref())
                .is_some_and(|h| !h.is_finished());
            if !busy || Instant::now() > deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// drain 上限:在飞拉取彻底卡死(stop 也救不了,模拟对端攥住管道不
    /// 撒手)时,run() 必须在上限内返回——旧实现串行 join,一个卡死的
    /// 槽位就能让 q 退出永久冻在 alt screen
    #[test]
    fn drain_caps_the_wait_when_a_fetch_never_returns() {
        let nodes = vec![crate::fleet::cfg::NodeCfg::ssh("wedged")];
        let shared = Arc::new(Mutex::new(FleetShared::new(&nodes, Vec::new())));
        let ctl = PollerCtl {
            interval: Arc::new(AtomicU64::new(1)),
            ..PollerCtl::default()
        };
        let stop = Arc::clone(&ctl.stop);
        let wedged: FetchFn = Arc::new(|_n, _stop| loop {
            std::thread::sleep(Duration::from_millis(5));
        });
        let mut s = Sched::with_start(nodes, ctl, Vec::new(), false, wedged, Instant::now());
        s.step(Instant::now(), &shared); // 在飞:线程进死循环
        stop.store(true, Ordering::Relaxed);
        let (done_tx, done_rx) = mpsc::channel();
        let th = std::thread::spawn(move || {
            s.run(&shared, |_| {});
            done_tx.send(()).expect("test receiver alive");
        });
        done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("run() must return despite a wedged fetch (drain cap)");
        th.join().expect("run thread clean exit");
    }

    #[test]
    fn a_slow_node_never_holds_the_others_or_the_tick() {
        let Rig {
            mut s,
            shared,
            counts,
            gate,
            healed: _,
        } = rig(&["fast", "slow"], Vec::new());
        let (base, sec) = (Instant::now(), Duration::from_secs(1));
        s.step(base, &shared); // 首格:两个节点各起一次拉取
                               // 计数是在拉取线程里才加的:慢节点的线程可能还没被调度到就走到下面
                               // 那条「不重复起」的断言(满载的 runner 上实测偶发),先等它起跑
        let deadline = Instant::now() + Duration::from_secs(5);
        while count(&counts, "slow") == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        settle(&s, "fast");
        s.step(base + sec, &shared); // fast 落地;slow 还在飞;节拍 1 照常推进
        {
            let g = shared.lock().unwrap();
            assert_eq!(g.round, 1, "慢节点在飞,节拍照样推进");
            assert!(g.samples.contains_key("fast") && !g.samples.contains_key("slow"));
        }
        s.step(base + 2 * sec, &shared); // 节拍 2:fast 再拉一次
        settle(&s, "fast");
        s.step(base + 3 * sec, &shared); // 节拍 3
        assert_eq!(count(&counts, "fast"), 2);
        assert_eq!(count(&counts, "slow"), 1, "在飞的拉取不重复起");
        let g = shared.lock().unwrap();
        assert_eq!(g.round, 3);
        assert_eq!(g.sum_hist.len(), 3, "每拍一个走线样本");
        assert!(
            g.sum_hist.iter().all(|s| (s.0, s.1) == (10.0, 5.0)),
            "slow 没数据,Σ 只算 fast"
        );
        assert!(
            g.sum_hist.windows(2).all(|w| w[0].2 <= w[1].2),
            "每点带拍时间戳且非降(同秒双拍合法)"
        );
        drop(g);
        // 放行:slow 落地入库,走线从下一拍起计入它
        gate.send(()).unwrap();
        settle(&s, "slow");
        s.step(base + 4 * sec, &shared);
        let g = shared.lock().unwrap();
        assert!(g.samples.get("slow").is_some_and(|x| x.error.is_none()));
        assert_eq!(g.round, 4);
        assert_eq!(g.sum_hist.last().map(|s| (s.0, s.1)), Some((20.0, 10.0)));
    }

    #[test]
    fn the_once_pull_gate_caps_concurrency() {
        // PullGate 是 --once 路径的 fork bomb 防线:100 个线程领许可,
        // 任意时刻在飞数不许越过 32,且闸不是死锁(人人能进出)
        let gate = PullGate::new();
        let (peak, cur) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        std::thread::scope(|s| {
            for _ in 0..100 {
                let (gate, peak, cur) = (&gate, &peak, &cur);
                s.spawn(move || {
                    let permit = gate.acquire();
                    let c = cur.fetch_add(1, Ordering::Relaxed) + 1;
                    peak.fetch_max(c, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(15));
                    cur.fetch_sub(1, Ordering::Relaxed);
                    drop(permit);
                });
            }
        });
        let p = peak.load(Ordering::Relaxed);
        assert!(p <= MAX_INFLIGHT, "闸失守:peak={p}");
        assert!(p >= 4, "闸把并发摁死了:peak={p}");
    }

    #[test]
    fn the_gate_starves_nobody() {
        // 拉取耗时 ≈ 节拍(现实里 ssh 就是这个量级):固定从 0 号起扫时,
        // 声明序靠前的节点拉完马上又到期,32 个槽位永远被它们霸占——
        // 轮转游标必须让 100 台的拉取次数几乎均匀
        const N: usize = 100;
        let nodes: Vec<crate::fleet::cfg::NodeCfg> = (0..N)
            .map(|i| crate::fleet::cfg::NodeCfg::ssh(&format!("n{i}")))
            .collect();
        let shared = Mutex::new(FleetShared::new(&nodes, Vec::new()));
        let ctl = PollerCtl {
            interval: Arc::new(AtomicU64::new(1)),
            ..PollerCtl::default()
        };
        let counts: Counters = Arc::new(Mutex::new(HashMap::new()));
        let fetch: FetchFn = {
            let counts = Arc::clone(&counts);
            Arc::new(move |n, _stop| {
                *counts.lock().unwrap().entry(n.target.clone()).or_default() += 1;
                std::thread::sleep(Duration::from_millis(120));
                NodeRound {
                    sample: model::aggregate(&n.target, &model::fixture::snap("h", 10.0, 5.0), 1),
                    raw: None,
                }
            })
        };
        let mut s = Sched::with_start(nodes, ctl, Vec::new(), false, fetch, Instant::now());
        let base = Instant::now();
        let ms = Duration::from_millis;
        for k in 0..120 {
            s.step(base + ms(100) * k as u32 + ms(100), &shared);
            std::thread::sleep(ms(30));
        }
        let c = counts.lock().unwrap();
        let counts_vec: Vec<usize> = (0..N).map(|i| c[&format!("n{i}")]).collect();
        let lo = counts_vec.iter().min().unwrap();
        let hi = counts_vec.iter().max().unwrap();
        assert!(
            hi - lo <= 4,
            "轮转失守:最忙 {hi} 次 vs 最闲 {lo} 次(按声明序饿死)"
        );
        assert!(*lo >= 2, "人人都拉到了");
    }

    #[test]
    fn inflight_pulls_never_exceed_the_cap() {
        // 100 台同时到期、每拉睡一小会:并发闸必须在任意时刻把在飞数摁在
        // MAX_INFLIGHT 内(无闸的话首拍就是 100 个线程),且被闸住的节点
        // 不丢排期、最终全员入库
        const N: usize = 100;
        let nodes: Vec<crate::fleet::cfg::NodeCfg> = (0..N)
            .map(|i| crate::fleet::cfg::NodeCfg::ssh(&format!("n{i}")))
            .collect();
        let (cur, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let shared = Mutex::new(FleetShared::new(&nodes, Vec::new()));
        let ctl = PollerCtl {
            interval: Arc::new(AtomicU64::new(1)),
            ..PollerCtl::default()
        };
        let fetch: FetchFn = {
            let (cur, peak) = (Arc::clone(&cur), Arc::clone(&peak));
            Arc::new(move |n, _stop| {
                let c = cur.fetch_add(1, Ordering::Relaxed) + 1;
                peak.fetch_max(c, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(15));
                cur.fetch_sub(1, Ordering::Relaxed);
                NodeRound {
                    sample: model::aggregate(&n.target, &model::fixture::snap("h", 10.0, 5.0), 1),
                    raw: None,
                }
            })
        };
        let mut s = Sched::with_start(nodes, ctl, Vec::new(), false, fetch, Instant::now());
        let base = Instant::now();
        let ms = Duration::from_millis;
        for k in 0..400 {
            s.step(base + ms(50) * k as u32 + ms(50), &shared);
            let done = shared.lock().unwrap().samples.len();
            if done == N && s.slots.iter().all(|x| x.handle.is_none()) {
                break;
            }
            std::thread::sleep(ms(10));
        }
        let p = peak.load(Ordering::Relaxed);
        assert!(p <= MAX_INFLIGHT, "并发闸失守:peak={p}");
        assert!(p >= 4, "闸把并发摁死了:peak={p}");
        assert_eq!(
            shared.lock().unwrap().samples.len(),
            N,
            "被闸住的节点最终都拉到了"
        );
    }

    #[test]
    fn failing_nodes_back_off_and_r_pulls_at_once() {
        let Rig {
            mut s,
            shared,
            counts,
            gate: _,
            healed,
        } = rig(&["bad"], vec![AlertRule::NodeDown]);
        let (base, sec) = (Instant::now(), Duration::from_secs(1));
        let mut fire_at = None;
        let mut clear_at = None;
        // 第 0 / 2 / 5 秒各失败一次(1 秒、2 秒、4 秒退避),退避里本该等到第 10 秒;
        // 第 9.5 秒按 r 立刻拉(第 4 次,成功),之后回到正常节奏:第 11 秒再拉
        let pulls = [1usize, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 1];
        for (k, want) in pulls.iter().enumerate() {
            let t = base + sec * k as u32;
            if k == 10 {
                // 修好了 + 按 r:不等退避,立刻拉
                healed.store(true, Ordering::Relaxed);
                s.ctl.refresh.store(true, Ordering::Relaxed);
                let st = s.step(t - sec / 2, &shared);
                assert!(!st.ticked);
                settle(&s, "bad");
                assert_eq!(count(&counts, "bad"), 4, "r 键立刻拉一次");
            }
            let before = count(&counts, "bad");
            let st = s.step(t, &shared);
            if st
                .events
                .iter()
                .any(|e| matches!(e, AlertEvent::Fire(k, _) if k == "alert node-down@bad"))
            {
                fire_at = Some(k);
            }
            if st
                .events
                .iter()
                .any(|e| matches!(e, AlertEvent::Clear(k, _) if k == "alert node-down@bad"))
            {
                clear_at = Some(k);
            }
            settle(&s, "bad");
            assert_eq!(count(&counts, "bad"), before + want, "第 {k} 秒");
        }
        assert_eq!(
            count(&counts, "bad"),
            5,
            "退避中不重拉;r 拉了第 4 次;第 11 秒排期又拉一次"
        );
        assert_eq!(
            fire_at,
            Some(3),
            "连续 3 拍失联即触发(node-down 豁免迟滞,阈值只由 node_down_rounds 把关)"
        );
        assert_eq!(clear_at, Some(10), "成功后 1 拍解除(同豁免)");
        let g = shared.lock().unwrap();
        assert!(g.samples.get("bad").is_some_and(|x| x.error.is_none()));
        assert_eq!(g.round, 11);
    }

    #[test]
    fn pause_freezes_polling_and_ticking_resume_polls_at_once() {
        let Rig {
            mut s,
            shared,
            counts,
            gate: _,
            healed: _,
        } = rig(&["n"], Vec::new());
        let (base, sec) = (Instant::now(), Duration::from_secs(1));
        s.step(base, &shared);
        settle(&s, "n");
        s.step(base + sec, &shared);
        assert_eq!(shared.lock().unwrap().round, 1);

        s.ctl.pause.store(true, Ordering::Relaxed);
        s.step(base + 2 * sec, &shared);
        s.step(base + 5 * sec, &shared);
        assert_eq!(count(&counts, "n"), 1, "暂停期间不拉");
        assert_eq!(shared.lock().unwrap().round, 1, "暂停期间走线冻结");

        s.ctl.pause.store(false, Ordering::Relaxed);
        s.step(base + 6 * sec, &shared);
        settle(&s, "n");
        assert_eq!(count(&counts, "n"), 2, "恢复后立刻拉一次");
        s.step(base + 7 * sec, &shared);
        assert_eq!(shared.lock().unwrap().round, 2, "节拍从恢复那一刻重新排");
    }

    #[test]
    fn interval_changes_take_effect_at_the_next_tick() {
        let Rig {
            mut s,
            shared,
            counts: _,
            gate: _,
            healed: _,
        } = rig(&["n"], Vec::new());
        let (base, sec) = (Instant::now(), Duration::from_secs(1));
        s.step(base, &shared);
        settle(&s, "n");
        s.step(base + sec, &shared);
        s.step(base + 2 * sec, &shared);
        assert_eq!(shared.lock().unwrap().round, 2);
        // 调长到 3 秒:已排的下一拍(第 3 秒)照常,之后每 3 秒
        s.ctl.interval.store(3, Ordering::Relaxed);
        s.step(base + 3 * sec, &shared);
        assert_eq!(shared.lock().unwrap().round, 3);
        s.step(base + 4 * sec, &shared);
        assert_eq!(shared.lock().unwrap().round, 3, "3 秒的节拍");
        // 调回 1 秒:下一拍提前到 1 秒内,不用等满原来排到第 6 秒的那一拍
        s.ctl.interval.store(1, Ordering::Relaxed);
        s.step(base + 4 * sec + sec / 2, &shared);
        assert_eq!(shared.lock().unwrap().round, 3);
        s.step(base + 5 * sec + sec / 2, &shared);
        assert_eq!(shared.lock().unwrap().round, 4);
    }

    #[test]
    fn stop_drops_in_flight_results() {
        let nodes = vec![crate::fleet::cfg::NodeCfg::ssh("n")];
        let shared = Mutex::new(FleetShared::new(&nodes, Vec::new()));
        // 与真拉取同语义:阻塞到 stop 置位,然后交回一个被截断的失败样本
        let fetch: FetchFn = Arc::new(|n, stop| {
            while !stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                std::thread::sleep(Duration::from_millis(2));
            }
            NodeRound {
                sample: model::failed(&n.target, "cut short".into()),
                raw: None,
            }
        });
        let mut s = Sched::with_start(
            nodes,
            PollerCtl::default(),
            Vec::new(),
            false,
            fetch,
            Instant::now(),
        );
        let base = Instant::now();
        s.step(base, &shared); // 在飞
        s.ctl.stop.store(true, Ordering::Relaxed);
        assert!(s.step(base + Duration::from_secs(1), &shared).stopped);
        s.drain();
        let g = shared.lock().unwrap();
        assert!(
            g.samples.is_empty(),
            "被 stop 截断的失败样本不入库(会伪造 node-down 连击)"
        );
        assert_eq!(g.round, 0);
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let (i, s) = (Duration::from_secs(2), Duration::from_secs);
        assert_eq!(
            [backoff(1, i), backoff(2, i), backoff(3, i), backoff(4, i)],
            [s(2), s(4), s(8), s(16)]
        );
        assert_eq!(backoff(5, i), s(30), "封顶 30 秒");
        assert_eq!(backoff(60, i), s(30), "失败次数再大也不溢出");
        let long = Duration::from_secs(60);
        assert_eq!(backoff(9, long), s(60), "间隔本身比上限长:就按间隔");
    }

    #[test]
    fn run_ticks_on_the_interval_and_stops_promptly() {
        let Rig {
            s,
            shared,
            counts,
            gate: _,
            healed: _,
        } = rig(&["n"], Vec::new());
        let stop = Arc::clone(&s.ctl.stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1600));
            stop.store(true, Ordering::Relaxed);
        });
        let mut ticks = 0usize;
        let t0 = Instant::now();
        s.run(&shared, |_| ticks += 1);
        assert!(
            (1..=2).contains(&ticks),
            "1.6 秒、间隔 1 秒:恰好 1 拍(机器卡顿可能多算),实得 {ticks}"
        );
        assert!(t0.elapsed() < Duration::from_secs(4), "stop 后立刻返回");
        assert!(count(&counts, "n") >= 1);
    }
}
