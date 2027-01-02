//! fleet 配置:`~/.config/ltop/fleet.conf`(独立于主 config)。
//!
//! 刻意分家的理由:主 config 连着 TUI 设置面板的 rows 三处同步约束,
//! 而节点表是"机器相关"而非"应用偏好";分家后 hand-edit 与 `--save`
//! 互不干扰。纪律与主 config 一致:行式 `key = value`、未知行原样
//! 保留、原子写(tmp+rename);节点表是 mildly sensitive(暴露内网
//! 拓扑),新文件显式 0600。
//!
//! 语法:
//! ```text
//! interval = 2          # 轮询间隔(秒)
//! timeout  = 15         # 单节点拉取时限(秒)
//! master   = on         # ControlMaster 连接复用(on/off)
//! node = uMaj@air       # 节点,可重复
//! node = fedora
//! cmd fedora = /usr/local/bin/ltop --json   # 按节点名给远端命令
//! ```
//! `cmd <target>` 与 node 行顺序无关(mac 无交互 PATH 需要 brew 全路径)。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use crate::config::Config;

use super::alerts::{parse_alert_line, AlertRule};

pub const DEFAULT_CMD: &str = "ltop --json";
/// `ltop serve` 默认端口(fleet.conf 的 `port <节点> = N` 省略时)
pub const DEFAULT_PORT: u16 = 7777;

/// content() 写出的文件头注释。parse 认得它并不落 extra:否则每次
/// save→load→save 循环都会把上一轮的 header 存成未知行再写回来,
/// 文件每保存一次就多一行 header(实测 3 次 save 后 3 行)
const HEADER_LINE: &str =
    "# ltop fleet: nodes & options (hand-editable; `ltop fleet --host ... --save` writes here too)";

/// 节点拉取方式:ssh(远端跑 `ltop --json`,默认)或 http(节点常驻
/// `ltop serve`,管理机经 `ssh -W` 隧道或直连取 /json)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Ssh,
    Http,
}

impl Transport {
    pub fn parse(v: &str) -> Option<Transport> {
        match v {
            "ssh" => Some(Transport::Ssh),
            "http" => Some(Transport::Http),
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Transport::Ssh => "ssh",
            Transport::Http => "http",
        }
    }
}
/// 节点数硬顶:配置手滑也不许变成 fork bomb。0.3.3 起百机合法——防线
/// 从「限数量」移到「限并发」:常驻(--once 也一样)两条拉取路径都有
/// 32 在飞封顶(sched::MAX_INFLIGHT / sched::PullGate),数量上限只挡
/// 手滑的配置文件
pub const MAX_NODES: usize = 256;
/// 告警规则硬顶:每拍是 rules × nodes 次评估,手滑塞几千条 alert 行会
/// 把节拍拖死。超限行进 capped_alerts(启动警告 + 原行进 extra,
/// --save 不替用户删手写行)
pub const MAX_ALERTS: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct NodeCfg {
    pub target: String,
    /// None = 用 DEFAULT_CMD(仅 ssh 传输)
    pub cmd: Option<String>,
    /// 默认 Ssh;Http 时 token 必配
    pub transport: Transport,
    /// serve 端口(仅 http 传输;省略 = 7777)
    pub port: u16,
    /// serve 的 Bearer token(仅 http 传输)
    pub token: Option<String>,
    /// transport/port 是 CLI 显式给的(--transport/--port)还是默认值:
    /// merge_hosts 只认显式值——Ssh 既是默认又是合法选项,把默认当
    /// 显式会让 `--transport ssh --save` 永远改不回 ssh
    pub transport_set: bool,
    pub port_set: bool,
}

impl NodeCfg {
    pub(crate) fn ssh(target: &str) -> Self {
        NodeCfg {
            target: target.to_string(),
            cmd: None,
            transport: Transport::Ssh,
            port: DEFAULT_PORT,
            token: None,
            transport_set: false,
            port_set: false,
        }
    }

    /// target 是否可以直接进 ssh argv。ssh 用 getopt 解析参数,前导 `-`
    /// 的 target 会被当成 ssh 自己的选项,排在钉死的加固旗标之后(后者
    /// 的 -o 覆盖前者),最坏可跑本地 ProxyCommand。setup 一侧早已拒绝,
    /// 这里是 conf/CLI 共用的同一道门
    pub(crate) fn target_rejected(target: &str) -> bool {
        target.starts_with('-')
    }
}

/// transport/port/token 的暂存行:值 + 原始行(孤儿行回 extra)
#[derive(Default)]
struct SideFor {
    transport: Option<(Transport, String)>,
    port: Option<(u16, String)>,
    token: Option<(String, String)>,
}

/// 分组声明(`group 名字 = 成员...`):成员是精确 target 或 `前缀*`
/// 通配;同名行续成员(声明可拆多行)。保留名 `other` 是未归组节点的
/// 桶,声明同名分组会被拒绝
#[derive(Clone, Debug, PartialEq)]
pub struct GroupCfg {
    pub name: String,
    pub members: Vec<String>,
}

/// 解析后的归组(UI 多盒的唯一依据):声明序;`other` 桶永远殿后
#[derive(Clone, Debug, PartialEq)]
pub struct Grouping {
    pub name: String,
    pub targets: Vec<String>,
}

/// 分组数硬顶:数字键 1-9 与 Σ 色带(≤8 组 + other)共用这个口径
pub const MAX_GROUPS: usize = 9;
/// 自动分组的最小节点数:更小的 fleet 单表更易读,自动分箱是噪音
pub const AUTO_GROUP_MIN_NODES: usize = 16;
/// 自动分组的最小桶员数:更小的桶进 other
pub const AUTO_GROUP_MIN_MEMBERS: usize = 3;
/// 未归组节点的桶名(保留名)
pub const OTHER_GROUP: &str = "other";

#[derive(Clone, Debug, PartialEq)]
pub struct FleetConf {
    pub interval: u64,
    pub timeout: u64,
    pub master: bool,
    pub nodes: Vec<NodeCfg>,
    /// 分组声明(`group ...` 行,声明序)
    pub groups: Vec<GroupCfg>,
    /// 告警规则(`alert ...` 行)
    pub alerts: Vec<AlertRule>,
    /// 解析成功的 alert 行原文(--save 回写原文而不是 source() 的规范形,
    /// 行尾注释才算保得住)
    pub alert_lines: Vec<String>,
    /// 语法不认识的 alert 行(启动时警告一次,原行进 extra)
    pub bad_alerts: Vec<String>,
    /// 超过 MAX_ALERTS 上限的 alert 行(启动时警告一次,原行进 extra)
    pub capped_alerts: Vec<String>,
    /// 被拒绝的节点行(target 以 `-` 开头,会被 ssh 当成自己的选项;
    /// 启动时警告一次,原行进 extra 原样保留)
    pub bad_nodes: Vec<String>,
    /// 语法不认识的 group 行(空成员/保留名/非法成员——启动时警告一次,
    /// 原行进 extra)
    pub bad_groups: Vec<String>,
    /// 超过 MAX_GROUPS 的分组行(启动时警告一次,原行进 extra)
    pub capped_groups: Vec<String>,
    /// 解析成功的 group 行原文:--save 原样回写(行尾注释保得住)
    pub group_lines: Vec<String>,
    /// 值非法或重复的已知键行(启动时警告一次;值非法的原行进 extra 原样
    /// 保留,重复行只警告——下次 --save 由规范形收敛掉)
    pub bad_keys: Vec<String>,
    /// 已归属节点的 cmd/transport/port/token 行原文:--save 时值未变就
    /// 原样回写(行尾注释保得住),值变了回落规范形。孤儿行不在这里,
    /// 在 extra 原样保留
    pub side_lines: Vec<String>,
    /// 首次生效的标量行(interval/timeout/master)与 node 行原文:同样
    /// 值未变即原样回写,行尾注释保得住(重复行的输家不在这里,在
    /// bad_keys 警告后由下次 --save 收敛)
    pub kept_lines: Vec<String>,
    /// 未认识的行(含注释),保存时原样回写
    pub extra: Vec<String>,
}

impl Default for FleetConf {
    fn default() -> Self {
        FleetConf {
            interval: 2,
            timeout: 15,
            master: true,
            nodes: Vec::new(),
            groups: Vec::new(),
            alerts: Vec::new(),
            alert_lines: Vec::new(),
            bad_alerts: Vec::new(),
            capped_alerts: Vec::new(),
            bad_nodes: Vec::new(),
            bad_groups: Vec::new(),
            capped_groups: Vec::new(),
            group_lines: Vec::new(),
            bad_keys: Vec::new(),
            side_lines: Vec::new(),
            kept_lines: Vec::new(),
            extra: Vec::new(),
        }
    }
}

impl FleetConf {
    pub fn path() -> Option<PathBuf> {
        Config::config_dir().map(|d| d.join("fleet.conf"))
    }

    /// 读盘;文件不存在 → 全默认;存在但读不动(权限等)→ 全默认 +
    /// 一次 stderr 警告——静默回落等于"配置没生效"且没人知道
    pub fn load() -> FleetConf {
        let Some(path) = Self::path() else {
            return FleetConf::default();
        };
        // 上次崩溃/kill -9 残留的原子写 tmp 顺手清(pid 已死的才删)
        if let Some(dir) = path.parent() {
            crate::config::sweep_stale_atomic_tmp(dir, "fleet");
        }
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => FleetConf::default(),
            Err(e) => {
                eprintln!(
                    "{}",
                    crate::pick_s(
                        crate::cli_lang_zh(),
                        &format!(
                            "ltop fleet: cannot read {} ({e}) — using defaults",
                            path.display()
                        ),
                        &format!("ltop fleet: 读不了 {}({e})——先用默认配置", path.display())
                    )
                );
                FleetConf::default()
            }
        }
    }

    pub fn parse(text: &str) -> FleetConf {
        let mut conf = FleetConf::default();
        // UTF-8 BOM:trim() 认不得 U+FEFF,带着它的首行永远匹配不上
        // 任何键——第一个设置静默失效
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        // target → (cmd 值, 原始行);node 行可以写在 cmd 行之后,解析完再挂接
        let mut cmd_for: HashMap<String, (String, String)> = HashMap::new();
        // transport/port/token 同款暂存(cmd 之外的节点侧属性)
        let mut side_for: HashMap<String, SideFor> = HashMap::new();
        // 已见过的标量已知键 → 其当前生效行的原文:重复行警告报"被顶掉
        // 的前一行"(它才是未生效的那个),当前行生效、原文进 kept_lines
        let mut seen: std::collections::HashMap<&'static str, String> =
            std::collections::HashMap::new();
        for line in text.lines() {
            conf.apply_line(line, &mut cmd_for, &mut side_for, &mut seen);
        }
        for n in &mut conf.nodes {
            if let Some((c, _)) = cmd_for.get(&n.target) {
                n.cmd = Some(c.clone());
            }
            if let Some(sd) = side_for.get(&n.target) {
                if let Some((tr, _)) = sd.transport {
                    n.transport = tr;
                }
                if let Some((p, _)) = sd.port {
                    n.port = p;
                }
                if let Some((t, _)) = &sd.token {
                    n.token = Some(t.clone());
                }
            }
        }
        // 已归属节点的 side 行原文留存:--save 时值未变就原样回写,行尾
        // 注释才算保得住(孤儿行走 extra 的老路)
        for n in &conf.nodes {
            if let Some((_, raw)) = cmd_for.get(&n.target) {
                conf.side_lines.push(raw.clone());
            }
            if let Some(sd) = side_for.get(&n.target) {
                if let Some((_, raw)) = &sd.transport {
                    conf.side_lines.push(raw.clone());
                }
                if let Some((_, raw)) = &sd.port {
                    conf.side_lines.push(raw.clone());
                }
                if let Some((_, raw)) = &sd.token {
                    conf.side_lines.push(raw.clone());
                }
            }
        }
        // 没挂上任何节点的手写行(cmd/transport/port/token:先写了、节点
        // 还没入表,或节点已删)原样留在 extra——否则下一次 --save 会
        // 静默删掉用户的手写行
        for (target, (_, raw)) in cmd_for {
            if !conf.nodes.iter().any(|n| n.target == target) {
                conf.extra.push(raw);
            }
        }
        for (target, sd) in side_for {
            if !conf.nodes.iter().any(|n| n.target == target) {
                if let Some((_, raw)) = sd.transport {
                    conf.extra.push(raw);
                }
                if let Some((_, raw)) = sd.port {
                    conf.extra.push(raw);
                }
                if let Some((_, raw)) = sd.token {
                    conf.extra.push(raw);
                }
            }
        }
        conf
    }

    /// 单行消化;`cmd_for` 暂存 cmd 行,解析结束再按 target 挂接。
    /// `seen` 记已见过的标量已知键(重复行值仍按后者生效,但要警告)
    fn apply_line(
        &mut self,
        line: &str,
        cmd_for: &mut HashMap<String, (String, String)>,
        side_for: &mut HashMap<String, SideFor>,
        seen: &mut std::collections::HashMap<&'static str, String>,
    ) {
        let t = line.trim();
        // 自己写出的 header:认识它,不进 extra(否则每轮 save 多一行)
        if t == HEADER_LINE {
            return;
        }
        if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
            self.extra.push(line.to_string());
            return;
        }
        // alert 行是谓词不是 key=value,必须在 split_once 之前拦下
        // (否则整行落进 extra,告警静默失效——冒烟实测抓到)。
        // "alert<TAB>…" 也是 alert 行:旧版只认空格前缀,整行静默落 extra
        if t.split_whitespace().next() == Some("alert") {
            match parse_alert_line(t) {
                Some(r) if self.alerts.len() < MAX_ALERTS => {
                    self.alerts.push(r);
                    // 原文留存:--save 回写原行,行尾注释才算保得住
                    self.alert_lines.push(t.to_string());
                }
                Some(_) => {
                    // 64 条硬顶:入不了表的规则不评估也不静默消失——
                    // 警告 + 原行保留,--save 不替用户删手写行
                    self.capped_alerts.push(t.to_string());
                    self.extra.push(line.to_string());
                }
                None => {
                    self.bad_alerts.push(t.to_string());
                    self.extra.push(line.to_string());
                }
            }
            return;
        }
        let Some((key, value)) = t.split_once('=') else {
            self.extra.push(line.to_string());
            return;
        };
        let key = key.trim();
        // 值上的内联注释剥离只对数值/枚举键做:token 与 cmd 是自由文本
        // (十六进制 token 理论上可能出现 " #",远端命令里同样),剥了
        // 就是静默改值
        let value = value.trim();
        let plain = strip_inline_comment(value).trim().to_string();
        let value = value.to_string();
        // 标量已知键的重复处理统一收口:输家(被顶掉的前一行)进警告,
        // 赢家(当前行)的原文占住 kept_lines 的位——留下的是最后一次
        // 手写,警告报的正是被删的那行,两边说得一致
        macro_rules! scalar_seen {
            ($key:expr) => {{
                match seen.insert($key, line.to_string()) {
                    Some(prev) => {
                        if let Some(pos) = self.kept_lines.iter().position(|l| l == &prev) {
                            self.kept_lines[pos] = line.to_string();
                        }
                        self.bad_keys.push(prev);
                    }
                    None => self.kept_lines.push(line.to_string()),
                }
            }};
        }
        match key {
            "interval" => {
                if let Ok(n) = plain.parse::<u64>() {
                    scalar_seen!("interval");
                    self.interval = n.max(1);
                } else {
                    self.bad_keys.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            }
            "timeout" => {
                if let Ok(n) = plain.parse::<u64>() {
                    scalar_seen!("timeout");
                    self.timeout = n.max(1);
                } else {
                    self.bad_keys.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            }
            "master" => match plain.as_str() {
                "on" | "true" => {
                    scalar_seen!("master");
                    self.master = true
                }
                "off" | "false" => {
                    scalar_seen!("master");
                    self.master = false
                }
                _ => {
                    self.bad_keys.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            },
            "node" => {
                if plain.is_empty() {
                    self.extra.push(line.to_string());
                } else if NodeCfg::target_rejected(&plain) {
                    // 前导 `-` 会进 ssh argv 被 getopt 当成选项(排在钉死
                    // 的加固旗标之后,可覆盖它们)——拒绝该节点,原行保留
                    // 在文件里,启动时警告一次
                    self.bad_nodes.push(line.to_string());
                    self.extra.push(line.to_string());
                } else if self.nodes.iter().any(|n| n.target == plain) {
                    // 重复节点按首见为准(dedupe,不重复轮询):第二行是
                    // 被丢弃的输家,警告留档——它可能带着行尾注释,下次
                    // --save 会被收敛掉
                    self.bad_nodes.push(line.to_string());
                } else if self.nodes.len() < MAX_NODES {
                    self.nodes.push(NodeCfg::ssh(&plain));
                    self.kept_lines.push(line.to_string());
                } else {
                    // 64 台硬顶:入不了表的行既不轮询也不静默消失——
                    // 警告 + 原行保留,--save 不替用户删手写行
                    self.bad_nodes.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            }
            k if k.starts_with("group ") => {
                // 名字容忍手滑的包裹引号(`group "lab" = ...`);剥完为空
                // 走 bad_groups 的既有拒绝路径
                let name = k[6..].trim().trim_matches('"');
                let members: Vec<&str> = plain.split_whitespace().collect();
                // 成员合法性:非空 token;`-` 开头(ssh 选项注入)连通配
                // 形式一起拒;通配剥掉尾部 `*` 后按 target 规则验
                let member_ok =
                    |m: &str| !m.is_empty() && !NodeCfg::target_rejected(m.trim_end_matches('*'));
                if name.is_empty()
                    || members.is_empty()
                    || name == OTHER_GROUP
                    || members.iter().any(|m| !member_ok(m))
                {
                    self.bad_groups.push(line.to_string());
                    self.extra.push(line.to_string());
                } else if let Some(g) = self.groups.iter_mut().find(|g| g.name == name) {
                    // 同名行续成员(声明拆多行是合法写法);原文照收,
                    // --save 原样回写
                    g.members.extend(members.iter().map(|s| s.to_string()));
                    self.group_lines.push(line.to_string());
                } else if self.groups.len() < MAX_GROUPS {
                    self.groups.push(GroupCfg {
                        name: name.to_string(),
                        members: members.iter().map(|s| s.to_string()).collect(),
                    });
                    self.group_lines.push(line.to_string());
                } else {
                    // 9 组硬顶:多出来的组进警告 + extra(原行保留)
                    self.capped_groups.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            }
            k if k.starts_with("cmd ") => {
                let target = k[4..].trim().to_string();
                if !target.is_empty() && !value.is_empty() {
                    // 重复行:被顶掉的前一行是"未生效"的那个,警告报它
                    if let Some((_, old)) = cmd_for.insert(target, (value, line.to_string())) {
                        self.bad_keys.push(old);
                    }
                } else {
                    self.extra.push(line.to_string());
                }
            }
            k if k.starts_with("transport ") => {
                let target = k[10..].trim().to_string();
                match (Transport::parse(&plain), target.is_empty()) {
                    (Some(tr), false) => {
                        let sd = side_for.entry(target).or_default();
                        if let Some((_, old)) = sd.transport.replace((tr, line.to_string())) {
                            self.bad_keys.push(old);
                        }
                    }
                    _ => {
                        self.bad_keys.push(line.to_string());
                        self.extra.push(line.to_string());
                    }
                }
            }
            k if k.starts_with("port ") => {
                let target = k[5..].trim().to_string();
                match (plain.parse::<u16>().ok(), target.is_empty()) {
                    (Some(p), false) if p > 0 => {
                        let sd = side_for.entry(target).or_default();
                        if let Some((_, old)) = sd.port.replace((p, line.to_string())) {
                            self.bad_keys.push(old);
                        }
                    }
                    _ => {
                        self.bad_keys.push(line.to_string());
                        self.extra.push(line.to_string());
                    }
                }
            }
            k if k.starts_with("token ") => {
                let target = k[6..].trim().to_string();
                if !target.is_empty() && !value.is_empty() {
                    let sd = side_for.entry(target).or_default();
                    if let Some((_, old)) = sd.token.replace((value, line.to_string())) {
                        self.bad_keys.push(old);
                    }
                } else {
                    self.extra.push(line.to_string());
                }
            }
            "alert" => match parse_alert_line(t) {
                Some(r) if self.alerts.len() < MAX_ALERTS => {
                    self.alerts.push(r);
                    self.alert_lines.push(t.to_string());
                }
                Some(_) => {
                    // 64 条硬顶:不评估也不静默消失,警告留档
                    self.capped_alerts.push(t.to_string());
                    self.extra.push(line.to_string());
                }
                None => {
                    self.bad_alerts.push(t.to_string());
                    self.extra.push(line.to_string());
                }
            },
            _ => self.extra.push(line.to_string()),
        }
    }

    /// 回写内容:已知键在前,未知行原样殿后
    pub fn content(&self) -> String {
        let mut out = String::new();
        out.push_str(HEADER_LINE);
        out.push('\n');
        // 标量与 node 行:原文优先(行尾注释保得住),值对不上回落规范形
        for (key, cur) in [
            ("interval", self.interval.to_string()),
            ("timeout", self.timeout.to_string()),
        ] {
            match self.raw_scalar_line(key, &cur) {
                Some(raw) => out.push_str(&format!("{raw}\n")),
                None => out.push_str(&format!("{key} = {cur}\n")),
            }
        }
        match self.raw_scalar_line("master", if self.master { "on" } else { "off" }) {
            Some(raw) => out.push_str(&format!("{raw}\n")),
            None => out.push_str(&format!(
                "master = {}\n",
                if self.master { "on" } else { "off" }
            )),
        }
        for n in &self.nodes {
            match self.raw_node_line(&n.target) {
                Some(raw) => out.push_str(&format!("{raw}\n")),
                None => out.push_str(&format!("node = {}\n", n.target)),
            }
        }
        for n in &self.nodes {
            // 原文优先:留存的行原文重新解析出的值与当前状态一致就原样
            // 回写(手写的行尾注释保得住,哪怕值恰好等于默认值——手写行
            // 是用户亲手落的,不替他做主删);值被 CLI/合并改过就回落规范
            // 形,规范形仍按"默认值省略"的既定规则走
            match self.raw_side_line("cmd", n) {
                Some(raw) => out.push_str(&format!("{raw}\n")),
                None => {
                    if let Some(c) = &n.cmd {
                        out.push_str(&format!("cmd {} = {}\n", n.target, c));
                    }
                }
            }
            match self.raw_side_line("transport", n) {
                Some(raw) => out.push_str(&format!("{raw}\n")),
                None => {
                    if n.transport != Transport::Ssh {
                        out.push_str(&format!(
                            "transport {} = {}\n",
                            n.target,
                            n.transport.label()
                        ));
                    }
                }
            }
            match self.raw_side_line("port", n) {
                Some(raw) => out.push_str(&format!("{raw}\n")),
                None => {
                    if n.port != DEFAULT_PORT {
                        out.push_str(&format!("port {} = {}\n", n.target, n.port));
                    }
                }
            }
            match self.raw_side_line("token", n) {
                Some(raw) => out.push_str(&format!("{raw}\n")),
                None => {
                    if let Some(t) = &n.token {
                        out.push_str(&format!("token {} = {}\n", n.target, t));
                    }
                }
            }
        }
        // group 行回写原文(声明序;行尾注释与多行拆分都保得住)
        for l in &self.group_lines {
            out.push_str(l);
            out.push('\n');
        }
        // alert 行回写原文(不是 source() 的规范形):手写的行尾注释、
        // 顺序变体都保得住;原文再解析回来就是同一批规则
        for l in &self.alert_lines {
            out.push_str(l);
            out.push('\n');
        }
        for l in &self.extra {
            out.push_str(l);
            out.push('\n');
        }
        out
    }

    /// 留存的 side 行原文里,找与该节点当前值仍一致的那条(→ 原样回写,
    /// 行尾注释保住;值变了 → None,回落规范形)
    fn raw_side_line(&self, kind: &str, n: &NodeCfg) -> Option<&String> {
        self.side_lines.iter().find(|l| match split_side_line(l) {
            Some((k, tg, v, p)) if k == kind && tg == n.target => match kind {
                "cmd" => n.cmd.as_deref() == Some(v.as_str()),
                "token" => n.token.as_deref() == Some(v.as_str()),
                "transport" => Transport::parse(&p) == Some(n.transport),
                "port" => p.parse::<u16>().ok() == Some(n.port),
                _ => false,
            },
            _ => false,
        })
    }

    /// kept_lines 里找与当前标量值仍一致的原文(interval/timeout/master)
    fn raw_scalar_line(&self, key: &str, current: &str) -> Option<&String> {
        self.kept_lines.iter().find(|l| {
            l.trim_start().starts_with(key)
                && l.split_once('=')
                    .is_some_and(|(_, v)| strip_inline_comment(v.trim()).trim() == current)
        })
    }

    /// kept_lines 里找 target 仍一致的 node 行原文
    fn raw_node_line(&self, target: &str) -> Option<&String> {
        self.kept_lines.iter().find(|l| {
            l.trim_start().starts_with("node ")
                && l.split_once('=')
                    .is_some_and(|(_, v)| strip_inline_comment(v.trim()).trim() == target)
        })
    }

    /// 原子保存;测试环境 no-op,不写宿主真实 fleet.conf(与主 config 同款纪律)
    #[cfg(not(test))]
    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = Self::path() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no config dir",
            ));
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        write_atomic_0600(&path, &self.content())
    }

    #[cfg(test)]
    pub fn save(&self) -> std::io::Result<()> {
        Ok(())
    }

    /// 与 CLI --host 合并:CLI 条目追加在后、按 target 去重、CLI 的 cmd 优先。
    /// transport/port 只认 CLI **显式**给的值(transport_set/port_set):
    /// Ssh 与 7777 既是默认又是合法选项,把默认当显式会让
    /// `--transport ssh --save` 永远改不回 ssh。返回因 64 台硬顶没进表
    /// 的 CLI 主机数(调用方警告,不许静默丢)
    pub fn merge_hosts(&mut self, hosts: &[NodeCfg]) -> usize {
        let mut dropped = 0usize;
        for h in hosts {
            match self.nodes.iter_mut().find(|n| n.target == h.target) {
                Some(n) => {
                    if h.cmd.is_some() {
                        n.cmd = h.cmd.clone();
                    }
                    if h.transport_set {
                        n.transport = h.transport;
                    }
                    if h.port_set {
                        n.port = h.port;
                    }
                    if h.token.is_some() {
                        n.token = h.token.clone();
                    }
                }
                None => {
                    if self.nodes.len() < MAX_NODES {
                        self.nodes.push(h.clone());
                    } else {
                        dropped += 1;
                    }
                }
            }
        }
        dropped
    }
}

/// 值内联注释剥离:`5  # 注释` → `5`(只在已知键的值上调用)
fn strip_inline_comment(v: &str) -> &str {
    match v.find(" #") {
        Some(i) => &v[..i],
        None => v,
    }
}

/// 拆一行 side 行:`(cmd|transport|port|token) <target> = <value>`。
/// 返回 (kind, target, 原样值, 剥注释值)——cmd/token 是自由文本用原样值,
/// transport/port 用剥注释值;解析侧与 --save 的原文比对共用同一语法
fn split_side_line(line: &str) -> Option<(&'static str, String, String, String)> {
    let t = line.trim();
    let (key, value) = t.split_once('=')?;
    let key = key.trim();
    let (kind, target) = match key {
        k if k.starts_with("cmd ") => ("cmd", k[4..].trim()),
        k if k.starts_with("transport ") => ("transport", k[10..].trim()),
        k if k.starts_with("port ") => ("port", k[5..].trim()),
        k if k.starts_with("token ") => ("token", k[6..].trim()),
        _ => return None,
    };
    if target.is_empty() {
        return None;
    }
    let value = value.trim().to_string();
    let plain = strip_inline_comment(&value).trim().to_string();
    Some((kind, target.to_string(), value, plain))
}

/// 原子写;新文件显式 0600(节点表是内网拓扑),既有文件权限存续
fn write_atomic_0600(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    // tmp 名带进程内序号:同一进程连写两次不再撞 create_new(旧名字
    // 只含 pid,第二次保存直接报 AlreadyExists)
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    // 写/权限任何一步失败都把 tmp 收走:失败路径不留垃圾文件
    let outcome = (|| -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            // 建文件即 0600:内容不许先以 0644 落盘再收紧(与 serve-token 同款)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(content.as_bytes())?;
        // rename 前落盘:断电/崩溃不许把空/半截文件换进正主(fleet.conf
        // 暴露内网拓扑,坏了只能靠手重建)
        f.sync_all()?;
        // 永远 0600:继承既有权限会把历史上 world-readable 的文件一直留宽。
        // chmod 失败要报错,不许带着宽权限文件 rename 出去
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        fs::rename(&tmp, path)
    })();
    if outcome.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    outcome
}

/// 归组(纯函数,UI 多盒的唯一依据)。手动声明优先:通配按声明序展开,
/// 同一节点命中多个成员/组时归最先声明者;没被任何组接住的节点进
/// `other` 桶(殿后)。零声明且节点够多时按前缀自动分箱(host 部分
/// 按 `-` 取前缀,一档分不出名堂就加深到三档);节点太少、分不出名堂
/// → None(单表模式,渲染层原样走旧路径)。
pub fn resolve_groups(nodes: &[NodeCfg], manual: &[GroupCfg]) -> Option<Vec<Grouping>> {
    if !manual.is_empty() {
        let mut out: Vec<Grouping> = Vec::new();
        for g in manual {
            let mut targets: Vec<String> = Vec::new();
            for m in &g.members {
                match m.strip_suffix('*') {
                    Some(p) => {
                        for n in nodes {
                            if n.target.starts_with(p) && !targets.contains(&n.target) {
                                targets.push(n.target.clone());
                            }
                        }
                    }
                    None => {
                        if let Some(n) = nodes.iter().find(|n| &n.target == m) {
                            if !targets.contains(&n.target) {
                                targets.push(n.target.clone());
                            }
                        }
                    }
                }
            }
            // 节点被多组命中时归先声明者:后组剔除已归组的节点
            for t in &mut targets {
                if out.iter().any(|g| g.targets.contains(t)) {
                    t.clear();
                }
            }
            targets.retain(|t| !t.is_empty());
            if !targets.is_empty() {
                out.push(Grouping {
                    name: g.name.clone(),
                    targets,
                });
            }
        }
        let taken: std::collections::HashSet<&String> =
            out.iter().flat_map(|g| g.targets.iter()).collect();
        let rest: Vec<String> = nodes
            .iter()
            .map(|n| &n.target)
            .filter(|t| !taken.contains(t))
            .cloned()
            .collect();
        if !rest.is_empty() {
            out.push(Grouping {
                name: OTHER_GROUP.to_string(),
                targets: rest,
            });
        }
        return if out.is_empty() { None } else { Some(out) };
    }
    if nodes.len() < AUTO_GROUP_MIN_NODES {
        return None;
    }
    // 闭包的推断生命周期搞不定这个返回引用的形状,用局部 fn
    fn host(t: &str) -> &str {
        t.split_once('@').map(|(_, h)| h).unwrap_or(t)
    }
    // 一档一档加深(1..=3 段),第一档能分出 >1 组就用它;三档仍是
    // 一组(纯 IP、同域同名)就放弃自动分箱
    let mut best: Option<Vec<(String, Vec<String>)>> = None;
    for depth in 1..=3 {
        let mut buckets: Vec<(String, Vec<String>)> = Vec::new();
        for n in nodes {
            let k: Vec<&str> = host(&n.target).split('-').take(depth).collect();
            let k = k.join("-");
            match buckets.iter_mut().find(|(b, _)| *b == k) {
                Some((_, v)) => v.push(n.target.clone()),
                None => buckets.push((k, vec![n.target.clone()])),
            }
        }
        if buckets.len() > 1 {
            best = Some(buckets);
            break;
        }
    }
    let mut buckets = best?;
    // 小桶(不足 3 台)的机器并入 other;真组只剩一个等于没分,回单表
    let mut other: Vec<String> = Vec::new();
    buckets.retain(|(_, v)| {
        if v.len() < AUTO_GROUP_MIN_MEMBERS {
            other.extend(v.iter().cloned());
            false
        } else {
            true
        }
    });
    if buckets.len() <= 1 {
        return None;
    }
    // 超过硬顶的桶(声明序靠后)整体并进 other
    if buckets.len() > MAX_GROUPS {
        other.extend(
            buckets
                .split_off(MAX_GROUPS)
                .into_iter()
                .flat_map(|(_, v)| v),
        );
    }
    let mut out: Vec<Grouping> = buckets
        .into_iter()
        .map(|(name, targets)| Grouping { name, targets })
        .collect();
    if !other.is_empty() {
        out.push(Grouping {
            name: OTHER_GROUP.to_string(),
            targets: other,
        });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(t: &str) -> NodeCfg {
        NodeCfg::ssh(t)
    }

    #[test]
    fn group_lines_parse_continue_and_round_trip() {
        let text = "node = a@x\nnode = b@y\ngroup lab = a@x\ngroup lab = b@y # 手写行尾注释\ngroup site-web = site-web-*\n";
        let c = FleetConf::parse(text);
        assert_eq!(c.groups.len(), 2);
        assert_eq!(c.groups[0].name, "lab");
        assert_eq!(c.groups[0].members, ["a@x", "b@y"], "同名行续成员");
        assert_eq!(c.groups[1].members, ["site-web-*"]);
        assert_eq!(c.group_lines.len(), 3, "三行原文全留");
        let again = FleetConf::parse(&c.content());
        assert_eq!(again.groups, c.groups);
        assert!(
            again.group_lines.iter().any(|l| l.contains("手写行尾注释")),
            "行尾注释保得住"
        );
    }

    #[test]
    fn bad_group_lines_are_rejected_but_preserved() {
        let c = FleetConf::parse(
            "group lab =\ngroup other = a@x\ngroup ok = -bad@x\ngroup fine = b@y\n",
        );
        assert_eq!(c.bad_groups.len(), 3, "空成员/保留名/`-` 开头成员都拒");
        assert_eq!(c.groups.len(), 1);
        assert_eq!(c.groups[0].name, "fine");
        for bad in &c.bad_groups {
            assert!(c.extra.contains(bad), "原行保留在 extra,--save 不删");
        }
    }

    #[test]
    fn group_cap_ninth_plus_is_capped() {
        let mut text = String::new();
        text.push_str("node = n1\n");
        for i in 0..(MAX_GROUPS + 2) {
            text.push_str(&format!("group g{i} = n1\n"));
        }
        let c = FleetConf::parse(&text);
        assert_eq!(c.groups.len(), MAX_GROUPS);
        assert_eq!(c.capped_groups.len(), 2, "超限的组警告 + extra");
        assert!(c.extra.iter().any(|l| l.contains("g9")));
    }

    #[test]
    fn manual_groups_expand_patterns_first_declaration_wins() {
        let nodes = [
            node("site-web-01"),
            node("site-web-02"),
            node("db-01"),
            node("stray"),
        ];
        let manual = vec![
            GroupCfg {
                name: "web".into(),
                members: vec!["site-web-*".into()],
            },
            GroupCfg {
                name: "all".into(),
                members: vec!["site-web-01".into(), "db-01".into()],
            },
        ];
        let g = resolve_groups(&nodes, &manual).unwrap();
        assert_eq!(g.len(), 3, "web/all + other 桶");
        assert_eq!(g[0].name, "web");
        assert_eq!(g[0].targets, ["site-web-01", "site-web-02"]);
        assert_eq!(g[1].name, "all");
        assert_eq!(g[1].targets, ["db-01"], "site-web-01 已归 web,先声明者优先");
        assert_eq!(g[2].name, OTHER_GROUP);
        assert_eq!(g[2].targets, ["stray"]);
    }

    #[test]
    fn manual_groups_empty_after_resolution_dissolve() {
        let nodes = [node("a@x"), node("b@y")];
        let manual = vec![
            GroupCfg {
                name: "ghost".into(),
                members: vec!["no-such-*".into()],
            },
            GroupCfg {
                name: "real".into(),
                members: vec!["a@x".into()],
            },
        ];
        let g = resolve_groups(&nodes, &manual).unwrap();
        assert_eq!(g.len(), 2, "空组溶解");
        assert_eq!(g[0].name, "real");
        assert_eq!(g[1].name, OTHER_GROUP);
    }

    #[test]
    fn small_fleets_stay_ungrouped() {
        let nodes: Vec<NodeCfg> = (0..AUTO_GROUP_MIN_NODES - 1)
            .map(|i| node(&format!("h{i}")))
            .collect();
        assert!(resolve_groups(&nodes, &[]).is_none(), "少于阈值不分箱");
    }

    #[test]
    fn auto_grouping_uses_host_prefix_and_deepens() {
        // 深度 1:host 首段 site 全体同段 → 加深;深度 2 分出 web/db
        let mut nodes: Vec<NodeCfg> = (0..10)
            .map(|i| node(&format!("admin@site-web-{i:02}")))
            .collect();
        nodes.extend((0..8).map(|i| node(&format!("admin@site-db-{i:02}"))));
        let g = resolve_groups(&nodes, &[]).unwrap();
        assert_eq!(g.len(), 2, "web/db 全员入桶,无余量");
        assert_eq!(g[0].name, "site-web");
        assert_eq!(g[0].targets.len(), 10);
        assert_eq!(g[1].name, "site-db");
        assert_eq!(g[1].targets.len(), 8);
    }

    #[test]
    fn auto_grouping_gives_up_on_ips_and_single_prefix() {
        let nodes: Vec<NodeCfg> = (0..20).map(|i| node(&format!("192.168.1.{i}"))).collect();
        assert!(
            resolve_groups(&nodes, &[]).is_none(),
            "纯 IP 无 `-` 可分 → 放弃"
        );
        let same: Vec<NodeCfg> = (0..20).map(|i| node(&format!("web-{i}"))).collect();
        // 深度 1 全体 web → 加深;2/3 段不存在即整串,仍一组 → 放弃
        assert!(resolve_groups(&same, &[]).is_none());
    }

    #[test]
    fn auto_grouping_caps_at_nine_and_merges_overflow() {
        let mut nodes: Vec<NodeCfg> = Vec::new();
        for g in 0..12 {
            for i in 0..4 {
                nodes.push(node(&format!("site{g}-m{i}")));
            }
        }
        let gs = resolve_groups(&nodes, &[]).unwrap();
        let real = gs.iter().filter(|g| g.name != OTHER_GROUP).count();
        assert_eq!(real, MAX_GROUPS, "硬顶 9 组");
        let other = gs.iter().find(|g| g.name == OTHER_GROUP).unwrap();
        assert_eq!(other.targets.len(), 12, "溢出的 3 桶(12 台)进 other");
    }

    #[test]
    fn auto_grouping_tiny_buckets_fall_into_other() {
        let mut nodes: Vec<NodeCfg> = (0..10).map(|i| node(&format!("web-{i:02}"))).collect();
        nodes.extend((0..8).map(|i| node(&format!("db-{i:02}"))));
        nodes.push(node("lone-01"));
        nodes.push(node("lone-02"));
        let g = resolve_groups(&nodes, &[]).unwrap();
        let other = g.iter().find(|g| g.name == OTHER_GROUP).unwrap();
        assert_eq!(other.targets.len(), 2, "2 台的桶不足 3,进 other");
    }

    #[test]
    fn parses_known_keys_and_nodes() {
        let c = FleetConf::parse(
            "interval = 3\ntimeout = 20\nmaster = off\nnode = air\nnode = fedora\ncmd fedora = /usr/local/bin/ltop --json\n",
        );
        assert_eq!(c.interval, 3);
        assert_eq!(c.timeout, 20);
        assert!(!c.master);
        assert_eq!(c.nodes.len(), 2);
        assert_eq!(c.nodes[0].target, "air");
        assert_eq!(c.nodes[0].cmd, None);
        // cmd 行写在 node 前面也能挂上(顺序无关)
        let reversed = FleetConf::parse("cmd fedora = /x/ltop --json\nnode = fedora\n");
        assert_eq!(reversed.nodes[0].cmd.as_deref(), Some("/x/ltop --json"));
    }

    #[test]
    fn unknown_lines_survive_roundtrip() {
        let text = "# my note\ninterval = 7\ncustom_thing = 42\nnode = air\n";
        let c = FleetConf::parse(text);
        assert_eq!(c.interval, 7);
        assert_eq!(c.extra, vec!["# my note", "custom_thing = 42"]);
        let out = c.content();
        assert!(out.contains("# my note"));
        assert!(out.contains("custom_thing = 42"));
        assert!(out.contains("node = air"));
    }

    #[test]
    fn bad_values_fall_back_to_extra() {
        let c = FleetConf::parse("interval = abc\nnode =\nmaster = maybe\n");
        assert_eq!(c.interval, 2, "坏值回落默认且保留原行");
        assert!(c.master);
        assert!(c.extra.iter().any(|l| l.contains("interval = abc")));
        assert!(c.extra.iter().any(|l| l.contains("master = maybe")));
        assert_eq!(c.nodes.len(), 0, "空 node 行不入表");
    }

    #[test]
    fn duplicate_nodes_dedupe() {
        let c = FleetConf::parse("node = air\nnode = air\nnode = fedora\n");
        assert_eq!(c.nodes.len(), 2);
        assert_eq!(c.nodes[0].target, "air");
    }

    #[test]
    fn inline_comments_stripped_on_known_keys() {
        let c = FleetConf::parse("interval = 9 # faster\nnode = air # my laptop\n");
        assert_eq!(c.interval, 9);
        assert_eq!(c.nodes[0].target, "air");
    }

    #[test]
    fn merge_hosts_dedupes_and_prefers_cli_cmd() {
        let mut c = FleetConf::parse("node = air\nnode = fedora\ncmd fedora = /old/ltop --json\n");
        let cli_host = |t: &str, cmd: Option<&str>| NodeCfg {
            target: t.to_string(),
            cmd: cmd.map(str::to_string),
            transport: Transport::Ssh,
            port: DEFAULT_PORT,
            token: None,
            transport_set: false,
            port_set: false,
        };
        c.merge_hosts(&[
            cli_host("air", None),
            cli_host("nas", Some("/opt/ltop --json")),
            cli_host("fedora", Some("/new/ltop --json")),
        ]);
        assert_eq!(c.nodes.len(), 3);
        assert_eq!(c.nodes[0].target, "air");
        assert_eq!(c.nodes[0].cmd, None, "默认 cmd 不覆盖 None");
        assert_eq!(
            c.nodes[1].cmd.as_deref(),
            Some("/new/ltop --json"),
            "CLI cmd 优先"
        );
        assert_eq!(c.nodes[2].cmd.as_deref(), Some("/opt/ltop --json"));
    }

    #[test]
    fn merge_hosts_only_overrides_with_explicit_cli_values() {
        // conf 里 air 是 http 节点;CLI 想改回 ssh——默认值不得当显式值
        // (旧版 `--transport ssh --save` 改不动,静默写回 http)
        let mut c = FleetConf::parse(
            "node = air\ntransport air = http\nport air = 8000\ntoken air = abc\n",
        );
        let cli = NodeCfg {
            target: "air".into(),
            cmd: None,
            transport: Transport::Ssh,
            port: DEFAULT_PORT,
            token: None,
            transport_set: true,
            port_set: false,
        };
        c.merge_hosts(&[cli]);
        let n = &c.nodes[0];
        assert_eq!(
            n.transport,
            Transport::Ssh,
            "显式 --transport ssh 覆盖 http"
        );
        assert_eq!(n.port, 8000, "没给 --port 就保持 conf 的端口");
        assert_eq!(n.token.as_deref(), Some("abc"), "没给 --token 就保持");
        // 反向:显式端口也要能覆盖
        let mut c2 = FleetConf::parse("node = air\n");
        c2.merge_hosts(&[NodeCfg {
            target: "air".into(),
            cmd: None,
            transport: Transport::Http,
            port: 9000,
            token: None,
            transport_set: true,
            port_set: true,
        }]);
        let n2 = &c2.nodes[0];
        assert_eq!(n2.transport, Transport::Http);
        assert_eq!(n2.port, 9000);
    }

    #[test]
    fn merge_hosts_reports_cap_drops() {
        // 64 台硬顶:多出来的 CLI 主机返回计数,不进表
        let mut c = FleetConf::default();
        for i in 0..MAX_NODES {
            c.nodes.push(NodeCfg::ssh(&format!("h{i}")));
        }
        let dropped = c.merge_hosts(&[NodeCfg::ssh("extra")]);
        assert_eq!(dropped, 1, "超容量的 --host 要计数");
        assert_eq!(c.nodes.len(), MAX_NODES);
        // 满表内合并已有节点不算丢
        let dropped = c.merge_hosts(&[NodeCfg::ssh("h0")]);
        assert_eq!(dropped, 0);
        assert_eq!(c.nodes.len(), MAX_NODES);
    }

    #[test]
    fn dash_target_node_lines_are_rejected_but_preserved() {
        // ssh 用 getopt 解析 argv:前导 `-` 的 target 会变成 ssh 自己的
        // 选项,最坏可跑本地 ProxyCommand——拒绝入表,原行保留并警告
        let c = FleetConf::parse("node = -oProxyCommand=calc\nnode = air\n");
        assert_eq!(c.nodes.len(), 1, "air 照常入表");
        assert_eq!(c.nodes[0].target, "air");
        assert_eq!(c.bad_nodes.len(), 1, "前导 - 的行启动时警告");
        assert!(
            c.extra.iter().any(|l| l.contains("ProxyCommand")),
            "原行保留在 extra,--save 不得静默丢弃"
        );
    }

    #[test]
    fn inline_comments_on_side_lines_survive_save() {
        let c = FleetConf::parse(
            "node = air\ntransport air = http # tunnel\nport air = 8000 # serve\n",
        );
        let out = c.content();
        assert!(out.contains("transport air = http # tunnel"), "{out}");
        assert!(out.contains("port air = 8000 # serve"), "{out}");
        // 回写往返:原文重新解析得到同一状态,且不产生任何警告
        let again = FleetConf::parse(&out);
        assert_eq!(again.nodes[0].transport, Transport::Http);
        assert_eq!(again.nodes[0].port, 8000);
        assert!(again.bad_keys.is_empty() && again.bad_nodes.is_empty());
        // 值变了(transport 改回 ssh)→ 旧行不得残留误导
        let mut c2 = FleetConf::parse("node = air\ntransport air = http # tunnel\n");
        c2.nodes[0].transport = Transport::Ssh;
        let out2 = c2.content();
        assert!(
            !out2.contains("transport"),
            "transport 回退后不得再出现 transport 行: {out2}"
        );
    }

    #[test]
    fn duplicate_and_bad_known_keys_warn() {
        let c = FleetConf::parse("interval = 3\ninterval = 9\ninterval = abc\ntimeout = xyz\n");
        assert_eq!(c.interval, 9, "重复键按后者生效");
        assert_eq!(c.timeout, 15, "坏值用默认");
        assert_eq!(
            c.bad_keys.len(),
            3,
            "一个重复 + 两个坏值都要警告: {:?}",
            c.bad_keys
        );
        // 重复警告报"被顶掉的输家"(interval = 3),不是生效的赢家
        assert!(
            c.bad_keys.iter().any(|l| l.contains("interval = 3")),
            "输家进警告: {:?}",
            c.bad_keys
        );
        assert!(
            !c.bad_keys.iter().any(|l| l.contains("interval = 9")),
            "赢家不进警告: {:?}",
            c.bad_keys
        );
        assert!(
            c.extra.iter().any(|l| l.contains("interval = abc")),
            "坏值原行保留在 extra,--save 不丢"
        );
        // side 行重复(token)同类:后者生效 + 警告报输家
        let c2 = FleetConf::parse("node = air\ntoken air = a # first\ntoken air = b\n");
        assert_eq!(c2.bad_keys.len(), 1, "{:?}", c2.bad_keys);
        assert!(
            c2.bad_keys[0].contains("a # first"),
            "输家(带注释的旧行)进警告: {:?}",
            c2.bad_keys
        );
        assert_eq!(c2.nodes[0].token.as_deref(), Some("b"));
    }

    #[test]
    fn scalar_and_node_inline_comments_survive_save() {
        let c = FleetConf::parse(
            "interval = 3 # fast\ntimeout = 20\ntimeout = 20\nmaster = on # default\nnode = air # my laptop\n",
        );
        let out = c.content();
        assert!(out.contains("interval = 3 # fast"), "{out}");
        assert!(out.contains("master = on # default"), "{out}");
        assert!(out.contains("node = air # my laptop"), "{out}");
        // timeout 写了两次但值相同:第二次是重复行(警告),输家的原文不得
        // 出现;生效值 20 的原文(第一次)也不在——它被顶掉了,规范形顶上
        assert!(out.contains("timeout = 20\n"), "{out}");
        // 回写往返稳定
        let again = FleetConf::parse(&out);
        assert_eq!(again.interval, 3);
        assert_eq!(again.nodes[0].target, "air");
    }

    #[test]
    fn over_cap_node_lines_are_rejected_but_preserved() {
        let mut text = String::new();
        for i in 0..MAX_NODES + 2 {
            text.push_str(&format!("node = h{i}\n"));
        }
        let c = FleetConf::parse(&text);
        assert_eq!(c.nodes.len(), MAX_NODES, "只收前 MAX_NODES 台");
        assert_eq!(c.bad_nodes.len(), 2, "超出的行警告");
        // 超容的那两行(动态取,别把上限数值焊死在断言里)原样留在
        // extra,--save 不替用户删
        let over: Vec<String> = (MAX_NODES..MAX_NODES + 2)
            .map(|i| format!("node = h{i}"))
            .collect();
        assert!(
            over.iter()
                .all(|l| c.extra.iter().any(|x| x.starts_with(l))),
            "超容量的原行保留在 extra,--save 不替用户删"
        );
    }

    #[test]
    fn node_cap_enforced() {
        let mut text = String::new();
        for i in 0..(MAX_NODES + 10) {
            text.push_str(&format!("node = h{i}\n"));
        }
        let c = FleetConf::parse(&text);
        assert_eq!(c.nodes.len(), MAX_NODES);
    }

    /// 真实落盘(不走 test 版 no-op save):0600 语义 + 权限存续 +
    /// 同进程连写不撞 tmp 名
    #[test]
    #[cfg(unix)]
    fn atomic_write_is_0600_and_preserves_existing_perms() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ltop-cfg-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("fleet.conf");
        let _ = fs::remove_file(&p);

        write_atomic_0600(&p, "node = a\n").unwrap();
        let mode = fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "新文件显式 0600");
        assert_eq!(fs::read_to_string(&p).unwrap(), "node = a\n");

        // 既有文件的宽权限也收紧:节点表暴露内网拓扑,历史遗留的
        // world-readable 不该永远留宽
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic_0600(&p, "node = b\n").unwrap();
        let mode = fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "既有文件也收到 0600");

        // 同一进程第三次写:tmp 名带序号,不再撞 create_new
        write_atomic_0600(&p, "node = c\n").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "node = c\n");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_orphan_cmd_line_survives_a_save() {
        // 先手写 cmd、节点还没入表(或节点已删):行原样进 extra,
        // 下一次 --save 不许把它静默删掉
        let c = FleetConf::parse("node = a\ncmd ghost = /opt/ltop --json\n");
        let text = c.content();
        assert!(text.contains("cmd ghost = /opt/ltop --json"), "{text}");
        assert!(text.contains("node = a\n"));
        // 节点后来入表了,cmd 正常挂接且不重复
        let c = FleetConf::parse("cmd ghost = /opt/ltop --json\nnode = ghost\n");
        assert_eq!(c.nodes[0].cmd.as_deref(), Some("/opt/ltop --json"));
        assert_eq!(c.content().matches("cmd ghost").count(), 1);
    }

    #[test]
    fn alert_with_tab_separator_is_still_an_alert_line() {
        // 旧版只认 "alert " 前缀,"alert<TAB>…" 整行静默落 extra,规则失效
        let c = FleetConf::parse("alert\tnode-down\n");
        assert_eq!(c.alerts.len(), 1, "tab 分隔的 alert 行要解析");
        assert!(c.bad_alerts.is_empty());
        assert!(c.extra.is_empty(), "不许静默落 extra: {:?}", c.extra);
    }

    #[test]
    fn alert_lines_over_the_cap_are_kept_but_not_evaluated() {
        let mut text = String::new();
        for _ in 0..(MAX_ALERTS + 3) {
            text.push_str("alert node-down\n");
        }
        let c = FleetConf::parse(&text);
        assert_eq!(c.alerts.len(), MAX_ALERTS, "只前 64 条入表");
        assert_eq!(c.capped_alerts.len(), 3, "超限行要有出处");
        // 原行保留在 extra:--save 不替用户删手写行
        assert_eq!(
            c.extra.iter().filter(|l| l.contains("node-down")).count(),
            3,
            "超限行进 extra 留档"
        );
    }

    #[test]
    fn reject_control_chars_caps_length() {
        let long = "x".repeat(2048);
        assert!(
            super::super::reject_control_chars(&long).is_err(),
            "超长 --host/--cmd 要拒"
        );
        assert!(super::super::reject_control_chars("ok-host").is_ok());
    }

    #[test]
    fn bom_on_the_first_line_is_ignored() {
        let c = FleetConf::parse("\u{feff}interval = 7\n");
        assert_eq!(c.interval, 7, "BOM 不许让首行设置失效");
    }

    #[test]
    fn token_and_cmd_values_keep_hash_and_spaces() {
        // 内联注释剥离只对数值/枚举键做:token/cmd 是自由文本,
        // " #" 不是注释(旧版把 token 静默截断成前半截)
        let c = FleetConf::parse("node = a\ntoken a = abc #def\ncmd a = /x/ltop --json # probe\n");
        assert_eq!(
            c.nodes[0].token.as_deref(),
            Some("abc #def"),
            "token 里的 ' #' 不许当注释剥掉"
        );
        assert_eq!(
            c.nodes[0].cmd.as_deref(),
            Some("/x/ltop --json # probe"),
            "cmd 里的 ' #' 不许当注释剥掉"
        );
        // 数值键的注释照旧剥
        let c = FleetConf::parse("interval = 5 # fast\n");
        assert_eq!(c.interval, 5);
    }

    #[test]
    fn alert_trailing_comment_survives_save() {
        let c = FleetConf::parse("alert node rx > 50M # hot rule\n");
        assert_eq!(c.alerts.len(), 1);
        assert_eq!(c.alert_lines, vec!["alert node rx > 50M # hot rule"]);
        let text = c.content();
        assert!(
            text.contains("alert node rx > 50M # hot rule"),
            "行尾注释必须原样回写: {text}"
        );
    }

    #[test]
    fn header_does_not_multiply_across_save_cycles() {
        // 旧版把 content() 写出的 header 行当未知行存进 extra 再写回来,
        // 文件每保存一次多一行 header(实测 3 次 save 后 3 行)
        let t1 = FleetConf::parse("node = a\n").content();
        let t2 = FleetConf::parse(&t1).content();
        let t3 = FleetConf::parse(&t2).content();
        assert_eq!(t2, t3, "save→load→save 之后文件必须逐字节稳定");
        assert_eq!(t3.matches("hand-editable").count(), 1, "header 只许一行");
    }
}
