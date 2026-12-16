//! `ltop serve`:节点本机的只读快照 HTTP 端点(fleet 的第二来源)。
//!
//! 与 SSH 方案的关系:同一份 schema v1 快照、同一条零特权红线。serve 把
//! 节点侧"采样就绪"的成本摊平成常驻(拉取即得,不再等 `ltop --json` 的
//! 两轮采样),规模上是几十台节点时的第二种拉法。默认绑 127.0.0.1——
//! 管理机经 `ssh -W` 隧道取数,防火墙零改动;`--bind` 可以换地址
//! (Tailnet/局域网直连),token 门禁在任何绑定下都不豁免。
//!
//! 安全:token 首启自动生成、落 0600 文件、恒定时间比较;SIGPIPE 必须
//! SIG_IGN(cli_main 为 `| head` 设了 SIG_DFL,继承下来会把断开连接的
//! 客户端变成"杀死整个服务")。

use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};

const DEFAULT_PORT: u16 = 7777;
const TOKEN_FILE: &str = "serve-token";

pub fn run(args: &[String]) -> Result<()> {
    let zh = crate::cli_lang_zh();
    let mut port = DEFAULT_PORT;
    let mut bind = String::from("127.0.0.1");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                port = args
                    .get(i + 1)
                    .and_then(|v| v.parse::<u16>().ok())
                    .filter(|p| *p > 0)
                    .context(crate::pick_s(
                        zh,
                        "ltop serve: --port needs a nonzero port number",
                        "ltop serve: --port 需要一个非零端口号",
                    ))?;
                i += 1;
            }
            "--bind" => {
                bind = args
                    .get(i + 1)
                    .context(crate::pick_s(
                        zh,
                        "ltop serve: --bind needs an address",
                        "ltop serve: --bind 需要一个地址",
                    ))?
                    .clone();
                i += 1;
            }
            "-h" | "--help" => {
                println!("{}", usage());
                return Ok(());
            }
            a if a.starts_with('-') => bail!(
                "{}",
                crate::pick_s(
                    zh,
                    &format!("ltop serve: unknown option {a} (try --help)"),
                    &format!("ltop serve: 未知选项 {a}(试 --help)")
                )
            ),
            a => bail!(
                "{}",
                crate::pick_s(
                    zh,
                    &format!("ltop serve: unexpected argument {a:?}"),
                    &format!("ltop serve: 多余的参数 {a:?}")
                )
            ),
        }
        i += 1;
    }

    // cli_main 为 `ltop --dump | head` 把 SIGPIPE 恢复成了默认(进程死);
    // 服务端不能被一个断开的客户端带走,改为忽略,写端 EPIPE 由调用吞掉
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    let token = ensure_token(zh)?;
    // Arc<String>:连接线程在鉴权前拿到的是引用计数的克隆,不是 38KB
    // 正文的逐字节复制(未鉴权的 memcpy 放大器)
    let payload: Arc<Mutex<Option<Arc<String>>>> = Arc::new(Mutex::new(None));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
    let sampler = sampler(Arc::clone(&payload), ready_tx, zh);
    // 采样线程还活着吗(accept 循环里只报一次,冻住的快照不该无声)
    let sampler_dead = Arc::new(AtomicBool::new(false));

    let addr = std::net::SocketAddr::new(
        bind.parse::<IpAddr>()
            .with_context(|| format!("ltop serve: bad --bind address {bind:?}"))?,
        port,
    );
    // bind 只在首份快照就位后:监听早于数据 = 给管理机一个必然失败的
    // 窗口(预热要两个 tick,实测 ~2.3s;首份就位最迟等 5 秒)
    if ready_rx.recv_timeout(Duration::from_secs(5)).is_err()
        && payload.lock().map(|g| g.is_none()).unwrap_or(true)
    {
        // 采样线程卡死/死掉才走到这:静默地监听一个只会回 503 的端口
        // 会把人引去查网络——把根因喊出来
        eprintln!(
            "{}",
            crate::pick_s(
                zh,
                "WARNING: sampler produced no snapshot within 5s — serving 503 until it does",
                "警告:采样器 5 秒内没有产出快照——在它恢复前只会应答 503",
            )
        );
    }
    let listener =
        TcpListener::bind(addr).with_context(|| format!("ltop serve: cannot bind {addr}"))?;
    if !addr.ip().is_loopback() {
        eprintln!(
            "{}",
            crate::pick_s(
                zh,
                "WARNING: serving on a non-loopback address — the token is the only thing between metrics and the network",
                "警告:正在监听非回环地址——指标与网络之间只隔这一个 token",
            )
        );
    }
    println!(
        "{}",
        crate::pick_s(
            zh,
            &format!(
                "ltop serve: listening on {addr} — GET /json (schema v1); token in {}",
                token_path().display()
            ),
            &format!(
                "ltop serve: 监听 {addr} —— GET /json(schema v1);token 在 {}",
                token_path().display()
            ),
        )
    );
    std::io::stdout().flush().ok();

    // 并发连接上限(节点表 64 台,管理机不会开更多并发;超发的 503 由
    // 本线程自己回,不占连接线程)
    /// busy-503 排水线程的在飞上限(实弹:洪峰下无上限线程 = 放大攻击面)
    const MAX_DRAIN_THREADS: usize = 64;
    static DRAIN_INFLIGHT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    const MAX_CONNS: usize = 64;
    let live = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        // 采样线程死了:快照从此冻住(200 但数据不再更新)——喊一次,
        // 别让节点看起来"活着但永远同一秒"
        if sampler.is_finished() && !sampler_dead.swap(true, Ordering::Relaxed) {
            eprintln!(
                "{}",
                crate::pick_s(
                    zh,
                    "WARNING: sampler thread died — the served snapshot is frozen",
                    "警告:采样线程已死——对外快照从此冻结",
                )
            );
        }
        let Ok(mut s) = stream else {
            // accept 持续失败(fd 耗尽等)必须退避:旧版空转 continue,
            // 实测 EMFILE 下烧满一个核
            std::thread::sleep(Duration::from_millis(25));
            continue;
        };
        let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
        if live.load(Ordering::Relaxed) >= MAX_CONNS {
            // 超限 503 也要先清掉请求头(短时限):不读就回包 = 客户端
            // 只见 RST,连 503 都收不到。read timeout 必须在这里先调短:
            // read_head 的总时限只在两次 read 之间生效,沉默客户端的
            // 首个 read 会阻塞到 socket timeout——不调短的话 accept
            // 线程每条溢出连接被拖满 5s,滴注连接即可把新连接拖死
            // 应答移到短命线程(clone 的 fd):accept 线程立刻回头接客
            // ——串行排水时 70 条溢出连接能把合法客户端拖 3 秒(实弹
            // 实测)。在飞上限防洪峰线程放大;满载/创建失败退回串行
            // 应答(500ms 封顶),绝不阻塞 accept 或 panic 整个 serve
            let inflight = DRAIN_INFLIGHT.fetch_add(1, Ordering::Relaxed);
            if inflight >= MAX_DRAIN_THREADS {
                DRAIN_INFLIGHT.fetch_sub(1, Ordering::Relaxed);
                drop(s);
                continue;
            }
            let drain = match s.try_clone() {
                Ok(c) => c,
                Err(_) => {
                    DRAIN_INFLIGHT.fetch_sub(1, Ordering::Relaxed);
                    drop(s);
                    continue;
                }
            };
            let spawned = std::thread::Builder::new()
                .name("ltop-drain".into())
                .spawn(move || {
                    let mut c = drain;
                    let _ = c.set_read_timeout(Some(Duration::from_millis(500)));
                    crate::httpwire::serve_busy(&mut c);
                    DRAIN_INFLIGHT.fetch_sub(1, Ordering::Relaxed);
                });
            if spawned.is_err() {
                DRAIN_INFLIGHT.fetch_sub(1, Ordering::Relaxed);
                // 回退串行应答(有界 500ms):spawn 失败不许 panic accept
                let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
                crate::httpwire::serve_busy(&mut s);
            }
            continue;
        }
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        live.fetch_add(1, Ordering::Relaxed);
        // 连接线程要自己的句柄与自己的 token/payload 克隆:spawn 或
        // try_clone 失败时闭包连同 move 进去的值一起被丢,回退串行应答
        // 必须用原句柄——busy drain 同款纪律,资源耗尽路径不许 panic accept
        match s.try_clone() {
            Ok(mut conn) => {
                let (t2, p2, l2) = (token.clone(), Arc::clone(&payload), Arc::clone(&live));
                let spawned =
                    std::thread::Builder::new()
                        .name("ltop-conn".into())
                        .spawn(move || {
                            let _dec = DecOnDrop(l2);
                            serve_conn(&mut conn, &t2, &p2, zh);
                        });
                if spawned.is_err() {
                    live.fetch_sub(1, Ordering::Relaxed);
                    serve_conn(&mut s, &token, &payload, zh);
                }
            }
            Err(_) => {
                live.fetch_sub(1, Ordering::Relaxed);
                serve_conn(&mut s, &token, &payload, zh);
            }
        }
    }
    Ok(())
}

/// 连接线程的 live 计数守卫:drop(含 panic 展开)必减
struct DecOnDrop(Arc<AtomicUsize>);
impl Drop for DecOnDrop {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// 一个已 accept 连接的完整应答;连接线程与 spawn/clone 失败的串行
/// 回退共用同一条路(403 日志也在里面)
fn serve_conn(
    s: &mut std::net::TcpStream,
    token: &str,
    payload: &Mutex<Option<Arc<String>>>,
    zh: bool,
) {
    let body = payload.lock().map(|g| g.clone()).unwrap_or_default();
    let served = match body {
        Some(b) => crate::httpwire::serve_one(s, token, b.as_bytes()),
        // 理论不可达(bind 等首份发布);防御路径会把请求头
        // 读干净再回 503(不读就回包 = 客户端只见 RST)
        None => crate::httpwire::serve_unavailable(s),
    };
    if served == crate::httpwire::Served::Forbidden {
        let peer = s
            .peer_addr()
            .map(|p| p.to_string())
            .unwrap_or_else(|_| "?".into());
        eprintln!(
            "{}",
            crate::pick_s(
                zh,
                &format!("ltop serve: 403 (bad token) from {peer}"),
                &format!("ltop serve: 403(token 不对)来自 {peer}"),
            )
        );
    }
}

/// 采样线程:与主 TUI 同一个 App/采集器,每 tick 把最新快照预序列化进
/// 共享槽。预热两拍(与 `--json` 同款)后经 `ready` 通知主线程 bind——
/// 在那之前监听口还不存在,管理机只会拿到连接拒绝(清晰的快速失败),
/// 而不是一个回 503 的空壳
fn sampler(
    payload: Arc<Mutex<Option<Arc<String>>>>,
    ready: std::sync::mpsc::Sender<()>,
    zh: bool,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut app = crate::app::App::new(None);
        let tick = app.tick;
        app.update();
        std::thread::sleep(tick.max(Duration::from_millis(350)));
        app.update();
        // 连接扫描降级状态的变化要出声:headless 节点上这是唯一出口——
        // netlink 被拒/沙箱缺 AF_NETLINK 时快照的 conns 是「已知不完整」
        // 而不是「安静地为零」,管理机侧据此冻结告警而不是假解除
        let mut seen = false;
        let mut degraded = Option::<String>::None;
        loop {
            if let Ok(mut g) = payload.lock() {
                let snap = serde_json::to_string(&crate::snapshot::from_app(&app))
                    .ok()
                    .map(Arc::new);
                let first = g.is_none() && snap.is_some();
                *g = snap;
                if first {
                    let _ = ready.send(());
                }
            }
            let now = app.conn.diag_error.clone();
            // 变化(含恢复)喊话;首读就降级也喊(节点带着坏沙箱启动时
            // 用户该在 journal 第一眼看到)
            let changed = seen && now != degraded;
            let first_bad = !seen && now.is_some();
            if changed || first_bad {
                match &now {
                    Some(e) => eprintln!(
                        "{}",
                        crate::pick_s(
                            zh,
                            &format!(
                                "WARNING: connection scan degraded — served conns are incomplete ({e})"
                            ),
                            &format!("警告:连接扫描降级——对外 conns 不完整({e})"),
                        )
                    ),
                    None => eprintln!(
                        "{}",
                        crate::pick_s(
                            zh,
                            "connection scan recovered — served conns are complete again",
                            "连接扫描已恢复——对外 conns 重新完整",
                        )
                    ),
                }
            }
            degraded = now;
            seen = true;
            std::thread::sleep(tick);
            app.update();
        }
    })
}

/// token 文件(0600):不存在则生成 32 位十六进制并打印——只在生成时
/// 打印一次,之后从文件读(不在日志里重复出现)
fn ensure_token(zh: bool) -> Result<String> {
    ensure_token_at(&token_path(), zh)
}

fn ensure_token_at(path: &std::path::Path, zh: bool) -> Result<String> {
    if let Ok(t) = std::fs::read_to_string(path) {
        let t = t.trim().to_string();
        if !t.is_empty() {
            // 备份恢复/别的工具建的文件可能权限过宽:启动即归一到 0600
            // (与 SECURITY.md "stored 0600" 的承诺对齐)
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            return Ok(t);
        }
    }
    let mut raw = vec![0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut raw))
        .context("read /dev/urandom")?;
    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // 建文件即 0600:token 内容不许先以 0644 落盘再收紧
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
            {
                Ok(f) => Ok(f),
                // 恢复路径:文件在但读不出 token(手工截断过,或上次建
                // 后没写成崩了)——不能让一个空文件把 serve 永久锁死:
                // 0600 截断重写,新 token 打印出来让用户重新分发
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .mode(0o600)
                        .open(path)
                }
                Err(e) => Err(e),
            }
        }
        #[cfg(not(unix))]
        {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(f) => Ok(f),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .open(path)
                }
                Err(e) => Err(e),
            }
        }
    }
    .with_context(|| format!("cannot create or reset token file {}", path.display()))?;
    f.write_all(token.as_bytes())?;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    println!(
        "{}",
        crate::pick_s(
            zh,
            &format!(
                "ltop serve: generated a new token — give it to the manager (fleet.conf: token <node> = {token})"
            ),
            &format!(
                "ltop serve: 已生成新 token——把它配进管理机(fleet.conf:token <节点> = {token})"
            ),
        )
    );
    Ok(token)
}

fn token_path() -> std::path::PathBuf {
    crate::log::log_dir().join(TOKEN_FILE)
}

pub(crate) fn usage() -> &'static str {
    "ltop serve [OPTIONS]      read-only snapshot endpoint for fleet (second source)

OPTIONS:
    --port <N>       TCP port to listen on (default 7777)
    --bind <ADDR>    address to bind (default 127.0.0.1 — manager reaches it
                     over `ssh -W`; use a Tailnet/LAN address only if you
                     accept the token as the sole gate)
    -h, --help       this help"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实 socket 的客户端↔服务端回环:临时端口起 serve 的单连接处理,
    /// 客户端走 write_request/read_response(与 ssh -W 管道同一段代码)
    #[test]
    fn serve_and_client_roundtrip_over_a_real_socket() {
        // 复用 fleet 的 schema v1 快照夹具
        let snap = crate::fleet::model::fixture::snap("serve-e2e", 1.0, 2.0);
        let payload = serde_json::to_string(&snap).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let token = "t0ken-abcdef".to_string();
        let tok = token.clone();
        let body = payload.clone();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let served = crate::httpwire::serve_one(&mut s, &tok, body.as_bytes());
            assert_eq!(served, crate::httpwire::Served::Ok);
        });
        let mut c = std::net::TcpStream::connect(addr).unwrap();
        crate::httpwire::write_request(&mut c, &token).unwrap();
        use std::io::Read as _;
        drop(c.try_clone().unwrap()); // 半关写端:模拟 ssh -W 的 stdin 关闭
        let mut buf = Vec::new();
        c.read_to_end(&mut buf).unwrap();
        let got = crate::httpwire::read_response(&buf).unwrap();
        server.join().unwrap();
        assert_eq!(
            serde_json::from_str::<crate::snapshot::Snapshot>(&String::from_utf8(got).unwrap())
                .unwrap()
                .meta
                .hostname,
            "serve-e2e"
        );
    }

    /// 崩溃/手工截断留下的空 token 文件:恢复成新 token,而不是永久锁死
    #[test]
    fn empty_token_file_is_reset_not_fatal() {
        let dir = std::env::temp_dir().join(format!("ltop-serve-tok-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("serve-token");
        // 建了文件但内容没写成(空)
        std::fs::write(&p, "").unwrap();
        let t = ensure_token_at(&p, false).expect("empty file must be reset, not fatal");
        assert_eq!(t.len(), 32);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), t);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "重写路径也要 0600");
        }
        // 只有空白同样按"无 token"处理
        std::fs::write(&p, "   \n").unwrap();
        let t2 = ensure_token_at(&p, false).unwrap();
        assert_eq!(t2.len(), 32);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), t2);
        // 常规路径:已有内容直接读回,不重写
        std::fs::write(&p, "abcd").unwrap();
        assert_eq!(ensure_token_at(&p, false).unwrap(), "abcd");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
