//! fleet 拉取层:每节点一个 ssh 子进程拉 `ltop --json`。
//!
//! 三条硬规矩(0.2.8 nettop 教训在 fleet 尺度的应用):
//! 1. BatchMode:密钥不通立刻失败,绝不挂住等密码;
//! 2. 超时必须 kill 子进程——超时后孤儿 ssh 会越积越多;
//! 3. stdout/stderr 与等待并发读,管道写满不会反过来卡死子进程。
//!
//! ControlMaster(auto + ControlPersist)让后续轮次复用已认证连接,
//! 每轮成本从完整握手降到毫秒级;socket 放 XDG_RUNTIME_DIR(0700)。
//! mac 没有 XDG_RUNTIME_DIR 时回落 TMPDIR(/var/folders/…/T,同样是
//! 每用户 0700 的目录,socket 0600)。

use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::cfg::{NodeCfg, Transport, DEFAULT_CMD};
use super::model::{aggregate, classify, fail_parts, failed_parts, FailKind, NodeFail, NodeSample};
use crate::snapshot::Snapshot;

/// 一轮拉取的结果:成功是 JSON 文本,失败是分类 + 已本地化的话术
pub enum Fetch {
    Ok {
        text: String,
    },
    /// 分类短语 + 可操作提示(已本地化、已 sanitize、已截断);类别已揉进话术
    Fail {
        fail: NodeFail,
    },
}

/// 一轮拉取的完整产物:聚合样本 + 原始快照(失败轮 raw=None)
pub struct NodeRound {
    pub sample: NodeSample,
    pub raw: Option<Snapshot>,
}

/// 解析远端快照:schema 的**值**也要对上(serde 只验形状,`"schema": 999`
/// 会照单全收,BadSnapshot 的"不是 schema v1 快照"名不副实)
fn parse_snapshot(text: &str) -> anyhow::Result<Snapshot> {
    let snap: Snapshot = serde_json::from_str(text)?;
    if snap.schema != crate::snapshot::SCHEMA {
        anyhow::bail!(
            "unsupported schema {} (want {})",
            snap.schema,
            crate::snapshot::SCHEMA
        );
    }
    Ok(snap)
}

/// serve 的 http 错误 → 失败分类(纯函数,测试钉住):401/403 是
/// token 不对,5xx 是节点过载/降级(快照本身没坏,别把人引去查 schema),
/// 其余按坏快照
fn classify_http_err(e: &str) -> FailKind {
    // 状态号精确解析:前缀匹配会把 4010-4019/4030-4039 这类敌意状态
    // 也归成 Auth(评审轮 9);8 MiB 封顶按 ssh 拉取端的 TooBig 口径
    if let Some(n) = e
        .strip_prefix("http status ")
        .and_then(|rest| rest.parse::<u16>().ok())
    {
        return match n {
            401 | 403 => FailKind::Auth,
            500..=599 => FailKind::Overloaded,
            _ => FailKind::BadSnapshot,
        };
    }
    if e.contains("exceeds the") {
        FailKind::TooBig
    } else {
        FailKind::BadSnapshot
    }
}

/// Auth 的 detail 为空(提示行自含指引);其余把状态行带出去
fn classify_detail(kind: FailKind, e: &str) -> String {
    match kind {
        FailKind::Auth => String::new(),
        _ => e.to_string(),
    }
}

/// 拉取并聚合成样本(轮询主路径;延迟 = 管理机侧从发起到收到输出)。
/// `stop` = UI 退出旗标:置位即 kill 子进程立刻收刀,不等这一轮跑满
/// (否则按 q 后画面冻到本轮结束,实测节点可达挂住时最长到 timeout)。
pub fn pull(
    target: &str,
    cmd: &str,
    timeout: Duration,
    master: bool,
    zh: bool,
    stop: Option<&AtomicBool>,
) -> NodeRound {
    let start = Instant::now();
    match run_ssh(target, cmd, timeout, master, stop) {
        Fetch::Ok { text } => {
            let latency_ms = start.elapsed().as_millis() as u64;
            match parse_snapshot(&text) {
                Ok(snap) => NodeRound {
                    sample: aggregate(target, &snap, latency_ms),
                    raw: Some(snap),
                },
                Err(e) => NodeRound {
                    sample: failed_parts(
                        target,
                        fail_parts(zh, FailKind::BadSnapshot, target, &e.to_string()),
                    ),
                    raw: None,
                },
            }
        }
        Fetch::Fail { fail } => NodeRound {
            sample: failed_parts(target, fail),
            raw: None,
        },
    }
}

/// 按节点的传输方式拉一轮:ssh(远端跑 `ltop --json`,默认)或 http
/// (节点常驻 `ltop serve`,管理机经 `ssh -W` 隧道取 /json)
pub fn pull_node(
    n: &NodeCfg,
    timeout: Duration,
    master: bool,
    zh: bool,
    stop: Option<&AtomicBool>,
) -> NodeRound {
    match n.transport {
        Transport::Ssh => pull(
            &n.target,
            n.cmd.as_deref().unwrap_or(DEFAULT_CMD),
            timeout,
            master,
            zh,
            stop,
        ),
        Transport::Http => pull_http(n, timeout, master, stop),
    }
}

/// http 传输:spawn `ssh -W 127.0.0.1:<port> <target>`——stdio 就是节点上
/// serve 的 TCP 连接。写 GET 请求、关写端,再照常等响应(同一套截止
/// 时间/kill/8MiB 封顶纪律)。serve 的快照常驻就绪,拉取即时返回
pub fn pull_http(
    n: &NodeCfg,
    timeout: Duration,
    master: bool,
    stop: Option<&AtomicBool>,
) -> NodeRound {
    let start = Instant::now();
    let zh = crate::cli_lang_zh();
    let token = n.token.clone().unwrap_or_default();
    let args = ssh_args_tunnel(&n.target, n.port, master, &control_path(&n.target));
    let mut child = match piped_command("ssh", &args).stdin(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => {
            return NodeRound {
                sample: failed_parts(
                    &n.target,
                    fail_parts(zh, FailKind::Other, &n.target, &format!("ssh: {e}")),
                ),
                raw: None,
            }
        }
    };
    // 写 GET(几十字节,管道缓冲足够)→ 关写端:serve 读到 EOF 视为
    // 请求结束,响应后关闭连接
    if let Some(mut w) = child.stdin.take() {
        let _ = crate::httpwire::write_request(&mut w, &token);
        drop(w);
    }
    let (status, timed_out, out, err) = wait_capped(&mut child, timeout, stop);
    let stderr = String::from_utf8_lossy(&err).into_owned();
    if timed_out {
        return NodeRound {
            sample: failed_parts(
                &n.target,
                fail_parts(
                    zh,
                    FailKind::Timeout,
                    &n.target,
                    &crate::pick_s(
                        zh,
                        &format!("no response within {}s", timeout.as_secs()),
                        &format!("{}s 内无响应", timeout.as_secs()),
                    ),
                ),
            ),
            raw: None,
        };
    }
    match status {
        Some(st) if st.success() => match crate::httpwire::read_response(&out) {
            Err(e) => {
                let kind = classify_http_err(&e);
                NodeRound {
                    sample: failed_parts(
                        &n.target,
                        fail_parts(zh, kind, &n.target, &classify_detail(kind, &e)),
                    ),
                    raw: None,
                }
            }
            Ok(body) => match parse_snapshot(&String::from_utf8_lossy(&body)) {
                Ok(snap) => NodeRound {
                    sample: aggregate(&n.target, &snap, start.elapsed().as_millis() as u64),
                    raw: Some(snap),
                },
                Err(e) => NodeRound {
                    sample: failed_parts(
                        &n.target,
                        fail_parts(zh, FailKind::BadSnapshot, &n.target, &e.to_string()),
                    ),
                    raw: None,
                },
            },
        },
        Some(st) => NodeRound {
            sample: failed_parts(
                &n.target,
                fail_parts(
                    zh,
                    classify(&stderr, st.code()),
                    &n.target,
                    stderr.lines().next().unwrap_or(""),
                ),
            ),
            raw: None,
        },
        None => NodeRound {
            sample: failed_parts(
                &n.target,
                fail_parts(zh, FailKind::Other, &n.target, "ssh wait failed"),
            ),
            raw: None,
        },
    }
}

/// 组 ssh 隧道参数(纯函数):`ssh -W 127.0.0.1:<port> <target>`——stdio
/// 直连节点上 serve 的监听口。与 ssh_args 同一套硬规矩(密钥专用/无转发/
/// 无 TTY/无 LocalCommand),不加远端命令。-W 必须排在目标**之前**,目标
/// 只出现一次(旧版 `… -T <target> -W <addr> <target>` 把目标排在了 -W
/// 前面还带了两份,靠 OpenSSH 的 GNU-getopt 选项重排才侥幸能用)
pub fn ssh_args_tunnel(target: &str, port: u16, master: bool, control_path: &str) -> Vec<String> {
    let mut v = ssh_args(target, "", master, control_path);
    v.pop(); // ssh_args 尾部的 cmd 槽(隧道不带远端命令)
    v.pop(); // ssh_args 尾部的目标(按 -W 的语法重新排)
    v.push("-W".into());
    v.push(format!("127.0.0.1:{port}"));
    v.push(target.into());
    v
}

/// 组 ssh 参数(纯函数,测试钉住行为;cmd 是独立 argv,永不过 shell 拼接)
pub fn ssh_args(target: &str, cmd: &str, master: bool, control_path: &str) -> Vec<String> {
    let mut v = vec![
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ConnectTimeout=5".into(),
        // 只读快照用不着的能力一律关掉,不吃用户 ssh 配置里的宽松项:
        // 不转发 agent(节点被攻破也拿不到管理机上的其他身份)、不开任何
        // 端口/X11 转发、不跑配置里的 LocalCommand、不要 TTY
        "-o".into(),
        "ForwardAgent=no".into(),
        "-o".into(),
        "ClearAllForwardings=yes".into(),
        "-o".into(),
        "PermitLocalCommand=no".into(),
        "-T".into(),
    ];
    if master {
        v.extend([
            "-o".into(),
            "ControlMaster=auto".into(),
            "-o".into(),
            format!("ControlPath={control_path}"),
            "-o".into(),
            "ControlPersist=600".into(),
        ]);
    }
    v.push(target.into());
    v.push(cmd.into());
    v
}

/// ControlMaster socket 路径:运行时目录优先,回落 tmp;按 target 哈希隔离
pub fn control_path(target: &str) -> String {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut h: u64 = 0xcbf29ce484222325;
    for b in target.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    base.join(format!("ltop-fleet-{h:x}")).display().to_string()
}

/// 子进程装配:stdin 接 /dev/null,stdout/stderr 走管道。stdin 这一条是
/// 硬规矩——不接的话 ssh 为了转发远端 stdin 会去读终端,与 TUI 抢同一个
/// tty 的输入:轮询在飞时的按键被它吃掉(实测连按四次方向键只生效一次)
fn piped_command(bin: &str, args: &[String]) -> Command {
    let mut c = Command::new(bin);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

/// 真正跑一轮 ssh:spawn → 并发读管道 → 带截止时间的等待,超时或
/// stop 置位即 kill
fn run_ssh(
    target: &str,
    cmd: &str,
    timeout: Duration,
    master: bool,
    stop: Option<&AtomicBool>,
) -> Fetch {
    let args = ssh_args(target, cmd, master, &control_path(target));
    let child = piped_command("ssh", &args).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            return Fetch::Fail {
                fail: fail_parts(
                    crate::cli_lang_zh(),
                    FailKind::Other,
                    target,
                    &format!("ssh: {e}"),
                ),
            }
        }
    };
    let (status, timed_out, out, err) = wait_capped(&mut child, timeout, stop);
    // 读端 8 MiB 封顶后截断的 JSON 必然解析失败,报"不是快照"会把人引去
    // 查 schema——真正的原因是 --cmd 在快照之外还打印了东西
    if out.len() as u64 >= MAX_PULL_BYTES {
        return Fetch::Fail {
            fail: fail_parts(
                crate::cli_lang_zh(),
                FailKind::TooBig,
                target,
                &crate::pick_s(
                    crate::cli_lang_zh(),
                    "is --cmd printing more than one JSON snapshot?",
                    "--cmd 是不是在快照之外还打印了东西?",
                ),
            ),
        };
    }
    let stdout = String::from_utf8_lossy(&out).into_owned();
    let stderr = String::from_utf8_lossy(&err).into_owned();
    let zh = crate::cli_lang_zh();
    if timed_out {
        return Fetch::Fail {
            fail: fail_parts(
                zh,
                FailKind::Timeout,
                target,
                &crate::pick_s(
                    zh,
                    &format!("no response within {}s", timeout.as_secs()),
                    &format!("{}s 内无响应", timeout.as_secs()),
                ),
            ),
        };
    }
    match status {
        Some(st) if st.success() => Fetch::Ok { text: stdout },
        Some(st) => {
            let kind = classify(&stderr, st.code());
            let first = stderr.lines().next().unwrap_or("");
            Fetch::Fail {
                fail: fail_parts(zh, kind, target, first),
            }
        }
        None => Fetch::Fail {
            fail: fail_parts(zh, FailKind::Other, target, "ssh wait failed"),
        },
    }
}

/// 单路输出上限(对齐仓库其他读端的 8MB 口径):快照实际 ~30KB,
/// --cmd 配错时多大输出都不许灌爆内存
const MAX_PULL_BYTES: u64 = 8 * 1024 * 1024;

/// 带截止时间的子进程等待:两个读线程吃管道,主线程轮询 try_wait,
/// 到点或 stop 置位即 kill + wait(子进程死了管道自然 EOF,读线程
/// 随即收尾)。返回 (退出状态, 是否超时, stdout, stderr)。轮询步长
/// 8ms——ms 列的口径是"从发起到发现退出",步长就是量化误差(http
/// 拉取实际 4ms 时,30ms 步长会把它显示成 ~31ms)
pub(crate) fn wait_capped(
    child: &mut Child,
    timeout: Duration,
    stop: Option<&AtomicBool>,
) -> (Option<ExitStatus>, bool, Vec<u8>, Vec<u8>) {
    let (tx_out, rx_out) = mpsc::channel();
    let (tx_err, rx_err) = mpsc::channel();
    if let Some(s) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut s = s.take(MAX_PULL_BYTES);
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            let _ = tx_out.send(buf);
        });
    }
    if let Some(s) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut s = s.take(MAX_PULL_BYTES);
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            let _ = tx_err.send(buf);
        });
    }
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None)
                if stop.is_some_and(|s| s.load(Ordering::Relaxed))
                    || Instant::now() >= deadline =>
            {
                timed_out = true;
                let _ = child.kill();
                break child.wait().ok();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(8)),
            Err(_) => break None,
        }
    };
    // 子进程已死(或被杀),管道写端关闭,读线程必然很快返回
    // 正常退出:数据要等全(EOF 很快);kill 收场(超时/stop):输出
    // 本来就不要了,而 ssh 死后 stderr 的写端要等远端拆完通道才关
    // (实测 ~0.7s),不能让它拖着收尾——短等一下就放弃。读线程最终
    // 会随 EOF 自己结束,不占锁
    let cap = if timed_out {
        Duration::from_millis(150)
    } else {
        Duration::from_secs(5)
    };
    let out = rx_out.recv_timeout(cap).unwrap_or_default();
    let err = rx_err.recv_timeout(cap).unwrap_or_default();
    (status, timed_out, out, err)
}

/// setup doctor 需要拿一次原始文本(不走聚合;setup 没有 UI,无 stop)
pub fn pull_raw(target: &str, cmd: &str, timeout: Duration, master: bool) -> Fetch {
    run_ssh(target, cmd, timeout, master, None)
}

#[cfg(test)]
mod tests {
    #[test]
    fn http_error_classification_matches_serve_semantics() {
        use super::classify_http_err;
        use super::FailKind;
        // 401/403 = token 不对(提示行自含指引,detail 留空)
        assert_eq!(classify_http_err("http status 401"), FailKind::Auth);
        assert_eq!(classify_http_err("http status 403"), FailKind::Auth);
        // 5xx = 节点过载/降级——快照没坏,不把人引去查 schema
        assert_eq!(classify_http_err("http status 503"), FailKind::Overloaded);
        assert_eq!(classify_http_err("http status 500"), FailKind::Overloaded);
        // 其余(404/畸形响应)按坏快照
        assert_eq!(classify_http_err("http status 404"), FailKind::BadSnapshot);
        assert_eq!(classify_http_err("unexpected body"), FailKind::BadSnapshot);
        assert!(super::classify_detail(FailKind::Auth, "http status 401").is_empty());
        assert_eq!(
            super::classify_detail(FailKind::Overloaded, "http status 503"),
            "http status 503"
        );
    }

    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn spawned_children_never_inherit_stdin() {
        // 同一套装配(只换程序):子进程的 stdin 必须是 /dev/null——继承终端
        // 的话 ssh 会转发远端 stdin,把 TUI 的按键吃掉
        let out = piped_command("sh", &["-c".into(), "readlink /proc/self/fd/0".into()])
            .output()
            .unwrap();
        let fd0 = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert_eq!(fd0, "/dev/null", "子进程 stdin 被接到了别处");
    }

    #[test]
    fn ssh_args_shape() {
        let plain = ssh_args("air", "ltop --json", false, "/x/sock");
        assert_eq!(
            plain,
            vec![
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=5",
                "-o",
                "ForwardAgent=no",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "PermitLocalCommand=no",
                "-T",
                "air",
                "ltop --json"
            ]
        );
        for must in [
            "ForwardAgent=no",
            "ClearAllForwardings=yes",
            "PermitLocalCommand=no",
            "-T",
            "BatchMode=yes",
        ] {
            assert!(plain.contains(&must.to_string()), "ssh 参数缺 {must}");
        }
        let m = ssh_args("a b", "ltop --json", true, "/x/s1");
        assert!(m.windows(2).any(|w| w == ["ControlMaster=auto", "-o"]));
        assert!(m.iter().any(|a| a == "ControlPath=/x/s1"));
        assert!(m.iter().any(|a| a == "ControlPersist=600"));
        // target 与 cmd 必须是独立 argv(永不过 shell)
        assert_eq!(*m.last().unwrap(), "ltop --json");
        assert!(m.contains(&"a b".to_string()));
    }

    #[test]
    fn control_path_distinguishes_targets() {
        let a = control_path("air");
        let b = control_path("fedora");
        assert_ne!(a, b);
        assert!(a.contains("ltop-fleet-"));
    }

    #[cfg(unix)]
    #[test]
    fn wait_capped_kills_on_deadline() {
        // sleep 直接作为子进程:kill 打在它自己身上,无孤儿
        let mut c = Command::new("sleep")
            .arg("30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sleep");
        let (status, timed_out, _, _) = wait_capped(&mut c, Duration::from_millis(300), None);
        assert!(timed_out);
        assert!(status.is_some(), "kill 后要收回退出状态,不留僵尸");
    }

    #[cfg(unix)]
    #[test]
    fn wait_capped_returns_immediately_when_stop_is_set() {
        use std::sync::atomic::AtomicBool;
        let stop = AtomicBool::new(false);
        let mut c = Command::new("sleep")
            .arg("30")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sleep");
        stop.store(true, Ordering::Relaxed);
        let t0 = Instant::now();
        let (status, timed_out, _, _) = wait_capped(&mut c, Duration::from_secs(30), Some(&stop));
        assert!(timed_out, "stop 置位走 kill 路径");
        assert!(status.is_some(), "kill 后收回退出状态");
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "stop 置位必须立刻返回,不等到 deadline"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_killed_pull_ignores_a_lingering_stderr_holder() {
        // 现实对应:ssh 被杀后,远端拆通道要几百毫秒,stderr 的写端才关。
        // 用一个攥着 stderr 不放的孙子进程模拟(sleep 继承了管道写端,
        // 父进程被杀后 EOF 迟迟不来):kill 收场必须短等就返回,不能干等。
        // 父进程必须活过 wait_capped 的首次轮询(sleep 30 兜底),否则
        // try_wait 先看到退出、走自然退出路径 timed_out=false——kill 路径
        // 只对活着的子进程可达(arm64 CI 装载重,曾抓到过这个窗口)
        let mut c = Command::new("sh")
            .args(["-c", "sleep 5 2>&1 & sleep 30; kill $$"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sh");
        let stop = AtomicBool::new(true);
        let start = Instant::now();
        let (_status, timed_out, out, _) =
            wait_capped(&mut c, Duration::from_secs(30), Some(&stop));
        assert!(timed_out);
        assert!(out.is_empty(), "kill 收场不收数据:{out:?}");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "kill 收场被拖着走:{:?}",
            start.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn wait_capped_returns_output_of_fast_child() {
        let mut c = Command::new("sh")
            .args(["-c", "echo hello"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sh");
        let (status, timed_out, out, _) = wait_capped(&mut c, Duration::from_secs(5), None);
        assert!(!timed_out);
        assert_eq!(status.and_then(|s| s.code()), Some(0));
        assert_eq!(String::from_utf8_lossy(&out).trim(), "hello");
    }

    #[cfg(unix)]
    #[test]
    fn wait_capped_caps_runaway_output() {
        // 20MB 的子进程:读端在 8MiB 封顶停止读取;读端一关,写端
        // 收 SIGPIPE 退出(或到点被 kill)——两条路都不许吃超内存
        let mut c = Command::new("sh")
            .args(["-c", "head -c 20000000 /dev/zero"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn head");
        let start = Instant::now();
        let (_status, _timed_out, out, _) = wait_capped(&mut c, Duration::from_secs(2), None);
        assert!(
            (out.len() as u64) <= MAX_PULL_BYTES,
            "输出必须封顶 8MiB,实得 {}",
            out.len()
        );
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "不许在 deadline 之后才返回"
        );
    }

    #[test]
    fn tunnel_args_are_canonical() {
        let v = ssh_args_tunnel("air", 7777, true, "/x/sock");
        // -W 必须排在目标之前、目标只出现一次(旧版 `-T air -W … air`
        // 靠 OpenSSH 的 GNU-getopt 选项重排才侥幸能用)
        let wpos = v.iter().position(|a| a == "-W").expect("带 -W");
        let hits = v.iter().filter(|a| *a == "air").count();
        assert_eq!(hits, 1, "目标只出现一次: {v:?}");
        let tpos = v.iter().position(|a| a == "air").expect("带目标");
        assert!(wpos < tpos, "-W 在目标之前: {v:?}");
        assert_eq!(v.last().unwrap(), "air");
        assert_eq!(v[tpos - 1], "127.0.0.1:7777");
        // 加固项一个不少
        for must in [
            "BatchMode=yes",
            "ForwardAgent=no",
            "ClearAllForwardings=yes",
            "PermitLocalCommand=no",
        ] {
            assert!(v.contains(&must.to_string()), "缺 {must}: {v:?}");
        }
    }

    #[test]
    fn snapshot_schema_value_is_gated() {
        let mut snap = crate::fleet::model::fixture::snap("h", 1.0, 1.0);
        let text = serde_json::to_string(&snap).unwrap();
        assert!(parse_snapshot(&text).is_ok());
        // serde 只验形状:错的 schema 值必须在解析层拒掉
        snap.schema = 999;
        let text = serde_json::to_string(&snap).unwrap();
        let err = match parse_snapshot(&text) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("错的 schema 值必须被拒"),
        };
        assert!(err.contains("unsupported schema 999"), "{err}");
    }
}
