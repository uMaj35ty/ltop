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
                    .context(crate::pick_s(
                        zh,
                        "ltop serve: --port needs a port number",
                        "ltop serve: --port 需要一个端口号",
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
    let payload: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    sampler(Arc::clone(&payload));

    let addr = std::net::SocketAddr::new(
        bind.parse::<IpAddr>()
            .with_context(|| format!("ltop serve: bad --bind address {bind:?}"))?,
        port,
    );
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

    for stream in listener.incoming() {
        let Ok(mut s) = stream else { continue };
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
        let (token, payload) = (token.clone(), Arc::clone(&payload));
        std::thread::spawn(move || {
            let body = payload.lock().map(|g| g.clone()).unwrap_or_default();
            let served = match body.as_deref() {
                Some(b) => crate::httpwire::serve_one(&mut s, &token, b.as_bytes()),
                // 理论不可达(先预热后 bind);防御性给 503
                None => {
                    crate::httpwire::respond_status(&mut s, 503);
                    crate::httpwire::Served::BadRequest
                }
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
        });
    }
    Ok(())
}

/// 采样线程:与主 TUI 同一个 App/采集器,每 tick 把最新快照预序列化进
/// 共享槽。预热两拍(与 `--json` 同款)后才返回,首个请求就有完整速率
fn sampler(payload: Arc<Mutex<Option<String>>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut app = crate::app::App::new(None);
        let tick = app.tick;
        app.update();
        std::thread::sleep(tick.max(Duration::from_millis(350)));
        app.update();
        loop {
            if let Ok(mut g) = payload.lock() {
                *g = serde_json::to_string(&crate::snapshot::from_app(&app)).ok();
            }
            std::thread::sleep(tick);
            app.update();
        }
    })
}

/// token 文件(0600):不存在则生成 32 位十六进制并打印——只在生成时
/// 打印一次,之后从文件读(不在日志里重复出现)
fn ensure_token(zh: bool) -> Result<String> {
    let path = token_path();
    if let Ok(t) = std::fs::read_to_string(&path) {
        let t = t.trim().to_string();
        if !t.is_empty() {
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
    {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        f.write_all(token.as_bytes())?;
    }
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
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
}
