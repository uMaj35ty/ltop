//! 新装机器的第一次运行:还没有 `~/.config/ltop/config.conf`。
//!
//! 没有配置文件是每个新用户的起点,不是错误。第八轮加「配置读不动要出声」
//! 时把 NotFound 也算了进去——新装机器上 `--schema`/`--dump`/`--json`、连
//! `fleet --help` 都先吐一行 `cannot read config — using defaults`,TUI
//! 启动时那行还留在屏幕上。两台开发机都有配置文件,13 轮评审谁都没见过:
//! 是修后复查时在沙箱 HOME 里跑探针才抓到的。这个文件用真二进制 + 一个
//! 什么都没有的 HOME 把这条路钉死。
//!
//! `Config::load()` 在 cfg(test) 下按约定不读盘(渲染类测试不随宿主配置
//! 漂移),所以这件事只能从进程外面测。
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn sandbox(tag: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("ltop-firstrun-{}-{tag}", std::process::id()));
    for d in ["config", "state", "run"] {
        std::fs::create_dir_all(home.join(d)).expect("sandbox dir");
    }
    home
}

/// 在沙箱 HOME 里跑真的 `ltop`。环境清空:宿主的 XDG_* 不许把配置路径
/// 指回真家目录
fn ltop(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ltop"))
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .env("PATH", "/usr/bin:/bin")
        .env("TERM", "dumb")
        .env("LANG", "C")
        .output()
        .expect("run ltop")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn config_path(home: &Path) -> PathBuf {
    home.join("config").join("ltop").join("config.conf")
}

fn count(hay: &str, needle: &str) -> usize {
    hay.matches(needle).count()
}

#[test]
fn a_fresh_install_hears_nothing_about_a_config_it_never_had() {
    let home = sandbox("fresh");
    assert!(!config_path(&home).exists(), "沙箱里本来就不该有配置");
    for args in [
        &["--help"][..],
        &["--schema"],
        &["fleet", "--help"],
        &["fleet", "setup", "--help"],
    ] {
        let out = ltop(&home, args);
        assert!(
            out.status.success(),
            "`ltop {}` 应成功:{:?}\n{}",
            args.join(" "),
            out.status,
            stderr(&out)
        );
        let err = stderr(&out);
        assert!(
            err.is_empty(),
            "`ltop {}` 在新装机器上不该往 stderr 写任何东西,实际:\n{err}",
            args.join(" ")
        );
    }
    // 采样类入口不要求成功(受宿主环境影响),但同样一个字都不许提配置
    for args in [&["--dump"][..], &["--json"]] {
        let err = stderr(&ltop(&home, args));
        assert!(
            !err.contains("config"),
            "`ltop {}` 不该提配置,实际:\n{err}",
            args.join(" ")
        );
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_bad_config_line_is_reported_once_per_process() {
    // 配置在、有一行坏值:要出声(静默回落 = 配置没生效且没人知道),但
    // Config::load 一次运行会被调多次(--dump 读两遍)——只说一遍
    let home = sandbox("badline");
    let path = config_path(&home);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "sweep = maybe\n").unwrap();
    let err = stderr(&ltop(&home, &["--dump"]));
    assert_eq!(
        count(&err, "config line not in effect"),
        1,
        "坏值行应恰好警告一次:\n{err}"
    );
    assert!(err.contains("sweep = maybe"), "警告要指名道姓:\n{err}");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn an_unreadable_config_is_reported_once_per_process() {
    // 文件在却读不动(这里:文件的位置是个目录——不靠 chmod,root 下拦不住)
    let home = sandbox("unreadable");
    let path = config_path(&home);
    std::fs::create_dir_all(&path).unwrap();
    let err = stderr(&ltop(&home, &["--dump"]));
    assert_eq!(
        count(&err, "cannot read config"),
        1,
        "读不动应出声,且恰好一次:\n{err}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_config_that_is_not_utf8_is_reported_once_per_process() {
    let home = sandbox("utf8");
    let path = config_path(&home);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, [0xff, 0xfe, 0xfd, b'\n']).unwrap();
    let err = stderr(&ltop(&home, &["--dump"]));
    assert_eq!(
        count(&err, "not valid UTF-8"),
        1,
        "不是 UTF-8 应出声,且恰好一次:\n{err}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_utf8_bom_does_not_silence_the_first_config_line() {
    // 编辑器存成 "UTF-8 with BOM":文件头多出 U+FEFF,首行键变成
    // "U+FEFF+lang" 静默落未知行(不出声、不进坏值行,zero warning)。
    // 固定头部第一行恒为 lang,所以首行设置必然中招。真二进制从进程外
    // 钉:带 BOM 的 lang = zh 也要说中文(fleet 的 cfg.rs 已在 parse 入口
    // 剥同一个坑,这里对齐主 config)
    let home = sandbox("bom");
    let path = config_path(&home);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "\u{feff}lang = zh\n").unwrap();
    // fleet 无节点时的报错语言跟着 config 的 lang 走,是 lang 从进程外
    // 可观察的最短路径
    let err = stderr(&ltop(&home, &["fleet"]));
    assert!(
        err.contains("没有节点"),
        "BOM 不得吞掉首行的 lang = zh(应输出中文话术):\n{err}"
    );
    let _ = std::fs::remove_dir_all(&home);
}
