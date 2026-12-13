//! `ltop fleet setup <target>`:密钥配置 doctor。
//!
//! 安全边界(与 SECURITY.md fleet 段一致):ltop 全程不经手密码——
//! 一次性授权交给 ssh-copy-id 在用户自己的终端里完成(TTY 原样交接,
//! 密码提示是 ssh 自己的);ltop 只做编排、验证与收尾建议。
//! host key 校验永不放松:指纹确认发生在 ssh-copy-id 自己的交互里。

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::{bail, Context, Result};

use super::cfg::DEFAULT_CMD;
use super::model::{fail_text, version_at_least, FailKind};
use super::poll::{pull_raw, wait_capped, Fetch};

const SETUP_TIMEOUT: Duration = Duration::from_secs(20);

/// 本机候选公钥,按偏好排序
fn find_pubkey() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let ssh = PathBuf::from(home).join(".ssh");
    let preferred = ["id_ed25519.pub", "id_ecdsa.pub", "id_rsa.pub"];
    for name in preferred {
        let p = ssh.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    // 其余 *.pub 兜底(如 sk-*.pub)
    let mut others: Vec<PathBuf> = std::fs::read_dir(&ssh)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().map(|x| x == "pub").unwrap_or(false))
        .collect();
    others.sort();
    others.into_iter().next()
}

/// ssh-copy-id 参数(纯函数)。-i 必须带:不带时它装 agent 里的全部
/// 密钥(有 agent 时)或 mtime 最新的 id*.pub,和 find_pubkey 选出的
/// 不是同一把——第 ④ 步打印的 force-command 行就会锁错钥匙
fn copy_id_args(pubkey: &std::path::Path, target: &str) -> Vec<String> {
    vec![
        "-i".into(),
        pubkey.display().to_string(),
        target.to_string(),
    ]
}

/// 远端 `command -v ltop` 输出 → 可进 authorized_keys 的路径(纯函数):
/// 只收 [A-Za-z0-9._/+-]。这一行会被用户复制进节点的 shell,含引号/
/// 空白/控制符的输出一律视为解析失败,回落警告路径
fn safe_remote_path(p: &str) -> Option<String> {
    let p = p.trim();
    (!p.is_empty()
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '_' | '+' | '-')))
    .then(|| p.to_string())
}

/// 打印给用户复制粘贴的 shell 行里,target 一律过这一道:常见 target
/// 字符集直通,其余(空白/$/引号/! 等对 shell 有意的字符)套单引号壳
/// ——`'` 之外单引号内的 $/反引号全部失效
fn shell_quote(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '-' | '_' | ':' | '/' | '+'))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// setup 参数(纯函数):`setup <target> [--cmd <remote>]`。--cmd 给
/// 离开默认 PATH 的节点(macOS 上验证与硬化行都要用全路径,轮询侧
/// `--save` 落盘的也是它)
fn parse_setup_args(args: &[String]) -> Result<(String, String)> {
    let zh = crate::cli_lang_zh();
    let usage = crate::pick_s(
        zh,
        "usage: ltop fleet setup <ssh-target> [--cmd <remote-command>]",
        "用法:ltop fleet setup <ssh 目标> [--cmd <远端命令>]",
    );
    let mut target: Option<String> = None;
    let mut cmd: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cmd" => {
                let v = args
                    .get(i + 1)
                    .context(crate::pick_s(zh, "--cmd needs a value", "--cmd 需要一个值"))?
                    .clone();
                // 这串会原样嵌进打印的 force-command 行(授权键的
                // command="…"):换行会让一行硬化被 sshd 拆成两截
                if v.chars().any(|c| matches!(c, '\n' | '\r' | '\0')) {
                    bail!(crate::pick_s(
                        zh,
                        "ltop fleet setup: --cmd must not contain control characters (newline/CR/NUL)",
                        "ltop fleet setup: --cmd 不能含控制字符(换行/回车/NUL)",
                    ));
                }
                cmd = Some(v);
                i += 1;
            }
            "-h" | "--help" => {
                println!("{usage}");
                std::process::exit(0);
            }
            a if a.starts_with('-') => bail!("ltop fleet setup: unknown option {a}\n{usage}"),
            a if target.is_none() => target = Some(a.to_string()),
            _ => bail!("{usage}"),
        }
        i += 1;
    }
    let target = target.context(usage)?;
    Ok((target, cmd.unwrap_or_else(|| DEFAULT_CMD.to_string())))
}

pub fn run(args: &[String]) -> Result<()> {
    let (target, cmd) = parse_setup_args(args)?;
    let zh = crate::cli_lang_zh();

    // ① 本机密钥
    let Some(pubkey) = find_pubkey() else {
        bail!(crate::pick_s(
            zh,
            &format!(
                "no public key in ~/.ssh — generate one first:\n  ssh-keygen -t ed25519 -C \"ltop fleet\"\nthen re-run: ltop fleet setup {target}"
            ),
            &format!(
                "~/.ssh 下没有公钥 — 先生成一把:\n  ssh-keygen -t ed25519 -C \"ltop fleet\"\n然后重跑: ltop fleet setup {target}"
            )
        ));
    };
    println!(
        "{}",
        crate::pick_s(
            zh,
            &format!("[1/4] using key {pubkey:?}"),
            &format!("[1/4] 使用密钥 {pubkey:?}")
        )
    );

    // ② 一次性授权(TTY 原样交给 ssh-copy-id,密码只发生在 ssh 自己的提示符里)
    // 全模块其他子进程都有超时,这个探针也不例外(PATH 上挂住的
    // ssh-copy-id 壳不许拖死 setup)
    let has_copy_id = (|| {
        let mut c = Command::new("ssh-copy-id")
            .arg("--help")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .ok()?;
        let (st, _timed_out, out, err) = wait_capped(&mut c, SETUP_TIMEOUT, None);
        Some(st.is_some_and(|s| s.success()) || !out.is_empty() || !err.is_empty())
    })()
    .unwrap_or(false);
    if has_copy_id {
        println!(
            "{}",
            crate::pick_s(
                zh,
                "[2/4] running ssh-copy-id (enter the password at ssh's own prompt, if asked)",
                "[2/4] 执行 ssh-copy-id(如需密码,在 ssh 自己的提示符输入,ltop 看不见它)"
            )
        );
        let args = copy_id_args(&pubkey, &target);
        let st = Command::new("ssh-copy-id").args(&args).status()?;
        if !st.success() {
            bail!(crate::pick_s(
                zh,
                "ssh-copy-id failed — fix the cause above and re-run setup",
                "ssh-copy-id 失败 — 按上面的原因处理后重跑 setup"
            ));
        }
    } else {
        println!(
            "{}",
            crate::pick_s(
                zh,
                &format!(
                    "[2/4] ssh-copy-id not found — run this yourself, then re-run setup:\n  cat {pubkey:?} | ssh {qt} 'mkdir -p ~/.ssh && chmod 700 ~/.ssh && cat >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys'",
                    qt = shell_quote(&target)
                ),
                &format!(
                    "[2/4] 找不到 ssh-copy-id — 请自行执行后重跑 setup:\n  cat {pubkey:?} | ssh {qt} 'mkdir -p ~/.ssh && chmod 700 ~/.ssh && cat >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys'",
                    qt = shell_quote(&target)
                )
            )
        );
        bail!(crate::pick_s(
            zh,
            "public key not installed yet",
            "公钥尚未安装"
        ));
    }

    // ③ 验证:拉一份快照 + 解析远端 ltop 实际路径(force-command 要全路径)
    println!(
        "{}",
        crate::pick_s(
            zh,
            "[3/4] verifying ltop --json on the node",
            "[3/4] 验证节点 ltop --json"
        )
    );
    let master = true;
    let fetch = pull_raw(&target, &cmd, SETUP_TIMEOUT, master);
    let text = match fetch {
        Fetch::Ok { text } => text,
        Fetch::Fail { fail } => bail!("{}", fail.text()),
    };
    let snap: crate::snapshot::Snapshot = match serde_json::from_str(&text) {
        Ok(s) => s,
        Err(e) => bail!(
            "{}",
            fail_text(zh, FailKind::BadSnapshot, &target, &e.to_string())
        ),
    };
    // 远端可控字符串:落终端前一律 sanitize(与 SECURITY.md fleet 段
    // 的承诺一致——setup 的输出同样绕过 ratatui)
    let (host, os, arch, version) = (
        crate::sanitize_text(&snap.meta.hostname),
        crate::sanitize_text(&snap.meta.os),
        crate::sanitize_text(&snap.meta.arch),
        crate::sanitize_text(&snap.meta.version),
    );
    println!(
        "{}",
        crate::pick_s(
            zh,
            &format!("      ok: {host} ({os}, {arch}, ltop {version}) — key auth works"),
            &format!("      成功:{host}({os}, {arch}, ltop {version}) — 密钥认证已通")
        )
    );
    if !version_at_least(&snap.meta.version, 0, 2, 3) {
        println!(
            "{}",
            crate::pick_s(
                zh,
                "      WARNING: node ltop is older than 0.2.3 (--json missing) — upgrade the node",
                "      警告:节点 ltop 低于 0.2.3(没有 --json)— 请升级节点"
            )
        );
    }
    // 远端实际二进制路径(非交互 PATH 是通用坑,force-command 必须
    // 全路径)。走 pull_raw:带超时,输出过白名单才采用;探针查 --cmd
    // 的第一个词(用户给了全路径时它就是全路径)
    let bin = cmd.split_whitespace().next().unwrap_or("ltop");
    let remote_path = match pull_raw(&target, &format!("command -v {bin}"), SETUP_TIMEOUT, master) {
        Fetch::Ok { text } => safe_remote_path(&text),
        Fetch::Fail { .. } => None,
    };

    // ④ 收尾:force-command 受限行 + 入表提示
    let pub_text = std::fs::read_to_string(&pubkey).unwrap_or_default();
    let pub_text = pub_text.trim();
    let remote_cmd = match &remote_path {
        Some(p) => format!("{p} --json"),
        None => cmd.clone(),
    };
    println!("\n{}", crate::pick_s(
        zh,
        "[4/4] optional hardening — replace the bare pubkey in the node's ~/.ssh/authorized_keys with a line locked to exactly this command (even a leaked key can then only read metrics):",
        "[4/4] 可选硬化 — 把节点 ~/.ssh/authorized_keys 里刚装的裸公钥换成下面这行(锁死为单条命令,密钥泄漏也只能读指标):"
    ));
    // authorized_keys 的 command= 是双引号字符串:值里的引号与反斜杠
    // 必须转义,否则一行硬化被 sshd 解析成两截、静默失效
    let cmd_escaped = remote_cmd.replace('\\', "\\\\").replace('"', "\\\"");
    println!(
        "command=\"{cmd_escaped}\",no-port-forwarding,no-agent-forwarding,no-X11-forwarding,no-pty {pub_text}"
    );
    if remote_path.is_none() {
        println!(
            "{}",
            crate::pick_s(
                zh,
                &format!(
                    "      NOTE: the line above embeds {cmd:?} as-is — replace it with the full remote path (try: command -v {bin})"
                ),
                &format!(
                    "      注意:上面这行里 {cmd:?} 是原样写入的——请换成远端全路径(可用: command -v {bin})"
                )
            )
        );
    }
    println!(
        "\n{}",
        crate::pick_s(
            zh,
            &format!(
                "done — add the node with: ltop fleet --host {qt} --save",
                qt = shell_quote(&target)
            ),
            &format!(
                "完成 — 用以下命令入表: ltop fleet --host {qt} --save",
                qt = shell_quote(&target)
            )
        )
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arglist(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_target_and_cmd() {
        let (t, c) = parse_setup_args(&arglist(&["air"])).unwrap();
        assert_eq!(t, "air");
        assert_eq!(c, DEFAULT_CMD, "缺省用默认命令");
        let (t, c) =
            parse_setup_args(&arglist(&["air", "--cmd", "/opt/homebrew/bin/ltop --json"])).unwrap();
        assert_eq!(t, "air");
        assert_eq!(c, "/opt/homebrew/bin/ltop --json");
        assert!(parse_setup_args(&arglist(&[])).is_err(), "缺 target 报用法");
        assert!(
            parse_setup_args(&arglist(&["--cmd"])).is_err(),
            "--cmd 缺值"
        );
        assert!(
            parse_setup_args(&arglist(&["a", "b"])).is_err(),
            "多余位置参数"
        );
        assert!(parse_setup_args(&arglist(&["--wat"])).is_err());
    }

    #[test]
    fn copy_id_args_pin_the_pubkey() {
        let p = std::path::PathBuf::from("/home/u/.ssh/id_ed25519.pub");
        let a = copy_id_args(&p, "air");
        assert_eq!(a, vec!["-i", "/home/u/.ssh/id_ed25519.pub", "air"]);
    }

    #[test]
    fn safe_remote_path_whitelists_shellsafe_chars_only() {
        assert_eq!(
            safe_remote_path("/opt/homebrew/bin/ltop\n"),
            Some("/opt/homebrew/bin/ltop".into()),
            "尾随换行剥掉后可用"
        );
        assert_eq!(
            safe_remote_path("/usr/local/bin/ltop"),
            Some("/usr/local/bin/ltop".into())
        );
        assert_eq!(safe_remote_path(""), None);
        // 注入面:引号/空白/控制符一律拒绝,回落警告路径
        assert_eq!(safe_remote_path("/x/ltop --json"), None);
        assert_eq!(safe_remote_path("/x/l\"top"), None);
        assert_eq!(safe_remote_path("/x/\x1bltop"), None);
        assert_eq!(safe_remote_path("/x/ltop; rm -rf /"), None);
    }
}
