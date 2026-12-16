//! fleet 纯函数层:节点样本聚合、ssh 失败分类、版本比较。
//!
//! 这一层的所有函数都不碰网络/文件系统,是 fleet 的测试主力;
//! poll.rs 负责真正的拉取,把结果交给这里聚合并给出可操作的提示。

use crate::snapshot::Snapshot;

/// 一个节点一轮的聚合样本
#[derive(Clone)]
pub struct NodeSample {
    pub target: String,
    pub hostname: String,
    /// 非 lo 接口的 rx/tx 速率合计(B/s)
    pub rx: f64,
    pub tx: f64,
    pub procs: usize,
    pub conns: usize,
    /// 最活跃进程(按 net_bps 收发合计;pid 供 c 键拼 ssh kill 命令)
    pub top: Option<TopProc>,
    /// 本轮拉取耗时(管理机侧口径,含 ssh 握手)
    pub latency_ms: Option<u64>,
    /// Some(原因) = 节点自报连接扫描降级(snapshot meta.conn_degraded):
    /// conns 数组是「已知不完整」,速率/进程数不受影响。ConnIp 告警据此
    /// 冻结(低读数是谎),UI 挂 ⚠ 徽标
    pub degraded: Option<String>,
    /// 拉取/解析失败(分类短语 + 可操作提示;该节点本轮缺席)
    pub error: Option<NodeFail>,
}

/// 最活跃进程(name/bps 已 sanitize 由渲染侧把关;pid 给控制命令拼装)
#[derive(Clone, Debug, PartialEq)]
pub struct TopProc {
    pub name: String,
    pub pid: Option<u32>,
    pub bps: f64,
}

/// ssh 失败的分类:决定给用户哪句可操作提示
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FailKind {
    /// 密钥不通(BatchMode 下立刻 Permission denied)→ 指路 fleet setup
    NeedKey,
    /// 主机指纹不在 known_hosts → 必须人工 ssh 一次确认
    HostKey,
    /// 本机私钥权限过宽(ssh 拒用)
    KeyPerms,
    /// 主机名解析失败
    Resolve,
    /// 网络层不通(refused/timeout/no route)
    Unreachable,
    /// 远端命令跑不起来(PATH/未装/版本过旧)→ 指路 --cmd 全路径与升级
    RemoteCmd,
    /// 远端起来了但输出不是 schema v1 快照
    BadSnapshot,
    /// 输出超过读端 8 MiB 上限(--cmd 在快照之外还打印了东西)
    TooBig,
    /// serve 端 401/403:fleet.conf 的 token 与节点 serve-token 不一致
    Auth,
    /// serve 端 5xx:节点过载/降级(503 busy 等)——快照没问题,别把人
    /// 引去查 schema
    Overloaded,
    /// 超过单节点拉取时限
    Timeout,
    /// 其余(本地 ssh 缺失等)
    Other,
}

/// 从 ssh stderr / 退出码归类失败原因(纯函数;stderr 可能是远端控制的,
/// 只做子串匹配,不回显原文——回显由 fail_text 统一 sanitize+截断)
pub fn classify(stderr: &str, exit: Option<i32>) -> FailKind {
    let s = stderr;
    if s.contains("Permission denied") {
        return FailKind::NeedKey;
    }
    if s.contains("Host key verification failed") {
        return FailKind::HostKey;
    }
    if s.contains("UNPROTECTED PRIVATE KEY FILE") {
        return FailKind::KeyPerms;
    }
    if s.contains("Could not resolve hostname") {
        return FailKind::Resolve;
    }
    if s.contains("Connection refused")
        || s.contains("Connection timed out")
        // macOS 的 connect 超时文案(Air 实测),与 Linux 措辞不同
        || s.contains("Operation timed out")
        || s.contains("No route to host")
        || s.contains("Connection reset by peer")
        // ssh -W 隧道开不出来:节点没跑 serve,或 sshd 拒绝 direct-tcpip
        // (force-command 锁死命令的键与 -W 互斥,给的就是这类文案)。
        // OpenSSH 的原文随版本大小写摇摆:小写 "stdio forwarding
        // request failed: …" 与首字母大写 "Stdio forwarding request
        // failed" 都见过
        || s.contains("stdio forwarding request failed")
        || s.contains("stdio forwarding failed")
        || s.contains("Stdio forwarding request failed")
        || s.contains("Stdio forwarding failed")
        || s.contains("open failed")
    {
        return FailKind::Unreachable;
    }
    // 节点 ltop 过旧:clap 对未知旗标的使用错误;或远端找不到命令
    if s.contains("unexpected argument")
        || s.contains("Unknown argument")
        || s.contains("invalid option")
        || s.contains("command not found")
        || exit == Some(127)
    {
        return FailKind::RemoteCmd;
    }
    FailKind::Other
}

/// 拉取/解析失败:`head` 是分类短语(表格一列放得下),`hint` 是可操作的
/// 下一步或远端首行 detail(选中行浮层第二行、CLI 整行展示)。两者都已
/// 本地化、已 sanitize
#[derive(Clone, Debug, PartialEq)]
pub struct NodeFail {
    pub head: String,
    pub hint: Option<String>,
}

impl NodeFail {
    /// 整行话术(CLI 表、setup 报错、通知用)
    pub fn text(&self) -> String {
        match &self.hint {
            Some(h) => format!("{} — {}", self.head, h),
            None => self.head.clone(),
        }
    }
}

/// 分类 → 分类短语 + 可操作提示。`detail` 是原始 stderr 首行;这里
/// 统一 sanitize(剥控制符)+ 截断,纵深防御不依赖调用方,让懂行的
/// 用户看得到根因又不给控制符留通道。
pub fn fail_parts(zh: bool, kind: FailKind, target: &str, detail: &str) -> NodeFail {
    let detail = truncate(&crate::sanitize_text(detail), 80);
    let head = match kind {
        FailKind::NeedKey => crate::pick_s(zh, "no SSH key configured", "未配置 SSH 密钥"),
        FailKind::HostKey => {
            crate::pick_s(zh, "host fingerprint not in known_hosts", "主机指纹未入库")
        }
        FailKind::KeyPerms => crate::pick_s(
            zh,
            "local private key permissions too open",
            "本机私钥权限过宽",
        ),
        FailKind::Resolve => crate::pick_s(zh, "cannot resolve hostname", "主机名解析失败"),
        FailKind::Unreachable => crate::pick_s(zh, "network unreachable", "网络不可达"),
        FailKind::RemoteCmd => {
            crate::pick_s(zh, "remote ltop missing/too old", "节点 ltop 缺失或过旧")
        }
        FailKind::BadSnapshot => {
            crate::pick_s(zh, "not a schema-v1 snapshot", "不是 schema v1 快照")
        }
        FailKind::TooBig => crate::pick_s(zh, "output over the 8 MiB cap", "输出超过 8 MiB 上限"),
        FailKind::Auth => crate::pick_s(zh, "serve token mismatch", "serve token 不一致"),
        FailKind::Overloaded => crate::pick_s(zh, "node serve overloaded", "节点 serve 过载"),
        FailKind::Timeout => crate::pick_s(zh, "pull timed out", "拉取超时"),
        FailKind::Other => crate::pick_s(zh, "pull failed", "拉取失败"),
    };
    let hint = match kind {
        FailKind::NeedKey => Some(format!(
            "{} `ltop fleet setup {target}` {}",
            crate::pick_s(zh, "run", "运行"),
            crate::pick_s(zh, "to install a key", "配置公钥"),
        )),
        FailKind::HostKey => Some(format!(
            "{} `ssh {target}` {}",
            crate::pick_s(zh, "connect once manually with", "先手动跑一次"),
            crate::pick_s(zh, "and confirm the fingerprint", "确认指纹"),
        )),
        FailKind::KeyPerms => Some(crate::pick_s(
            zh,
            "chmod 600 the private key",
            "对私钥 chmod 600",
        )),
        FailKind::Auth => Some(crate::pick_s(
            zh,
            "compare `token <node>` in fleet.conf with the node's ~/.local/state/ltop/serve-token",
            "核对 fleet.conf 的 `token <节点>` 与节点 ~/.local/state/ltop/serve-token",
        )),
        FailKind::RemoteCmd => Some(if detail.is_empty() {
            crate::pick_s(
                zh,
                "need >= 0.2.3; use --cmd with a full path",
                "需 >= 0.2.3;用 --cmd 给全路径",
            )
        } else {
            crate::pick_s(
                zh,
                &format!("need >= 0.2.3; use --cmd with a full path ({detail})"),
                &format!("需 >= 0.2.3;用 --cmd 给全路径({detail})"),
            )
        }),
        _ if detail.is_empty() => None,
        _ => Some(detail),
    };
    NodeFail { head, hint }
}

/// 分类 → 一句可操作的本地化提示(`fail_parts` 的整行形态)
pub fn fail_text(zh: bool, kind: FailKind, target: &str, detail: &str) -> String {
    fail_parts(zh, kind, target, detail).text()
}

/// 失败样本(只有分类短语、没有提示——测试与简单路径用)
#[cfg(test)]
pub fn failed(target: &str, error: String) -> NodeSample {
    failed_parts(
        target,
        NodeFail {
            head: error,
            hint: None,
        },
    )
}

/// 带分类 + 提示的失败样本(轮询主路径)
pub fn failed_parts(target: &str, fail: NodeFail) -> NodeSample {
    NodeSample {
        target: target.to_string(),
        hostname: String::new(),
        rx: 0.0,
        tx: 0.0,
        procs: 0,
        conns: 0,
        top: None,
        latency_ms: None,
        degraded: None,
        error: Some(fail),
    }
}

/// 从一台节点的 schema v1 快照聚合出样本(纯函数,双平台可测)
pub fn aggregate(target: &str, snap: &Snapshot, latency_ms: u64) -> NodeSample {
    let mut rx = 0.0;
    let mut tx = 0.0;
    // bond/bridge 的成员口与主口共享同一 MAC、上报同一份计数器(同一批
    // 字节出现在 2-3 个接口上);schema v1 没有 slave 标记(节点可以低到
    // 0.2.3),管理机侧只能按"同 MAC + 同速率"把镜像口去重。只对非零
    // 速率生效:一堆闲置口的 0 互不影响本就为零的和
    let mut counted: Vec<(&str, u64, u64)> = Vec::new();
    for i in &snap.net.interfaces {
        if i.name == "lo" {
            continue;
        }
        if !i.rx_bps.is_finite() || !i.tx_bps.is_finite() {
            continue;
        }
        let key = (i.rx_bps.to_bits(), i.tx_bps.to_bits());
        // 登记条件是"有流量"(任一方向非零):只看 rx 的话,上传-only
        // 窗口(rx=0/tx>0)的口不进表,它的镜像口会把 tx 重复计一次
        if (i.rx_bps > 0.0 || i.tx_bps > 0.0) && !i.mac.is_empty() {
            let dup = counted
                .iter()
                .any(|(m, r, t)| *m == i.mac && (*r, *t) == key);
            if dup {
                continue;
            }
            counted.push((&i.mac, key.0, key.1));
        }
        rx += i.rx_bps;
        tx += i.tx_bps;
    }
    if !rx.is_finite() {
        rx = 0.0;
    }
    if !tx.is_finite() {
        tx = 0.0;
    }
    let top = snap
        .procs
        .iter()
        .max_by(|a, b| {
            (a.net_bps_recv + a.net_bps_sent).total_cmp(&(b.net_bps_recv + b.net_bps_sent))
        })
        .map(|p| TopProc {
            name: p.name.clone(),
            pid: Some(p.pid),
            bps: p.net_bps_recv + p.net_bps_sent,
        });
    NodeSample {
        target: target.to_string(),
        hostname: snap.meta.hostname.clone(),
        rx,
        tx,
        procs: snap.procs.len(),
        conns: snap.conns.len(),
        top,
        latency_ms: Some(latency_ms),
        degraded: snap.meta.conn_degraded.clone(),
        error: None,
    }
}

/// 语义化版本比较:"0.2.9" / "0.3.0-beta" 都可。两段版本("0.2")比不了
/// patch 档——setup 的探针刚验证过 `--json` 能用,不据此冤枉它过旧;
/// 解析不了的("unknown")返回 false(setup doctor 用,不据此硬失败)
pub fn version_at_least(v: &str, major: u32, minor: u32, patch: u32) -> bool {
    let core = v.split(['-', '+']).next().unwrap_or("");
    let segs: Vec<Option<u32>> = core.split('.').map(|p| p.parse::<u32>().ok()).collect();
    if segs.is_empty() || segs.iter().any(|p| p.is_none()) {
        return false;
    }
    if segs.len() < 3 {
        return true;
    }
    let at = |i: usize| segs[i].unwrap_or(0);
    (at(0), at(1), at(2)) >= (major, minor, patch)
}

/// 定长截断(按字符,不动多字节中间)
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    //! 程序化构造 schema v1 快照(测试与将来的 UI 测试共用)
    use crate::snapshot::*;

    pub fn snap(name: &str, rx: f64, tx: f64) -> Snapshot {
        Snapshot {
            schema: SCHEMA,
            meta: Meta {
                hostname: name.to_string(),
                ts: 1,
                version: "0.2.13".into(),
                os: "linux".into(),
                arch: "aarch64".into(),
                udp_helper: false,
                conn_degraded: None,
            },
            net: NetSnapshot {
                selected: "en0".into(),
                interfaces: vec![IfaceSnapshot {
                    name: "en0".into(),
                    operstate: "up".into(),
                    speed_mbps: None,
                    duplex: None,
                    mac: "aa:aa".into(),
                    addresses: vec![],
                    rx_bps: rx,
                    tx_bps: tx,
                    session_rx: 0,
                    session_tx: 0,
                    alive_rx: 0,
                    alive_tx: 0,
                }],
            },
            lan: LanSnapshot {
                subnets: vec![],
                gateways: vec![],
                neighbours: vec![],
            },
            disk: DiskSnapshot {
                devices: vec![],
                session_read: 0,
                session_write: 0,
            },
            conns: vec![ConnSnapshot {
                proto: "tcp".into(),
                local: "127.0.0.1:1".into(),
                remote: "127.0.0.1:2".into(),
                state: "ESTAB".into(),
                process: Some("top".into()),
                pid: Some(1),
                user: "u".into(),
                inode: 1,
                bytes_recv: 0,
                bytes_sent: 0,
                bps_recv: rx,
                bps_sent: 0.0,
            }],
            procs: vec![ProcSnapshot {
                pid: 1,
                name: "top".into(),
                net_recv: 0,
                net_sent: 0,
                net_bps_recv: rx,
                net_bps_sent: 0.0,
                udp_recv: 0,
                udp_sent: 0,
                disk_read: 0,
                disk_written: 0,
                disk_bps_read: 0.0,
                disk_bps_written: 0.0,
                alive: true,
            }],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 聚合口径:lo 不计入,rx/tx 合计,最活跃进程取收发速率和最大者
    #[test]
    fn aggregates_rates_and_top_talker() {
        let mut s = fixture::snap("node-a", 100.0, 50.0);
        // 追加 lo 行:不得计入合计
        let lo: Snapshot = fixture::snap("x", 9999.0, 9999.0);
        let lo_iface = lo.net.interfaces.into_iter().map(|mut i| {
            i.name = "lo".into();
            i
        });
        s.net.interfaces.extend(lo_iface);
        let n = aggregate("a@h", &s, 12);
        assert_eq!(n.hostname, "node-a");
        assert_eq!(n.rx, 100.0, "lo 不得计入");
        assert_eq!(n.tx, 50.0);
        assert_eq!(n.procs, 1);
        assert_eq!(n.latency_ms, Some(12));
        assert_eq!(n.top.as_ref().map(|t| t.name.as_str()), Some("top"));
        assert_eq!(
            n.top.as_ref().and_then(|t| t.pid),
            Some(1),
            "pid 供 c 键拼 kill 命令"
        );
    }

    /// 两节点样本互不串扰(聚合是逐快照的)
    #[test]
    fn nodes_stay_independent() {
        let a = aggregate("a", &fixture::snap("node-a", 1.0, 1.0), 1);
        let b = aggregate("b", &fixture::snap("node-b", 500.0, 500.0), 2);
        assert_eq!(a.rx, 1.0);
        assert_eq!(b.rx, 500.0);
    }

    #[test]
    fn classifies_auth_and_network_failures() {
        assert_eq!(
            classify("user@air: Permission denied (publickey).", Some(255)),
            FailKind::NeedKey
        );
        assert_eq!(
            classify("Host key verification failed.", Some(255)),
            FailKind::HostKey
        );
        assert_eq!(
            classify(
                "@@@@@@ WARNING: UNPROTECTED PRIVATE KEY FILE! @@@@@@",
                Some(255)
            ),
            FailKind::KeyPerms
        );
        assert_eq!(
            classify(
                "ssh: Could not resolve hostname nas: Name or service not known",
                Some(255)
            ),
            FailKind::Resolve
        );
        assert_eq!(
            classify(
                "ssh: connect to host 10.0.0.9 port 22: Connection refused",
                Some(255)
            ),
            FailKind::Unreachable
        );
        assert_eq!(
            classify(
                "ssh: connect to host air port 22: Operation timed out",
                Some(255)
            ),
            FailKind::Unreachable,
            "macOS 的 connect 超时文案也要归到网络不可达"
        );
        assert_eq!(
            classify("bash: ltop: command not found", Some(127)),
            FailKind::RemoteCmd
        );
        assert_eq!(
            classify("error: unexpected argument '--json' found", Some(2)),
            FailKind::RemoteCmd
        );
        // ssh -W 隧道开不出来:OpenSSH 原文是小写(只有这一行时也归网络不可达)
        assert_eq!(
            classify(
                "stdio forwarding request failed: Session open refused by peer",
                Some(255)
            ),
            FailKind::Unreachable,
            "小写 stdio 文案(OpenSSH 原文)不许落进 pull failed"
        );
        assert_eq!(classify("", Some(1)), FailKind::Other);
    }

    #[test]
    fn fail_text_is_actionable_not_raw() {
        let t = fail_text(
            true,
            FailKind::NeedKey,
            "air",
            "\x1b[31mevil\x1b[0m noise that is quite long and should be cut off",
        );
        assert!(t.contains("fleet setup air"), "指路 setup: {t}");
        assert!(!t.contains('\x1b'), "不得回显控制符");
        let en = fail_text(false, FailKind::HostKey, "nas", "");
        assert!(en.contains("ssh nas"));
        // 可带 detail 的类别:长文本截断且剥控制符
        let long = fail_text(
            true,
            FailKind::Other,
            "x",
            "\x1b[31mnoise that keeps going and going well past the eighty character truncation boundary for sure",
        );
        assert!(long.contains('…'), "长 detail 截断: {long}");
        assert!(!long.contains('\x1b'));
    }

    #[test]
    fn version_comparison() {
        assert!(version_at_least("0.2.9", 0, 2, 3));
        assert!(version_at_least("0.3.0-beta", 0, 2, 3));
        assert!(!version_at_least("0.2.2", 0, 2, 3));
        assert!(!version_at_least("0.1.9", 0, 2, 3));
        // 两段版本比不了 patch 档:探针刚验证过 --json 能用,不冤枉
        assert!(
            version_at_least("0.2", 0, 2, 3),
            "两段版本不许误报过旧(setup 的警告靠它)"
        );
        // 完全解析不了的照旧 false
        assert!(!version_at_least("unknown", 0, 2, 3));
        assert!(version_at_least("1.0", 0, 2, 3));
    }

    #[test]
    fn truncate_keeps_multibyte_intact() {
        let t = truncate("节点超时了请检查网络", 5);
        assert!(t.ends_with('…'));
        assert_eq!(t.chars().count(), 6);
        assert_eq!(truncate("short", 10), "short");
    }

    #[test]
    fn aggregate_dedupes_mirrored_interfaces_and_ignores_non_finite() {
        let mut s = fixture::snap("n", 100.0, 50.0);
        // bond/bridge 镜像口:同 MAC、同一份计数器 → 同一批字节不能算两遍
        s.net.interfaces.push(crate::snapshot::IfaceSnapshot {
            name: "bond0".into(),
            operstate: "up".into(),
            speed_mbps: None,
            duplex: None,
            mac: "aa:aa".into(),
            addresses: vec![],
            rx_bps: 100.0,
            tx_bps: 50.0,
            session_rx: 0,
            session_tx: 0,
            alive_rx: 0,
            alive_tx: 0,
        });
        // 与 en0 无关的另一块网卡:照常计入
        s.net.interfaces.push(crate::snapshot::IfaceSnapshot {
            name: "eth1".into(),
            operstate: "up".into(),
            speed_mbps: None,
            duplex: None,
            mac: "bb:bb".into(),
            addresses: vec![],
            rx_bps: 7.0,
            tx_bps: 3.0,
            session_rx: 0,
            session_tx: 0,
            alive_rx: 0,
            alive_tx: 0,
        });
        // 非有限值(理论可达):不进合计,inf 不许污染走线
        s.net.interfaces.push(crate::snapshot::IfaceSnapshot {
            name: "weird".into(),
            operstate: "up".into(),
            speed_mbps: None,
            duplex: None,
            mac: "cc:cc".into(),
            addresses: vec![],
            rx_bps: f64::INFINITY,
            tx_bps: 0.0,
            session_rx: 0,
            session_tx: 0,
            alive_rx: 0,
            alive_tx: 0,
        });
        let n = aggregate("t", &s, 1);
        assert_eq!(n.rx, 107.0, "镜像口去重后 = en0 + eth1");
        assert_eq!(n.tx, 53.0);
    }

    #[test]
    fn aggregate_dedupes_mirrored_interfaces_with_one_silent_direction() {
        // 上传-only 窗口:主口 rx=0/tx>0,镜像口同 MAC 同速率——去重门
        // 若只看 rx,镜像口进不了表,tx 被计两遍(评审轮 4 实指)
        let mut s = fixture::snap("n", 0.0, 50.0);
        s.net.interfaces[0].rx_bps = 0.0;
        s.net.interfaces[0].mac = "aa:aa".into();
        s.net.interfaces.push(crate::snapshot::IfaceSnapshot {
            name: "bond0".into(),
            operstate: "up".into(),
            speed_mbps: None,
            duplex: None,
            mac: "aa:aa".into(),
            addresses: vec![],
            rx_bps: 0.0,
            tx_bps: 50.0,
            session_rx: 0,
            session_tx: 0,
            alive_rx: 0,
            alive_tx: 0,
        });
        let n = aggregate("t", &s, 1);
        assert_eq!(n.rx, 0.0);
        assert_eq!(n.tx, 50.0, "tx 只算一份,镜像口不得重复");
    }
}
