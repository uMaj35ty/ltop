//! fleet 告警引擎(纯函数,零 IO):规则解析、迟滞评估、通知决策。
//!
//! 设计要点:
//! - **规则按节点实例化**:同一条 `alert node rx > 50M` 对每个节点有
//!   独立状态,状态键 = `{规则原文}@{target}`;
//! - **迟滞用轮次不用秒**:连续 `hysteresis` 轮成立才触发(默认 2),
//!   回落也连续 `hysteresis` 轮才解除——防单轮抖动,且与 poll 模型同构
//!   可测;两类豁免:new-device(瞬时事件,看见即触发)与 node-down
//!   (节点已失联,不存在抖动;阈值由 node_down_rounds 独立把关,默认 3);
//! - **触发/重提/解除三事件**:触发立即通知,持续期间每 `cooldown_s`
//!   重提一次(默认 10min),回落发解除通知;
//! - **每小时上限**:全局滚动窗口,默认 20 条,Fire/ReFire/Clear 共享
//!   ——告警风暴时宁可漏报也不轰炸系统通知中心(预算耗尽只压通知,
//!   引擎状态照常推进,TUI 显示不受影响)。

use std::collections::HashMap;

/// 一条告警规则(fleet.conf 的 `alert ...` 行)
#[derive(Clone, Debug, PartialEq)]
pub enum AlertRule {
    /// 节点总收包速率红线(B/s)
    NodeRx(f64),
    /// 节点总发包速率红线(B/s)
    NodeTx(f64),
    /// 按名字子串匹配(大小写不敏感)的进程网络速率红线
    ProcNet(String, f64),
    /// 出现到指定 IP 的连接(remote 含该地址)
    ConnIp(String),
    /// LAN 出现基线之外的新邻居
    NewDevice,
    /// 节点连续多轮拉取失败
    NodeDown,
}

impl AlertRule {
    /// 规则原文(fleet.conf 行等价形式,作状态键与展示)
    pub fn source(&self) -> String {
        match self {
            AlertRule::NodeRx(v) => format!("alert node rx > {}", rate_str(*v)),
            AlertRule::NodeTx(v) => format!("alert node tx > {}", rate_str(*v)),
            AlertRule::ProcNet(n, v) => format!("alert proc {n} net > {}", rate_str(*v)),
            AlertRule::ConnIp(ip) => format!("alert conn ip {ip}"),
            AlertRule::NewDevice => "alert new-device".to_string(),
            AlertRule::NodeDown => "alert node-down".to_string(),
        }
    }
}

/// 带宽字面量 → B/s:支持 50 / 50K / 50M / 50G / 50T / 50KiB…
/// (K/M/G/T 十进制与 Ki/Mi 二进制都收,大小写不敏感,B 后缀可选)
pub fn parse_rate(s: &str) -> Option<f64> {
    let t = s.trim().to_ascii_uppercase();
    let t = t.strip_suffix('B').unwrap_or(&t);
    let t = t.trim_end();
    let (num, mult) = if let Some(p) = t.find("KI") {
        (&t[..p], 1024.0)
    } else if let Some(p) = t.find("MI") {
        (&t[..p], 1024.0 * 1024.0)
    } else if let Some(p) = t.find("GI") {
        (&t[..p], 1024.0 * 1024.0 * 1024.0)
    } else {
        let c = t.chars().last()?;
        let m = match c {
            '0'..='9' | '.' => 1.0,
            'K' => 1_000.0,
            'M' => 1_000_000.0,
            'G' => 1_000_000_000.0,
            'T' => 1_000_000_000_000.0,
            _ => return None,
        };
        (&t[..t.len() - if m == 1.0 { 0 } else { 1 }], m)
    };
    // 阈值必须为正:0 或负数 = 永远成立的规则,静默进引擎只会制造一条
    // 天天响的告警。拒绝后整行落 bad_alerts,启动时有警告
    num.trim()
        .parse::<f64>()
        .ok()
        .map(|v| v * mult)
        .filter(|v| *v > 0.0)
}

/// 阈值的规范展示(自动挑单位,整数商不带小数;规则原文回写用)
pub fn rate_str(v: f64) -> String {
    const U: [(&str, f64); 4] = [("T", 1e12), ("G", 1e9), ("M", 1e6), ("K", 1e3)];
    for (s, m) in U {
        if v >= m {
            let x = v / m;
            // 手写 config 塞得进 1e300 这种值:x.round() as i64 会饱和成
            // i64::MAX,规则回显变成 "9223372036854775807T"。超出 i64
            // 精度范围的按浮点原样回显
            if x < 9.0e15 && (x - x.round()).abs() < 1e-9 {
                return format!("{}{}", x.round() as i64, s);
            }
            return format!("{x}{s}");
        }
    }
    if v < 9.0e15 && (v - v.round()).abs() < 1e-9 {
        return format!("{}", v.round() as i64);
    }
    format!("{v}")
}

/// fleet.conf 的 `alert ...` 行 → 规则;语法不认识返回 None(cfg 侧
/// 会把原行保留在 extra 并启动警告)
pub fn parse_alert_line(line: &str) -> Option<AlertRule> {
    let t = line.trim();
    let rest = t.strip_prefix("alert")?.trim();
    let mut it = rest.split_whitespace();
    let head = it.next()?;
    match head {
        "node" => {
            let metric = it.next()?;
            let dir = it.next()?;
            if dir != ">" {
                return None;
            }
            let v = parse_rate(threshold_of(rest))?;
            match metric {
                "rx" => Some(AlertRule::NodeRx(v)),
                "tx" => Some(AlertRule::NodeTx(v)),
                _ => None,
            }
        }
        "proc" => {
            let name = it.next()?;
            if name.contains('@') {
                // 名字里的 @ 会撞坏 "规则@节点" 状态键(见 ui::split_key)
                return None;
            }
            let metric = it.next()?;
            let dir = it.next()?;
            if dir != ">" || metric != "net" {
                return None;
            }
            let v = parse_rate(threshold_of(rest))?;
            Some(AlertRule::ProcNet(name.to_string(), v))
        }
        "conn" => {
            if it.next()? != "ip" {
                return None;
            }
            let ip = it.next()?;
            // ip 里的 @ 会撞坏 "规则@节点" 状态键(见 ui::split_key),
            // 与 proc 名字的同一道闸
            if ip.contains('@') {
                return None;
            }
            Some(AlertRule::ConnIp(ip.to_string()))
        }
        "new-device" => Some(AlertRule::NewDevice),
        "node-down" => Some(AlertRule::NodeDown),
        _ => None,
    }
}

/// `>` 之后的阈值余文,原样交给 parse_rate(它自带 trim 与单位解析)。
/// 早期实现按空白取词:`alert node rx > 500 KiB/s` 的阈值被截成
/// `500`(= 500 B/s),单位静默丢弃,告警错拍 512× 才响。行尾 ` #` 注释
/// 与 cfg 的值内联注释同款约定,剥掉后再解析
fn threshold_of(rest: &str) -> &str {
    let after = match rest.split_once('>') {
        Some((_, a)) => a,
        None => return "",
    };
    let plain = match after.find(" #") {
        Some(i) => &after[..i],
        None => after,
    };
    plain.trim()
}

/// 一次评估喂进来的每节点数据
pub struct NodeEval<'a> {
    pub target: &'a str,
    /// None = 该节点尚无成功样本(不计入速率类规则)
    pub sample: Option<&'a crate::fleet::model::NodeSample>,
    /// 最近成功快照(proc/conn/new-device 规则用)
    pub snap: Option<&'a crate::snapshot::Snapshot>,
    /// 连续失败轮数(node-down 规则用;成功轮归零)
    pub miss: u32,
}

/// 本轮有没有"新鲜"快照:快照规则的守门员。fleet 在拉取失败时保留
/// 上一次成功的快照,直接拿它评估会让 proc/conn 告警挂在过期事实上
/// (失联期间每冷却期重提、永不解除,实测复现)——失联轮一律 NoData
fn fresh_snap<'a>(n: &NodeEval<'a>) -> Option<&'a crate::snapshot::Snapshot> {
    if n.sample.map(|s| s.error.is_some()).unwrap_or(true) {
        None
    } else {
        n.snap
    }
}

/// 引擎事件(评估产出;发送由调用方做)
#[derive(Clone, Debug, PartialEq)]
pub enum AlertEvent {
    /// 首次触发(立即通知)
    Fire(String, String),
    /// 持续期间冷却到期重提
    ReFire(String, String),
    /// 回落解除;Some(附录) = 段里有检测到但没来得及通告的设备,解除时
    /// 一并交代(new-device 专用)
    Clear(String, Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// 本轮规则条件成立?
    Hold(bool),
    /// 无数据(节点还没成功样本/快照),不计 hit 也不计 miss
    NoData,
}

#[derive(Clone)]
struct RuleState {
    /// 连续成立/不成立轮数(迟滞计数)
    hits: u32,
    misses: u32,
    /// Some(ts) = 已激活(迟滞跨过)
    active_since: Option<u64>,
    last_sent: Option<u64>,
    /// 最新一次"成立拍"的现状话术(rx 318KiB > 100K / 4 拍失联 / 新设备
    /// 列表):激活期间每拍刷新,失联冻结期保留旧值——详情弹窗与行内
    /// 富化读它,而不是只在通知里出现一次就丢
    last_message: String,
    /// 持续激活期间的重提次数:冷却逐次翻倍(封顶 16×),把小时预算
    /// 让给新告警——否则常离线节点的 node-down 每 10min 一提,一小
    /// 时就把 20 条预算吃光,新告警的通知被静默丢弃(实测复现)
    refires: u32,
    /// 最近一次解除的时刻:再激活时,距它不足一个基础冷却 = 抖动,
    /// 沿用上一段的 last_sent/refires 让退避继续管着(每 4 拍一个
    /// Fire+Clear 循环会把预算吃穿);够久 = 真新的一段,从零开始
    cleared_at: Option<u64>,
    /// 本激活段是否真的发过通知(Fire/ReFire):解除通知只跟着它走
    /// ——响过的段必须有收尾,没响过的段(预算压掉了 Fire)不发孤立
    /// 的"已解除"
    notified: bool,
    /// NewDevice 上次实际通告过的设备集(逗号连 id):settle 门按规则
    /// 压抖动,但设备是按台算的事件——同一台来回出没要压,另一台新
    /// 设备是不同的事件,不得被上一台的抖动窗口吞掉(基线见即入,
    /// 吞了就永远没人知道)。实际语义 = 发送时更新为"这次真通告出去
    /// 的集"(含段中补报的),由于基线去重保证两集不相交,激活时的
    /// device_changed 比较实际上恒为真——留着是表达意图的防御分支
    last_devices: Option<String>,
    /// 本段已见但还没通告出去的设备 id(fresh 在冷却拍被压掉时收进来):
    /// 下一次真发通知(Fire/ReFire)合并进话术,解除时进附录——不许
    /// "检测到了但永远没人知道"
    pending_devices: Vec<String>,
    /// Some(附录) = 本段响过但解除通知被小时预算吞掉,欠一条收尾:
    /// 预算一空出来就补发(Fire 有 due 重试,Clear 不补就永远丢了,
    /// 用户收到火警推送却永远等不到解除推送)
    pending_clear: Option<String>,
}

/// 告警引擎:规则集 + 每状态键的状态
/// 基线预热拍数:新入表节点的前几份快照只建基线不报 new-device
const BASELINE_WARMUP: u32 = 3;
/// 每节点 LAN 基线的设备数硬顶:known 只增不删(设备离开 LAN 后
/// 永留,没有 TTL),MAC 随机化/公共 Wi-Fi 场景会无界膨胀。满表后新
/// 设备不再入基线也不再报——容量优先,64 节点 × 4096 条 ≈ 十几 MB 封顶
const MAX_KNOWN_DEVICES: usize = 4096;
/// 重提冷却的基数(逐次翻倍封顶 16×):引擎字段与详情弹窗展示共用
/// 一个出处,改一处不漂移
pub const COOLDOWN_BASE_S: u64 = 600;

pub struct AlertEngine {
    pub rules: Vec<AlertRule>,
    states: HashMap<String, RuleState>,
    /// LAN 基线:target → 已见设备标识集(首轮全部入基线,不告警)
    known: HashMap<String, std::collections::HashSet<String>>,
    /// 每节点已见快照数(NewDevice 基线预热用)
    baseline_rounds: HashMap<String, u32>,
    pub hysteresis: u32,
    pub cooldown_s: u64,
    pub node_down_rounds: u32,
    pub max_per_hour: u32,
    sent_win: std::collections::VecDeque<u64>,
    zh: bool,
}

impl AlertEngine {
    pub fn new(rules: Vec<AlertRule>, zh: bool) -> Self {
        AlertEngine {
            rules,
            states: HashMap::new(),
            known: HashMap::new(),
            hysteresis: 2,
            cooldown_s: COOLDOWN_BASE_S,
            node_down_rounds: 3,
            max_per_hour: 20,
            sent_win: std::collections::VecDeque::new(),
            baseline_rounds: HashMap::new(),
            zh,
        }
    }

    /// 规则对单节点的本轮判定(纯函数)
    fn verdict(rule: &AlertRule, n: &NodeEval) -> Verdict {
        match rule {
            // 速率类与 proc/conn 同一口径:错误样本携带的 0.0 不是测量
            // (节点明明超阈值,失联两拍却被"解除")——按 NoData 冻结,
            // 失联本身由 node-down 报告
            AlertRule::NodeRx(v) => match n.sample {
                Some(s) if s.error.is_none() => Verdict::Hold(s.rx > *v),
                _ => Verdict::NoData,
            },
            AlertRule::NodeTx(v) => match n.sample {
                Some(s) if s.error.is_none() => Verdict::Hold(s.tx > *v),
                _ => Verdict::NoData,
            },
            AlertRule::ProcNet(name, v) => match fresh_snap(n) {
                Some(s) => {
                    let hit = s
                        .procs
                        .iter()
                        .filter(|p| p.name.to_lowercase().contains(&name.to_lowercase()))
                        .map(|p| p.net_bps_recv + p.net_bps_sent)
                        .sum::<f64>()
                        > *v;
                    Verdict::Hold(hit)
                }
                None => Verdict::NoData,
            },
            AlertRule::ConnIp(ip) => match fresh_snap(n) {
                // 连接扫描降级(节点自报 conn_degraded)时「没有匹配连接」
                // 是采集坏了不是真相:按 NoData 冻结——对着不完整数据解除
                // 或触发都是在说谎;恢复后的新鲜数据照常推进迟滞
                Some(_) if n.sample.is_some_and(|x| x.degraded.is_some()) => Verdict::NoData,
                // remote 是 "ip:port":按 host 部分精确相等。子串匹配
                // 会误伤(192.168.1.1 命中 .10/.100);IPv6 的 remote
                // 形如 "::1:443",rsplit_once 同样取准 host 部分
                Some(s) => Verdict::Hold(s.conns.iter().any(|c| {
                    c.remote
                        .rsplit_once(':')
                        .map(|(h, _)| h == ip.as_str())
                        .unwrap_or(false)
                })),
                None => Verdict::NoData,
            },
            AlertRule::NewDevice | AlertRule::NodeDown => {
                // 占位:NewDevice 走引擎基线逻辑,NodeDown 在 evaluate 里
                // 按 node_down_rounds 拦截——不能在这里硬编码拍数(--once
                // 把 node_down_rounds 降到 1,硬编码 3 是分叉的潜伏陷阱)。
                // 两个分支都到不了这里
                let _ = n;
                Verdict::Hold(false)
            }
        }
    }

    /// 邻居身份标识:mac 优先,缺(macOS 脱敏)回落 ip+iface
    fn dev_id(nb: &crate::snapshot::NeighborSnapshot) -> String {
        match &nb.mac {
            Some(m) if !m.is_empty() => format!("m:{m}"),
            _ => format!("i:{}@{}", nb.ip, nb.iface),
        }
    }

    /// 一轮评估:返回要发的事件;自身推进状态。`now` 秒。
    pub fn evaluate(&mut self, nodes: &[NodeEval], now: u64) -> Vec<AlertEvent> {
        // 滚动窗口裁剪
        while let Some(&t) = self.sent_win.front() {
            if now.saturating_sub(t) >= 3600 {
                self.sent_win.pop_front();
            } else {
                break;
            }
        }
        let mut events = Vec::new();
        for rule in &self.rules {
            for n in nodes {
                let key = format!("{}@{}", rule.source(), n.target);
                // new-device 特例:基线增量判定
                let mut fresh_ids: Vec<String> = Vec::new();
                let v = if matches!(rule, AlertRule::NewDevice) {
                    // 与 proc/conn 规则同一守门员:失联轮拿旧快照充数,会把
                    // 活跃的 new-device 错误解除
                    match fresh_snap(n) {
                        Some(s) => {
                            // 基线预热:节点刚入表/刚重启时 ARP 表往往只有
                            // 网关一台,后续邻居陆续浮现——前几份快照只入
                            // 基线不告警,否则"老设备"逐个误报 new-device
                            let rounds = self
                                .baseline_rounds
                                .entry(n.target.to_string())
                                .or_insert(0);
                            *rounds += 1;
                            let warming = *rounds <= BASELINE_WARMUP;
                            let entry = self.known.entry(n.target.to_string()).or_default();
                            let mut fresh = 0;
                            for nb in &s.lan.neighbours {
                                let id = Self::dev_id(nb);
                                if !entry.contains(&id) {
                                    // 基线封顶:满表后的新设备跳过(不入表、
                                    // 不报),表本身永不淘汰
                                    if entry.len() >= MAX_KNOWN_DEVICES {
                                        continue;
                                    }
                                    entry.insert(id.clone());
                                    if !warming {
                                        fresh_ids.push(id);
                                    }
                                    fresh += 1;
                                }
                            }
                            Verdict::Hold(!warming && fresh > 0)
                        }
                        None => Verdict::NoData,
                    }
                } else if matches!(rule, AlertRule::NodeDown) {
                    Verdict::Hold(n.miss >= self.node_down_rounds)
                } else {
                    Self::verdict(rule, n)
                };
                let holding = matches!(v, Verdict::Hold(true));
                // tail 在 states 借用前算好(只对成立的拍有信息量);
                // new-device 重提拍 fresh_ids 为空,回落本段上次通告的
                // 设备集(存在 states 里,先取出来)
                let last_devices = self.states.get(&key).and_then(|s| s.last_devices.clone());
                let tail = self.state_tail(rule, n, &fresh_ids, last_devices.as_deref());
                let st = self.states.entry(key.clone()).or_insert(RuleState {
                    hits: 0,
                    misses: 0,
                    active_since: None,
                    last_sent: None,
                    refires: 0,
                    cleared_at: None,
                    notified: false,
                    last_devices: None,
                    last_message: String::new(),
                    pending_devices: Vec::new(),
                    pending_clear: None,
                });
                // 上段响过但解除被预算吞掉:预算一空就补发收尾(欠账不
                // 过夜,下一拍就清)
                if let Some(extra) = st.pending_clear.take() {
                    if (self.sent_win.len() as u32) < self.max_per_hour {
                        let extra = if extra.is_empty() { None } else { Some(extra) };
                        self.sent_win.push_back(now);
                        events.push(AlertEvent::Clear(key.clone(), extra));
                    } else {
                        st.pending_clear = Some(extra);
                    }
                }
                match v {
                    // 无数据整段冻结:不推进迟滞、不发事件——对着旧
                    // 数据解除或重提都是在说谎,等新鲜数据回来再继续
                    Verdict::NoData => continue,
                    Verdict::Hold(true) => {
                        st.hits += 1;
                        st.misses = 0;
                    }
                    Verdict::Hold(false) => {
                        st.misses += 1;
                        st.hits = 0;
                    }
                }
                // 迟滞触发。两类豁免:new-device 是瞬时事件(看见即触发,
                // 下轮不再出现即解除——用迟滞会把一次性事件吃掉);
                // node-down 的节点已经失联,不存在"抖动"可言,迟滞纯粹
                // 把通知再拖几拍——阈值本身由 node_down_rounds 把关
                let hyst = if matches!(rule, AlertRule::NewDevice | AlertRule::NodeDown) {
                    1
                } else {
                    self.hysteresis.max(1)
                };
                if st.active_since.is_none() && st.hits >= hyst {
                    st.active_since = Some(now);
                    // settle 判定:距上次解除不足一个基础冷却 = 抖动,
                    // 沿用上一段的 last_sent/refires,让退避继续管着。
                    // NewDevice 是按台算的事件:设备集与上次通告不同 =
                    // 另一台新设备,不得被上一台的抖动窗口吞掉(基线见
                    // 即入,吞了就永远没人知道)
                    let settled = st
                        .cleared_at
                        .is_none_or(|t| now.saturating_sub(t) >= self.cooldown_s);
                    let sig = fresh_ids.join(",");
                    let device_changed = matches!(rule, AlertRule::NewDevice)
                        && st.last_devices.as_deref() != Some(&sig);
                    if settled || device_changed {
                        st.last_sent = None;
                        st.refires = 0;
                        if matches!(rule, AlertRule::NewDevice) {
                            st.last_devices = Some(sig);
                        }
                    }
                    // 新段从"还没响过"开始:解除通知跟着本段是否真的发过
                    // Fire/ReFire 走(notified),不跟激活时的 settle 判定——
                    // 预算风暴里 Fire 被压掉的段不该有"已解除",ReFire 发
                    // 出去的段不能永远没有收尾
                    st.notified = false;
                }
                // 激活期间每个"成立拍"都刷新现状话术:详情弹窗/行内富化
                // 显示的是当前测量,不是上次通知时刻的旧值;失联冻结期
                // (NoData)不进这个分支,旧话术保留
                if st.active_since.is_some() && holding {
                    st.last_message = tail;
                }
                // 迟滞解除。解除通知跟着本段是否真的响过走(notified):
                // 抖动段的两侧都静默,悬在阈值上的规则两侧都花不掉共享
                // 预算;真正响过(发了 Fire/ReFire)的段必有收尾。状态
                // 照常复位,TUI 不受影响
                if st.active_since.is_some() && st.misses >= hyst {
                    st.active_since = None;
                    st.cleared_at = Some(now);
                    // 收尾附录:段里有检测到但没来得及通告的设备,解除时
                    // 一并交代
                    let appendix =
                        if matches!(rule, AlertRule::NewDevice) && !st.pending_devices.is_empty() {
                            Some(Self::device_appendix(&st.pending_devices))
                        } else {
                            None
                        };
                    if st.notified {
                        if (self.sent_win.len() as u32) < self.max_per_hour {
                            self.sent_win.push_back(now);
                            events.push(AlertEvent::Clear(key.clone(), appendix));
                        } else {
                            // 预算满:登记欠账,预算一空就补——响过的段
                            // 不许没有收尾。已知窗口:补发只发生在本键的
                            // 下一拍;--once(单轮)与 SIGTERM 退出前的
                            // 最后一拍登记的欠账随进程消失(一次性运行
                            // 没有下一拍,退出是用户主动停引擎)
                            st.pending_clear = Some(appendix.unwrap_or_default());
                        }
                    }
                    st.pending_devices.clear();
                    continue;
                }
                // 发送决策:激活中 + 本轮仍成立 + (未发过 | 退避冷却
                // 到期) + 小时上限。重提的话术是"仍在超阈值",回落中
                // (迟滞未解除但本轮不成立)不说这句话;冷却随重提次数
                // 指数翻倍(封顶 16×):持续告警自动让路,新告警的 Fire
                // 才有机会进预算窗口。
                // 先取出判定所需字段结束 st 借用,再调 self.describe
                let (since, last_sent, can_send) = {
                    let Some(since) = st.active_since else {
                        continue;
                    };
                    let due = match st.last_sent {
                        None => true,
                        Some(t) => now.saturating_sub(t) >= self.cooldown_s << st.refires.min(4),
                    };
                    let cap = (self.sent_win.len() as u32) < self.max_per_hour;
                    (
                        since,
                        st.last_sent,
                        due && cap && matches!(v, Verdict::Hold(true)),
                    )
                };
                if can_send {
                    // 合并本拍 fresh 与此前被冷却压掉的段中设备:检测到了
                    // 就要有人说出名字
                    let mut merged: Vec<String> = {
                        let s = self.states.get(&key).expect("state exists");
                        let mut m = s.pending_devices.clone();
                        for id in &fresh_ids {
                            if !m.contains(id) {
                                m.push(id.clone());
                            }
                        }
                        m
                    };
                    if merged.is_empty() {
                        // 防御性回退(现状不可达):回落本段上次通告的设备集
                        if let Some(ld) = self.states.get(&key).and_then(|s| s.last_devices.clone())
                        {
                            merged = ld
                                .split(',')
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .collect();
                        }
                    }
                    let msg = self.describe(rule, n, since, &merged, last_devices.as_deref());
                    let ev = if last_sent.is_none() {
                        AlertEvent::Fire(key.clone(), msg)
                    } else {
                        AlertEvent::ReFire(key.clone(), msg)
                    };
                    let st = self.states.get_mut(&key).expect("state exists");
                    st.last_sent = Some(now);
                    if last_sent.is_some() {
                        st.refires += 1;
                    }
                    // 这一段真的响过了:解除通知跟着通知走,不看激活时的
                    // settle 判定——预算风暴里被压掉 Fire 的段不该有
                    // "已解除",ReFire 发出去的段(哪怕从抖动段续过来)
                    // 不能永远没有收尾
                    st.notified = true;
                    if matches!(rule, AlertRule::NewDevice) {
                        if !merged.is_empty() {
                            st.last_devices = Some(merged.join(","));
                        }
                        st.pending_devices.clear();
                    }
                    self.sent_win.push_back(now);
                    events.push(ev);
                } else if matches!(rule, AlertRule::NewDevice) && holding && !fresh_ids.is_empty() {
                    // 被冷却/预算压掉的成立拍:设备先进 pending,下次真发
                    // 通知时合并说出,解除时进附录
                    let st = self.states.get_mut(&key).expect("state exists");
                    for id in &fresh_ids {
                        if !st.pending_devices.contains(id) {
                            st.pending_devices.push(id.clone());
                        }
                    }
                }
            }
        }
        events
    }

    /// 事件话术(双语,已 sanitize——数据源是远端/LAN 字符串)。
    /// `fresh_ids` = new-device 本轮新见设备的标识("m:mac"/"i:ip@iface"),
    /// 只在通知里报出设备,不然用户收到告警也不知道是谁
    /// 现状话术(不含规则短语与节点名):激活期间每拍刷新到
    /// RuleState.last_message,详情弹窗/行内富化/通知共用一套口径
    fn state_tail(
        &self,
        rule: &AlertRule,
        n: &NodeEval,
        fresh_ids: &[String],
        st_last_devices: Option<&str>,
    ) -> String {
        let zh = self.zh;
        match rule {
            AlertRule::NodeRx(_) | AlertRule::NodeTx(_) => {
                let (kind, v) = match rule {
                    AlertRule::NodeRx(_) => ("rx", n.sample.map(|s| s.rx).unwrap_or(0.0)),
                    _ => ("tx", n.sample.map(|s| s.tx).unwrap_or(0.0)),
                };
                let thr = match rule {
                    AlertRule::NodeRx(v) | AlertRule::NodeTx(v) => *v,
                    _ => 0.0,
                };
                crate::pick_s(
                    zh,
                    &format!("{kind} {} > {}", crate::fmt_human(v), rate_str(thr)),
                    &format!("{kind} {} > {}", crate::fmt_human(v), rate_str(thr)),
                )
            }
            AlertRule::ProcNet(name, v) => format!("{name} > {}", rate_str(*v)),
            AlertRule::ConnIp(ip) => ip.clone(),
            AlertRule::NewDevice => {
                // id = "m:<mac>" | "i:<ip>@<iface>":剥掉前缀再展示。
                // 防御性回退:Hold(true) 对 new-device 意味着本拍确有新
                // 设备,fresh_ids 理应非空;这里兜住未来判定改动后
                // fresh_ids 为空的形状,报出本段上次通告过的设备集
                let ids: Vec<String> = if fresh_ids.is_empty() {
                    st_last_devices
                        .unwrap_or_default()
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                } else {
                    fresh_ids.to_vec()
                };
                let names: Vec<String> = ids
                    .iter()
                    .map(|id| {
                        let s = crate::sanitize_text(id);
                        if (s.starts_with("m:") || s.starts_with("i:")) && s.len() > 2 {
                            s[2..].to_string()
                        } else {
                            s
                        }
                    })
                    .collect();
                let mut shown: Vec<String> = names.iter().take(3).cloned().collect();
                if names.len() > 3 {
                    shown.push(format!("+{}", names.len() - 3));
                }
                shown.join(", ")
            }
            AlertRule::NodeDown => crate::pick_s(
                zh,
                &format!("down {} beats", n.miss),
                &format!("{} 拍失联", n.miss),
            ),
        }
    }

    /// 设备 id 列表 → 展示名(剥 m:/i: 前缀,超过 5 台折算 +N;已
    /// sanitize)。解除通知的附录用
    fn device_appendix(ids: &[String]) -> String {
        let names: Vec<String> = ids
            .iter()
            .map(|id| {
                let s = crate::sanitize_text(id);
                if (s.starts_with("m:") || s.starts_with("i:")) && s.len() > 2 {
                    s[2..].to_string()
                } else {
                    s
                }
            })
            .collect();
        let mut shown: Vec<String> = names.iter().take(5).cloned().collect();
        if names.len() > 5 {
            shown.push(format!("+{}", names.len() - 5));
        }
        shown.join(", ")
    }

    fn describe(
        &self,
        rule: &AlertRule,
        n: &NodeEval,
        _since: u64,
        fresh_ids: &[String],
        last_devices: Option<&str>,
    ) -> String {
        let node = crate::sanitize_text(n.target);
        let zh = self.zh;
        let head = match rule {
            AlertRule::NodeRx(_) => (crate::pick_s(zh, "rx over threshold", "收包超阈值"),),
            AlertRule::NodeTx(_) => (crate::pick_s(zh, "tx over threshold", "发包超阈值"),),
            AlertRule::ProcNet(_, _) => {
                (crate::pick_s(zh, "process network burst", "进程流量超阈值"),)
            }
            AlertRule::ConnIp(_) => (crate::pick_s(
                zh,
                "connection to watched IP",
                "出现到关注 IP 的连接",
            ),),
            AlertRule::NewDevice => (crate::pick_s(zh, "new LAN device", "LAN 出现新设备"),),
            AlertRule::NodeDown => (crate::pick_s(zh, "node unreachable", "节点持续失联"),),
        }
        .0;
        let tail = self.state_tail(rule, n, fresh_ids, last_devices);
        let prefix = crate::pick_s(zh, "fleet", "fleet");
        if tail.is_empty() {
            format!("{prefix}: {head} — {node}")
        } else {
            format!("{prefix}: {head} — {node} ({tail})")
        }
    }

    /// 当前活跃告警(UI/CLI 展示与详情弹窗用):键/规则/节点/现状话术/
    /// 触发时刻/重提档位,按 (节点, 规则) 排序
    pub fn active(&self) -> Vec<AlertActive> {
        let mut v: Vec<AlertActive> = self
            .states
            .iter()
            .filter(|(_, s)| s.active_since.is_some())
            .map(|(k, s)| {
                let (rule, target) = crate::fleet::ui::split_key(k);
                AlertActive {
                    key: k.clone(),
                    rule,
                    target,
                    message: s.last_message.clone(),
                    since: s.active_since.unwrap_or(0),
                    refires: s.refires,
                    last_sent: s.last_sent,
                }
            })
            .collect();
        v.sort_by(|a, b| a.target.cmp(&b.target).then_with(|| a.rule.cmp(&b.rule)));
        v
    }
}

/// 一条活跃告警的完整状态(详情弹窗与行内富化的数据源)
#[derive(Clone, Debug, PartialEq)]
pub struct AlertActive {
    pub key: String,
    pub rule: String,
    pub target: String,
    /// 最新现状话术(rx 318KiB > 100K / 4 拍失联 / 新设备列表)
    pub message: String,
    /// 触发时刻(unix 秒)
    pub since: u64,
    /// 激活期间的重提次数(冷却 = 600s << min(refires, 4))
    pub refires: u32,
    pub last_sent: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::model::{self, NodeSample};
    use crate::snapshot::Snapshot;

    fn sample(rx: f64, tx: f64) -> NodeSample {
        let mut s = model::fixture::snap("host", rx, tx);
        if let Some(p) = s.procs.first_mut() {
            p.net_bps_recv = rx;
            p.net_bps_sent = 0.0;
        }
        model::aggregate("t", &s, 1)
    }

    #[test]
    fn parses_rate_literals() {
        assert_eq!(parse_rate("50"), Some(50.0));
        assert_eq!(parse_rate("50M"), Some(50_000_000.0));
        assert_eq!(parse_rate("2MiB"), Some(2.0 * 1024.0 * 1024.0));
        assert_eq!(parse_rate("1g"), Some(1e9));
        assert_eq!(parse_rate("10 KB"), Some(10_000.0));
        assert_eq!(parse_rate("abc"), None);
        assert_eq!(parse_rate(""), None);
        // 非正阈值一律拒绝:0/负数 = 永远成立的规则
        assert_eq!(parse_rate("0"), None);
        assert_eq!(parse_rate("-5M"), None);
        assert_eq!(rate_str(50_000_000.0), "50M");
        assert_eq!(rate_str(1_000_000.0), "1M");
        assert_eq!(rate_str(1500.0), "1.5K");
        // 1MiB 的规范展示是十进制忠实值(parse→source 往返不丢真值)
        assert_eq!(rate_str(1024.0 * 1024.0), "1.048576M");
    }

    #[test]
    fn parses_all_rule_kinds_and_rejects_garbage() {
        assert_eq!(
            parse_alert_line("alert node rx > 50M"),
            Some(AlertRule::NodeRx(5e7))
        );
        assert_eq!(
            parse_alert_line("alert node tx > 1G"),
            Some(AlertRule::NodeTx(1e9))
        );
        assert_eq!(
            parse_alert_line("alert proc chrome net > 20M"),
            Some(AlertRule::ProcNet("chrome".into(), 2e7))
        );
        assert_eq!(
            parse_alert_line("alert conn ip 203.0.113.7"),
            Some(AlertRule::ConnIp("203.0.113.7".into()))
        );
        assert_eq!(
            parse_alert_line("alert new-device"),
            Some(AlertRule::NewDevice)
        );
        assert_eq!(
            parse_alert_line("alert node-down"),
            Some(AlertRule::NodeDown)
        );
        assert_eq!(parse_alert_line("alert node rx >= 5"), None, "只收 >");
        assert_eq!(parse_alert_line("alert node zz > 5"), None);
        assert_eq!(parse_alert_line("alert wat"), None);
        assert_eq!(parse_alert_line("node rx > 5"), None, "必须有 alert 前缀");
        // 阈值带空格的单位("500 KiB/s"):早期按空白取词把阈值截成
        // "500"(= 500 B/s),单位静默丢弃,告警错拍 512× 才响
        assert_eq!(
            parse_alert_line("alert node rx > 500 KiB/s"),
            Some(AlertRule::NodeRx(500.0 * 1024.0))
        );
        assert_eq!(
            parse_alert_line("alert node tx > 1.5 MiB/s"),
            Some(AlertRule::NodeTx(1.5 * 1024.0 * 1024.0))
        );
        assert!(matches!(
            parse_alert_line("alert proc chrome net > 20 MiB/s"),
            Some(AlertRule::ProcNet(_, _))
        ));
        // source() 回写规范形
        assert_eq!(
            parse_alert_line("alert node rx > 50.0M").unwrap().source(),
            "alert node rx > 50M"
        );
    }

    fn node_eval<'a>(
        target: &'a str,
        s: Option<&'a NodeSample>,
        snap: Option<&'a Snapshot>,
        miss: u32,
    ) -> NodeEval<'a> {
        NodeEval {
            target,
            sample: s,
            snap,
            miss,
        }
    }

    #[test]
    fn hysteresis_requires_consecutive_rounds() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeRx(100.0)], false);
        let s = sample(200.0, 0.0);
        let nodes = [node_eval("a", Some(&s), None, 0)];
        // 1 轮成立:不触发(迟滞 2)
        assert!(eng.evaluate(&nodes, 0).is_empty());
        // 2 轮成立:触发
        let ev = eng.evaluate(&nodes, 5);
        assert!(matches!(ev.first(), Some(AlertEvent::Fire(_, _))));
        // 持续:不重发(冷却未到)
        assert!(eng.evaluate(&nodes, 10).is_empty());
        // 回落 1 轮:未解除
        let s2 = sample(10.0, 0.0);
        let nodes2 = [node_eval("a", Some(&s2), None, 0)];
        assert!(eng.evaluate(&nodes2, 15).is_empty());
        // 回落 2 轮:解除
        let ev = eng.evaluate(&nodes2, 20);
        assert!(matches!(ev.first(), Some(AlertEvent::Clear(_, _))));
    }

    #[test]
    fn cooldown_refires_then_hour_cap() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeTx(100.0)], false);
        eng.cooldown_s = 60;
        let s = sample(0.0, 500.0);
        let nodes = [node_eval("a", Some(&s), None, 0)];
        let _ = eng.evaluate(&nodes, 0); // hit 1
        let _ = eng.evaluate(&nodes, 5); // fire
                                         // 冷却未到:静默
        assert!(eng.evaluate(&nodes, 30).is_empty());
        // 冷却到:重提(首次重提仍是基础冷却)
        assert!(matches!(
            eng.evaluate(&nodes, 70).first(),
            Some(AlertEvent::ReFire(_, _))
        ));
        // 退避:重提后冷却翻倍,基础 60s 内不再发(70+120=190)
        assert!(
            eng.evaluate(&nodes, 100).is_empty(),
            "退避中,不得在 190 前重提"
        );
        // 小时上限:直接把滚动窗口填满,Fire/ReFire 都必须闭嘴
        for i in 0..eng.max_per_hour {
            eng.sent_win.push_back(5000 - i as u64);
        }
        let no = eng.evaluate(&nodes, 200); // 70+120=190 ≤ 200,退避已到期
        assert!(
            no.iter()
                .all(|e| !matches!(e, AlertEvent::Fire(_, _) | AlertEvent::ReFire(_, _))),
            "小时内达上限后不再发送: {no:?}"
        );
    }

    #[test]
    fn node_down_needs_three_misses() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeDown], false);
        let bad = model::failed("a", "timeout".into());
        let n = [node_eval("a", Some(&bad), None, 1)];
        assert!(eng.evaluate(&n, 0).is_empty());
        let n = [node_eval("a", Some(&bad), None, 3)];
        // 连续失败第 3 轮即触发:node-down 豁免迟滞(失联的节点不会抖,
        // 迟滞只是把通知往后拖),阈值由 node_down_rounds 把关
        assert!(matches!(
            eng.evaluate(&n, 2).first(),
            Some(AlertEvent::Fire(_, _))
        ));
    }

    #[test]
    fn flap_reactivation_keeps_backoff_and_budget() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeTx(100.0)], false);
        let hot = sample(0.0, 500.0);
        let cold = sample(10.0, 0.0);
        let hot_n = [node_eval("a", Some(&hot), None, 0)];
        let cold_n = [node_eval("a", Some(&cold), None, 0)];
        // 第一段:激活并 Fire(占 1 个预算位)
        let _ = eng.evaluate(&hot_n, 0);
        assert!(matches!(
            eng.evaluate(&hot_n, 5).first(),
            Some(AlertEvent::Fire(_, _))
        ));
        // 解除
        let _ = eng.evaluate(&cold_n, 10);
        assert!(matches!(
            eng.evaluate(&cold_n, 15).first(),
            Some(AlertEvent::Clear(_, _))
        ));
        // 一个基础冷却内又成立 = 抖动:沿用上一段退避——不再立即通知,
        // 一个预算位都不吃(否则 4 拍一个 Fire+Clear 循环把预算吃穿,
        // 别的规则被静默)
        let _ = eng.evaluate(&hot_n, 20);
        let ev = eng.evaluate(&hot_n, 25);
        assert!(ev.is_empty(), "抖动再激活不得立即通知: {ev:?}");
        assert_eq!(eng.sent_win.len(), 2, "抖动循环不消耗预算");
        // 基础冷却过后:ReFire 语义,退避继续管
        let ev = eng.evaluate(&hot_n, 700);
        assert!(
            matches!(ev.first(), Some(AlertEvent::ReFire(_, _))),
            "{ev:?}"
        );
    }

    #[test]
    fn settled_reactivation_starts_fresh() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeTx(100.0)], false);
        eng.cooldown_s = 60;
        let hot = sample(0.0, 500.0);
        let cold = sample(10.0, 0.0);
        let hot_n = [node_eval("a", Some(&hot), None, 0)];
        let cold_n = [node_eval("a", Some(&cold), None, 0)];
        let _ = eng.evaluate(&hot_n, 0);
        assert!(matches!(
            eng.evaluate(&hot_n, 5).first(),
            Some(AlertEvent::Fire(_, _))
        ));
        let _ = eng.evaluate(&cold_n, 10);
        let _ = eng.evaluate(&cold_n, 15); // 解除
                                           // 超过一个基础冷却后才再成立 = 新的一段事:立即 Fire,不是 ReFire
        let _ = eng.evaluate(&hot_n, 100);
        let ev = eng.evaluate(&hot_n, 105);
        assert!(matches!(ev.first(), Some(AlertEvent::Fire(_, _))), "{ev:?}");
    }

    #[test]
    fn flap_episodes_keep_their_clear_quiet() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeTx(100.0)], false);
        let hot = sample(0.0, 500.0);
        let cold = sample(10.0, 0.0);
        let hot_n = [node_eval("a", Some(&hot), None, 0)];
        let cold_n = [node_eval("a", Some(&cold), None, 0)];
        // 第一段(settled):Fire + Clear 各占一个预算位
        let _ = eng.evaluate(&hot_n, 0);
        assert!(matches!(
            eng.evaluate(&hot_n, 5).first(),
            Some(AlertEvent::Fire(_, _))
        ));
        let _ = eng.evaluate(&cold_n, 10);
        assert!(matches!(
            eng.evaluate(&cold_n, 15).first(),
            Some(AlertEvent::Clear(_, _))
        ));
        // 抖动段:Fire 与 Clear 两侧都静默——预算位停在第一段的两条
        let _ = eng.evaluate(&hot_n, 20);
        let _ = eng.evaluate(&hot_n, 25); // 激活(flap),Fire 被压
        let _ = eng.evaluate(&cold_n, 30);
        assert!(
            eng.evaluate(&cold_n, 35).is_empty(),
            "抖动段的解除不得发通知"
        );
        assert_eq!(eng.sent_win.len(), 2, "预算位停在第一段的两条");
        // 第二个抖动段同样静默
        let _ = eng.evaluate(&hot_n, 40);
        let _ = eng.evaluate(&hot_n, 45);
        let _ = eng.evaluate(&cold_n, 50);
        assert!(eng.evaluate(&cold_n, 55).is_empty(), "第二个抖动段同样静默");
        assert_eq!(eng.sent_win.len(), 2);
    }

    #[test]
    fn new_device_distinct_device_beats_the_flap_window() {
        let mut eng = AlertEngine::new(vec![AlertRule::NewDevice], false);
        let ok = sample(0.0, 0.0);
        let mk = |ip: &str, mac: Option<&str>| crate::snapshot::NeighborSnapshot {
            ip: ip.into(),
            mac: mac.map(str::to_string),
            hostname: None,
            iface: "en0".into(),
            is_gateway: false,
            is_self: false,
            tracked: false,
        };
        let mut snap = model::fixture::snap("h", 0.0, 0.0);
        for now in [0u64, 1, 2] {
            let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
            assert!(eng.evaluate(&nodes, now).is_empty(), "预热期静默");
        }
        // 设备 A 上线 → Fire;下线 → Clear
        snap.lan.neighbours.push(mk("192.168.1.9", Some("aa:bb")));
        let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
        assert!(matches!(
            eng.evaluate(&nodes, 5).first(),
            Some(AlertEvent::Fire(_, _))
        ));
        let empty = model::fixture::snap("h", 0.0, 0.0);
        let nodes = [node_eval("a", Some(&ok), Some(&empty), 0)];
        assert!(matches!(
            eng.evaluate(&nodes, 10).first(),
            Some(AlertEvent::Clear(_, _))
        ));
        // 基础冷却内另一台新设备 B 上线:不同的事件,不得被上一台的
        // 抖动窗口吞掉(基线见即入,吞了就永远没人知道)
        snap.lan.neighbours.push(mk("192.168.1.11", None));
        let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
        let ev = eng.evaluate(&nodes, 20);
        assert!(
            ev.iter()
                .any(|e| matches!(e, AlertEvent::Fire(_, m) if m.contains("192.168.1.11"))),
            "另一台新设备必须通告: {ev:?}"
        );
    }

    #[test]
    fn a_swallowed_clear_is_retried_once_the_budget_frees() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeTx(100.0)], false);
        eng.max_per_hour = 1;
        let hot = sample(0.0, 500.0);
        let cold = sample(10.0, 0.0);
        let hot_n = [node_eval("a", Some(&hot), None, 0)];
        let cold_n = [node_eval("a", Some(&cold), None, 0)];
        // Fire 占掉唯一的预算位
        let _ = eng.evaluate(&hot_n, 0);
        assert!(matches!(
            eng.evaluate(&hot_n, 5).first(),
            Some(AlertEvent::Fire(_, _))
        ));
        // 预算仍满:解除拍 Clear 被吞 → 登记欠账(Fire 有 due 重试,
        // Clear 不补发的话用户永远等不到收尾)
        let ev = eng.evaluate(&cold_n, 10);
        assert!(ev.is_empty(), "预算满时 Clear 被吞: {ev:?}");
        // 预算位滚出 1 小时窗口:下一拍必须补发收尾
        let ev = eng.evaluate(&cold_n, 3700);
        assert!(
            matches!(ev.first(), Some(AlertEvent::Clear(_, None))),
            "响过的段必须有收尾(补发): {ev:?}"
        );
    }

    #[test]
    fn a_device_seen_mid_episode_reaches_the_clear_appendix() {
        let mut eng = AlertEngine::new(vec![AlertRule::NewDevice], false);
        let ok = sample(0.0, 0.0);
        let mk = |ip: &str, mac: Option<&str>| crate::snapshot::NeighborSnapshot {
            ip: ip.into(),
            mac: mac.map(str::to_string),
            hostname: None,
            iface: "en0".into(),
            is_gateway: false,
            is_self: false,
            tracked: false,
        };
        let mut snap = model::fixture::snap("h", 0.0, 0.0);
        snap.lan.neighbours.push(mk("192.168.1.2", Some("aa:01")));
        for now in [0u64, 1, 2] {
            let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
            let _ = eng.evaluate(&nodes, now);
        }
        // 设备 B 上线 → Fire(冷却开始)
        snap.lan.neighbours.push(mk("192.168.1.9", Some("aa:bb")));
        let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
        assert!(matches!(
            eng.evaluate(&nodes, 5).first(),
            Some(AlertEvent::Fire(_, _))
        ));
        // 冷却拍:设备 C 上线(due=false 被压,已入基线永不再 fresh)——
        // 检测到了但这一拍说不出去,先进 pending
        snap.lan.neighbours.push(mk("192.168.1.13", Some("cc:01")));
        let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
        let ev = eng.evaluate(&nodes, 10);
        assert!(ev.is_empty(), "冷却拍静默: {ev:?}");
        // C 不再 fresh → 段解除:附录必须交代 C,不许没人知道
        let empty = model::fixture::snap("h", 0.0, 0.0);
        let nodes = [node_eval("a", Some(&ok), Some(&empty), 0)];
        let ev = eng.evaluate(&nodes, 15);
        assert!(
            matches!(
                ev.first(),
                Some(AlertEvent::Clear(_, Some(a))) if a.contains("cc:01")
            ),
            "段中设备要进解除附录: {ev:?}"
        );
    }

    #[test]
    fn mid_episode_devices_merge_into_the_next_send() {
        let mut eng = AlertEngine::new(vec![AlertRule::NewDevice], false);
        let ok = sample(0.0, 0.0);
        let mk = |ip: &str, mac: Option<&str>| crate::snapshot::NeighborSnapshot {
            ip: ip.into(),
            mac: mac.map(str::to_string),
            hostname: None,
            iface: "en0".into(),
            is_gateway: false,
            is_self: false,
            tracked: false,
        };
        let mut snap = model::fixture::snap("h", 0.0, 0.0);
        snap.lan.neighbours.push(mk("192.168.1.2", Some("aa:01")));
        for now in [0u64, 1, 2] {
            let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
            let _ = eng.evaluate(&nodes, now);
        }
        // 设备 B 上线 → Fire(冷却开始)
        snap.lan.neighbours.push(mk("192.168.1.9", Some("aa:bb")));
        let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
        assert!(matches!(
            eng.evaluate(&nodes, 5).first(),
            Some(AlertEvent::Fire(_, _))
        ));
        // 风暴形态:冷却期内每拍都有新设备(pending 滚雪球,段一直活着),
        // 冷却到期的重提必须把它们一起报出来
        let mut t = 10;
        let mut n = 0;
        while t < 615 {
            n += 1;
            let mac = format!("xx{n:02}");
            snap.lan
                .neighbours
                .push(mk(&format!("192.168.7.{n}"), Some(&mac)));
            let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
            let ev = eng.evaluate(&nodes, t);
            if let Some(AlertEvent::ReFire(_, m)) = ev.first() {
                assert!(m.contains("xx01"), "段中被冷却压掉的设备要合并进重提: {m}");
                return;
            }
            assert!(ev.is_empty(), "冷却期内不得提前重提: {ev:?}");
            t += 5;
        }
        panic!("冷却到期前没等到重提");
    }

    #[test]
    fn the_device_baseline_caps_at_max_known_devices() {
        let mut eng = AlertEngine::new(vec![AlertRule::NewDevice], false);
        let ok = sample(0.0, 0.0);
        let mk = |ip: &str, mac: Option<&str>| crate::snapshot::NeighborSnapshot {
            ip: ip.into(),
            mac: mac.map(str::to_string),
            hostname: None,
            iface: "en0".into(),
            is_gateway: false,
            is_self: false,
            tracked: false,
        };
        let mut snap = model::fixture::snap("h", 0.0, 0.0);
        for n in 0..MAX_KNOWN_DEVICES as u32 {
            snap.lan
                .neighbours
                .push(mk(&format!("192.168.8.{n}"), Some(&format!("mm{n:04}"))));
        }
        // 预热期:整表入基线
        for now in [0u64, 1, 2] {
            let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
            let _ = eng.evaluate(&nodes, now);
        }
        assert_eq!(eng.known.get("a").map(|s| s.len()), Some(MAX_KNOWN_DEVICES));
        // 过了预热,同一批不报
        let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
        assert!(eng.evaluate(&nodes, 5).is_empty());
        // 满表后的第 4097 台:不入基线、不报、不计数
        snap.lan
            .neighbours
            .push(mk("192.168.8.4096", Some("mm4096")));
        let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
        let ev = eng.evaluate(&nodes, 10);
        assert!(ev.is_empty(), "满表后新设备不报: {ev:?}");
        assert_eq!(
            eng.known.get("a").map(|s| s.len()),
            Some(MAX_KNOWN_DEVICES),
            "满表不许再涨"
        );
    }

    #[test]
    fn refire_notified_episode_gets_its_clear() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeTx(100.0)], false);
        let hot = sample(0.0, 500.0);
        let cold = sample(10.0, 0.0);
        let hot_n = [node_eval("a", Some(&hot), None, 0)];
        let cold_n = [node_eval("a", Some(&cold), None, 0)];
        // 第一段(settled):Fire + Clear
        let _ = eng.evaluate(&hot_n, 0);
        let _ = eng.evaluate(&hot_n, 5);
        let _ = eng.evaluate(&cold_n, 10);
        let _ = eng.evaluate(&cold_n, 15);
        // 抖动段:两侧静默
        let _ = eng.evaluate(&hot_n, 20);
        let _ = eng.evaluate(&hot_n, 25);
        let _ = eng.evaluate(&cold_n, 30);
        let _ = eng.evaluate(&cold_n, 35);
        // 抖动段续到基础冷却过后:ReFire 发出去了 → 这段的解除必须
        // 跟着发——解除跟随"本段是否真的响过",不跟激活时的 settle 判定
        let _ = eng.evaluate(&hot_n, 610);
        assert!(matches!(
            eng.evaluate(&hot_n, 615).first(),
            Some(AlertEvent::ReFire(_, _))
        ));
        let _ = eng.evaluate(&cold_n, 620);
        assert!(
            matches!(
                eng.evaluate(&cold_n, 625).first(),
                Some(AlertEvent::Clear(_, _))
            ),
            "响过的段必须有收尾"
        );
    }

    #[test]
    fn cap_dropped_fire_has_no_lone_resolve() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeTx(100.0)], false);
        eng.max_per_hour = 1;
        // 预算位先占满:激活拍的 Fire 被压
        eng.sent_win.push_back(0);
        let hot = sample(0.0, 500.0);
        let cold = sample(10.0, 0.0);
        let hot_n = [node_eval("a", Some(&hot), None, 0)];
        let cold_n = [node_eval("a", Some(&cold), None, 0)];
        let _ = eng.evaluate(&hot_n, 0);
        let ev = eng.evaluate(&hot_n, 5);
        assert!(ev.is_empty(), "Fire 被预算压: {ev:?}");
        // 回落:解除也必须静默——没响过的段不发孤立的"已解除"
        let _ = eng.evaluate(&cold_n, 10);
        assert!(
            eng.evaluate(&cold_n, 15).is_empty(),
            "没响过的段不得单独发解除"
        );
    }

    #[test]
    fn clear_notifications_share_the_hourly_budget() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeTx(100.0)], false);
        let hot = sample(0.0, 500.0);
        let cold = sample(10.0, 0.0);
        let hot_n = [node_eval("a", Some(&hot), None, 0)];
        let cold_n = [node_eval("a", Some(&cold), None, 0)];
        // 激活并触发(Fire 占一个预算位)
        let _ = eng.evaluate(&hot_n, 0);
        assert!(matches!(
            eng.evaluate(&hot_n, 5).first(),
            Some(AlertEvent::Fire(_, _))
        ));
        // 回落两轮 → Clear(同样占预算)
        let _ = eng.evaluate(&cold_n, 10);
        assert!(matches!(
            eng.evaluate(&cold_n, 15).first(),
            Some(AlertEvent::Clear(_, _))
        ));
        assert_eq!(eng.sent_win.len(), 2, "Fire 与 Clear 都进预算");
        // 填满预算:再走一轮完整 抖动→解除。Fire 与 Clear 都必须闭嘴,
        // 但引擎状态照常推进(通知可以省,状态不能谎)
        while (eng.sent_win.len() as u32) < eng.max_per_hour {
            eng.sent_win.push_back(6000);
        }
        let _ = eng.evaluate(&hot_n, 100);
        let _ = eng.evaluate(&hot_n, 105); // 第 2 拍:激活,Fire 被预算压住
        let _ = eng.evaluate(&cold_n, 110);
        let ev = eng.evaluate(&cold_n, 115); // 解除拍:Clear 被预算压住
        assert!(
            ev.iter().all(|e| !matches!(e, AlertEvent::Clear(_, _))),
            "小时内达上限后解除不得再发通知: {ev:?}"
        );
        let st = eng.states.values().next().expect("rule state exists");
        assert!(
            st.active_since.is_none(),
            "解除必须复位状态: active_since={:?}",
            st.active_since
        );
    }

    #[test]
    fn proc_net_sums_matching_names_case_insensitive() {
        let mut eng = AlertEngine::new(vec![AlertRule::ProcNet("Chrome".into(), 100.0)], false);
        let mut snap = model::fixture::snap("h", 0.0, 0.0);
        let mk = |pid: u32, name: &str, bps: f64| crate::snapshot::ProcSnapshot {
            pid,
            name: name.to_string(),
            net_recv: 0,
            net_sent: 0,
            net_bps_recv: bps,
            net_bps_sent: 0.0,
            udp_recv: 0,
            udp_sent: 0,
            disk_read: 0,
            disk_written: 0,
            disk_bps_read: 0.0,
            disk_bps_written: 0.0,
            alive: true,
        };
        snap.procs.clear();
        snap.procs.push(mk(1, "chrome", 80.0));
        snap.procs.push(mk(2, "Chrome Helper", 80.0));
        snap.procs.push(mk(3, "other", 500.0));
        let s = model::aggregate("a", &snap, 1);
        let nodes = [node_eval("a", Some(&s), Some(&snap), 0)];
        assert!(eng.evaluate(&nodes, 0).is_empty(), "160 合计,迟滞中");
        assert!(
            matches!(
                eng.evaluate(&nodes, 5).first(),
                Some(AlertEvent::Fire(_, _))
            ),
            "两轮 160>100 触发(只合计名字匹配的)"
        );
    }

    #[test]
    fn new_device_first_round_is_baseline() {
        let mut eng = AlertEngine::new(vec![AlertRule::NewDevice], false);
        let mut snap = model::fixture::snap("h", 0.0, 0.0);
        snap.lan.neighbours.push(crate::snapshot::NeighborSnapshot {
            ip: "192.168.1.9".into(),
            mac: Some("aa:bb".into()),
            hostname: None,
            iface: "en0".into(),
            is_gateway: false,
            is_self: false,
            tracked: false,
        });
        // 基线预热:前 3 份快照只入基线不告警——刚入表的节点 ARP 常常
        // 只有网关,邻居是陆续浮现的(老的"首轮全量"判定对"首轮只见
        // 网关"的节点,会把后续每台老设备都误报成 new-device)。
        // new-device 走 fresh_snap 守门:喂一份 ok 样本,像生产路径一样
        let ok = sample(0.0, 0.0);
        for now in [0u64, 1, 2] {
            let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
            assert!(
                eng.evaluate(&nodes, now).is_empty(),
                "第 {now} 拍在预热期,必须静默"
            );
        }
        // 预热结束,新增一台:触发
        snap.lan.neighbours.push(crate::snapshot::NeighborSnapshot {
            ip: "192.168.1.10".into(),
            mac: None,
            hostname: None,
            iface: "en0".into(),
            is_gateway: false,
            is_self: false,
            tracked: false,
        });
        {
            let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
            let ev = eng.evaluate(&nodes, 5);
            let AlertEvent::Fire(_, m) = ev.first().expect("新设备瞬时触发") else {
                panic!("应为 Fire: {ev:?}")
            };
            // 通知必须报出设备(基线那台的 mac 已见过,这条是新见的 .10)
            assert!(m.contains("192.168.1.10@en0"), "通知带设备标识: {m}");
            // 同样的设备:解除(瞬时事件的天然收尾)
            let nodes = [node_eval("a", Some(&ok), Some(&snap), 0)];
            assert!(matches!(
                eng.evaluate(&nodes, 10).first(),
                Some(AlertEvent::Clear(_, _))
            ));
        }
    }

    #[test]
    fn per_node_states_are_independent() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeRx(100.0)], false);
        let sa = sample(200.0, 0.0);
        let sb = sample(10.0, 0.0);
        let nodes = [
            node_eval("a", Some(&sa), None, 0),
            node_eval("b", Some(&sb), None, 0),
        ];
        let _ = eng.evaluate(&nodes, 0);
        let ev = eng.evaluate(&nodes, 5);
        assert_eq!(ev.len(), 1, "只有 a 触发");
        let AlertEvent::Fire(k, _) = &ev[0] else {
            panic!("应为 Fire: {ev:?}")
        };
        assert!(k.ends_with("@a"));
    }

    #[test]
    fn active_lists_only_fired() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeRx(100.0)], false);
        let s = sample(200.0, 0.0);
        let nodes = [node_eval("a", Some(&s), None, 0)];
        let _ = eng.evaluate(&nodes, 0);
        assert!(eng.active().is_empty(), "迟滞未过不列活跃");
        let _ = eng.evaluate(&nodes, 5);
        assert_eq!(eng.active().len(), 1);
    }

    /// 重提指数退避:持续告警的冷却逐次翻倍,小时预算不再被
    /// 常离线节点的 node-down 每 10min 一提吃光(旧实现 ~33 提/小时
    /// ×4 节点直接占满 20 条上限,新告警的 Fire 被静默丢弃)
    #[test]
    fn persistent_refires_back_off_so_new_fires_fit() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeDown], false);
        let bad = model::failed("a", "x".into());
        let (mut t, mut sends) = (0u64, Vec::new());
        for _ in 0..4000 {
            // ~5.5 小时(5s/轮):恒定冷却该提 ~33 次
            for ev in eng.evaluate(&[node_eval("a", Some(&bad), None, 5)], t) {
                if !matches!(ev, AlertEvent::Clear(_, _)) {
                    sends.push(t);
                }
            }
            t += 5;
        }
        assert!(sends.len() <= 12, "重提必须退避: {:?}", sends);
        // 预算窗口不再被重提塞满:新节点的首火畅通(迟滞两轮)
        eng.rules.push(AlertRule::NodeRx(100.0));
        let hot_snap = model::fixture::snap("e", 5000.0, 0.0);
        let hot = model::aggregate("e", &hot_snap, 1);
        let down_eval = node_eval("a", Some(&bad), None, 5);
        let hot_eval = node_eval("e", Some(&hot), None, 0);
        let ev = eng.evaluate(&[down_eval, hot_eval], t);
        assert!(ev.is_empty(), "两条规则都还在迟滞第 1 轮: {ev:?}");
        let down_eval = node_eval("a", Some(&bad), None, 5);
        let hot_eval = node_eval("e", Some(&hot), None, 0);
        let ev = eng.evaluate(&[down_eval, hot_eval], t + 5);
        assert!(
            matches!(ev.first(), Some(AlertEvent::Fire(k, _)) if k.ends_with("@e")),
            "新告警必须能发出: {ev:?}"
        );
    }

    /// 失联轮冻结快照规则:失败样本 + 上一轮成功快照是"旧数据",
    /// 对着它重提/解除都是在说谎(旧实现失联期间每冷却期重提且永不
    /// 解除);恢复后要能正常解除
    #[test]
    fn outage_freezes_snapshot_rules_until_fresh_data() {
        let mut eng = AlertEngine::new(vec![AlertRule::ProcNet("top".into(), 10.0)], false);
        let snap = model::fixture::snap("h", 100.0, 0.0); // top 进程 rx 100 > 10
        let good = model::aggregate("a", &snap, 1);
        let _ = eng.evaluate(&[node_eval("a", Some(&good), Some(&snap), 0)], 0);
        assert!(matches!(
            eng.evaluate(&[node_eval("a", Some(&good), Some(&snap), 0)], 5)
                .first(),
            Some(AlertEvent::Fire(_, _))
        ));
        let bad = model::failed("a", "timeout".into());
        for r in 1..6u64 {
            let ev = eng.evaluate(
                &[node_eval("a", Some(&bad), Some(&snap), r as u32)],
                5 + r * 600,
            );
            assert!(ev.is_empty(), "失联期间整段冻结(不重提不解除): {ev:?}");
        }
        assert_eq!(eng.active().len(), 1, "冻结≠解除,告警仍挂 active");
        // 恢复后流量低:两个好轮后解除
        let mut low_snap = model::fixture::snap("h", 1.0, 0.0);
        if let Some(p) = low_snap.procs.first_mut() {
            p.net_bps_recv = 1.0;
        }
        let low = model::aggregate("a", &low_snap, 1);
        assert!(eng
            .evaluate(&[node_eval("a", Some(&low), Some(&low_snap), 0)], 3010)
            .is_empty());
        let ev = eng.evaluate(&[node_eval("a", Some(&low), Some(&low_snap), 0)], 3015);
        assert!(
            matches!(ev.first(), Some(AlertEvent::Clear(_, _))),
            "恢复后解除: {ev:?}"
        );
    }

    /// conn ip 精确匹配:remote 是 "ip:port",只比 host 部分——
    /// 子串匹配会让 192.168.1.1 命中 .10/.100(实测复现)
    #[test]
    fn conn_ip_rule_matches_host_part_exactly() {
        let mut snap = model::fixture::snap("h", 0.0, 0.0);
        let mut eng = AlertEngine::new(vec![AlertRule::ConnIp("192.168.1.1".into())], false);
        let check = |eng: &mut AlertEngine, snap: &Snapshot, t: u64| {
            let s = model::aggregate("a", snap, 1);
            let nodes = [node_eval("a", Some(&s), Some(snap), 0)];
            let _ = eng.evaluate(&nodes, t);
            eng.evaluate(&nodes, t + 5)
        };
        snap.conns[0].remote = "192.168.1.10:443".into();
        let ev = check(&mut eng, &snap, 0);
        assert!(ev.is_empty(), "子串不得命中: {ev:?}");
        snap.conns[0].remote = "192.168.1.1:8443".into();
        let ev = check(&mut eng, &snap, 100);
        assert!(
            matches!(ev.first(), Some(AlertEvent::Fire(_, _))),
            "同 ip 不同端口要命中: {ev:?}"
        );
        // IPv6 的 remote 形如 "::1:443",rsplit_once 取 host 部分同样成立
        let mut eng6 = AlertEngine::new(vec![AlertRule::ConnIp("::1".into())], false);
        snap.conns[0].remote = "::1:443".into();
        let ev = check(&mut eng6, &snap, 200);
        assert!(
            matches!(ev.first(), Some(AlertEvent::Fire(_, _))),
            "ipv6 命中: {ev:?}"
        );
    }

    #[test]
    fn active_alerts_carry_state_for_the_detail_view() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeRx(50.0)], false);
        let hot = sample(100.0, 0.0);
        let nodes = [node_eval("a", Some(&hot), None, 0)];
        assert!(eng.evaluate(&nodes, 100).is_empty());
        let act = eng.evaluate(&nodes, 101);
        assert!(matches!(act.first(), Some(AlertEvent::Fire(_, _))));
        // active() 给出详情弹窗要的全套字段:现状话术每拍刷新、触发时刻、
        // 重提档位;排序按 (节点, 规则)
        let a = &eng.active()[0];
        assert_eq!(a.target, "a");
        assert_eq!(a.rule, "alert node rx > 50");
        assert!(
            a.message.contains("100") && a.message.contains("50"),
            "现状话术: {}",
            a.message
        );
        assert_eq!(a.since, 101);
        assert_eq!(a.refires, 0);
        // 继续成立:话术跟着新测量走
        let hot2 = sample(200.0, 0.0);
        let nodes = [node_eval("a", Some(&hot2), None, 0)];
        eng.evaluate(&nodes, 102);
        let a = &eng.active()[0];
        assert!(a.message.contains("200"), "话术随测量刷新: {}", a.message);
    }

    #[test]
    fn node_down_state_line_counts_beats() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeDown], false);
        let dead = || node_eval("a", None, None, 3);
        for now in 0..5u64 {
            eng.evaluate(&[dead()], now);
        }
        let a = &eng.active()[0];
        assert!(a.message.contains("3"), "失联拍数进现状话术: {}", a.message);
    }

    #[test]
    fn an_outage_never_clears_an_active_rate_alert() {
        let mut eng = AlertEngine::new(vec![AlertRule::NodeRx(50.0)], false);
        let hot = sample(100.0, 0.0);
        // 两拍成立 → Fire
        let nodes = [node_eval("a", Some(&hot), None, 0)];
        assert!(eng.evaluate(&nodes, 0).is_empty());
        assert!(matches!(
            eng.evaluate(&nodes, 1).first(),
            Some(AlertEvent::Fire(_, _))
        ));
        // 节点失联:错误样本携带的 rx=0.0 不是测量——冻结,不许"解除"
        let dead = model::failed("a", "pull timed out".into());
        for now in [2u64, 3, 4, 5] {
            let nodes = [node_eval("a", Some(&dead), None, 0)];
            let ev = eng.evaluate(&nodes, now);
            assert!(
                !ev.iter().any(|e| matches!(e, AlertEvent::Clear(_, _))),
                "失联第 {now} 拍发出了 Clear: {ev:?}"
            );
        }
        // 恢复且仍超阈值:重提(Fire→ReFire 语义),不是"新告警"
        let nodes = [node_eval("a", Some(&hot), None, 0)];
        let ev = eng.evaluate(&nodes, 6);
        assert!(
            ev.is_empty() || matches!(ev.first(), Some(AlertEvent::ReFire(_, _))),
            "恢复轮: {ev:?}"
        );
    }

    /// 连接扫描降级(节点自报 conn_degraded):「没有匹配连接」是采集坏
    /// 了不是真相——已触发的 ConnIp 告警在降级拍必须冻结(不许两拍后假
    /// 解除),恢复后按新鲜数据照常解除。这是第二轮 P2 的原始场景
    #[test]
    fn a_degraded_conn_scan_freezes_the_conn_ip_rule() {
        let mut eng = AlertEngine::new(vec![AlertRule::ConnIp("10.0.0.9".into())], false);
        // 自有元组绕开借用:快照与聚合样本同寿命,调用点构造 NodeEval
        let mk = |degraded: Option<String>, with_conn: bool| {
            let mut snap = model::fixture::snap("h", 0.0, 0.0);
            snap.meta.conn_degraded = degraded.clone();
            snap.conns.clear();
            if with_conn {
                let mut c = model::fixture::snap("h", 0.0, 0.0).conns.remove(0);
                c.remote = "10.0.0.9:443".into();
                snap.conns.push(c);
            }
            let s = model::aggregate("a", &snap, 1);
            (snap, s)
        };
        // 干净 + 匹配连接:两拍触发
        let (snap, s) = mk(None, true);
        assert!(eng
            .evaluate(&[node_eval("a", Some(&s), Some(&snap), 0)], 0)
            .is_empty());
        let ev = eng.evaluate(&[node_eval("a", Some(&s), Some(&snap), 0)], 5);
        assert!(matches!(ev.first(), Some(AlertEvent::Fire(_, _))), "{ev:?}");
        // 节点自报降级(采集坏了,连接消失):NoData 冻结——不许把「没
        // 连接」当真,把已触发的告警两拍后假解除
        let (snap, s) = mk(Some("socket".into()), false);
        assert!(eng
            .evaluate(&[node_eval("a", Some(&s), Some(&snap), 0)], 10)
            .is_empty());
        assert!(eng
            .evaluate(&[node_eval("a", Some(&s), Some(&snap), 0)], 15)
            .is_empty());
        assert_eq!(eng.active().len(), 1, "降级期间告警仍挂 active");
        // 恢复(干净且无匹配):新鲜数据照常推进迟滞并解除
        let (snap, s) = mk(None, false);
        assert!(eng
            .evaluate(&[node_eval("a", Some(&s), Some(&snap), 0)], 20)
            .is_empty());
        let ev = eng.evaluate(&[node_eval("a", Some(&s), Some(&snap), 0)], 25);
        assert!(
            matches!(ev.first(), Some(AlertEvent::Clear(_, _))),
            "{ev:?}"
        );
    }
}
