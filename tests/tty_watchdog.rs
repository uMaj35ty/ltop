//! 死终端看门狗与信号退出的端到端回归:在真 PTY 里启动真的 `ltop`。
//!
//! 这一类缺陷单元测试看不见——它住在 crossterm 的 tty 读循环与终端生命
//! 周期之间,只有「终端真的没了」才复现:第八轮(PTY master 关闭后进程僵
//! 而不死、烧满一核,SIGTERM/SIGHUP 都杀不掉)、第十三轮(stdin 不是 tty
//! 的形态下看门狗根本没装,同款僵尸原样复现)。
//!
//! 每个 PTY 都是测试自己开的 master/slave 一对,`ltop` 在新会话里把它当
//! 控制终端;关掉 master = 用户关掉了 ssh / tmux 会话。
//!
//! ltop 在进 TUI 前自己把控制终端接到 fd 0(`ltop < /dev/null` 也一样),
//! 所以「stdin 是不是 tty」两种形态在两个平台上都真跑;没有控制终端时
//! 必须以人话报错退出,而不是 crossterm 的黑话。
//!
//! 一处平台差异(macOS 真机实测):mac 不允许 tty 所属会话之外的进程读
//! 它的 termios,所以「终端有没有被还原」由会话内的包壳 shell 在 ltop
//! 退出之后报告,不从测试进程这边读。
#![cfg(unix)]

use std::ffi::{CStr, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 等「被测进程该退出」的上限。看门狗每秒 poll 一次;主监视器的事件循环
/// 最多等一个 tick(默认 2s)才看一次信号旗标。10s 在整机吃紧时会把正常
/// 的慢退出误判成「进程没退出」(2026-12-16 实测:并发编译下同套件 5/7,
/// 单跑复测 7/7)——与下方 START 同款放宽;上限只作用于失败路径,成功时
/// 一退出就返回
const WAIT: Duration = Duration::from_secs(30);
/// 等「输出里出现某段字节」的上限(启动、包壳 shell 的收尾标记)。成功时
/// 一出现就返回,上限只在慢机器上起作用:四个 cargo 同时编译把整机压满
/// 时实测 10s 等不到 TUI 起来(误报),所以这里放宽,与 WAIT 分开
const START: Duration = Duration::from_secs(30);
/// 看门狗的两个 poll 周期:活终端上过了这么久进程必须还在(不误杀)
const LIVE: Duration = Duration::from_millis(2600);
/// 备用屏进入 / 离开序列(crossterm 的 EnterAlternateScreen / LeaveAlternateScreen)
const ALT_ENTER: &[u8] = b"\x1b[?1049h";
const ALT_LEAVE: &[u8] = b"\x1b[?1049l";
/// 包壳 shell 在 ltop 退出后打印的标记
const RC_MARK: &str = "LTOP_RC=";
const TTY_MARK: &str = "LTOP_TTY=";

/// 测试自己的一对 pty。`out` 收着 master 上读到的全部输出(封顶 1MiB)
struct Pty {
    master: Option<File>,
    path: PathBuf,
    out: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
    drain: Option<std::thread::JoinHandle<()>>,
}

impl Pty {
    fn open() -> io::Result<Self> {
        // 每一步带上自己的名字:失败时知道是哪个平台的哪一步不认
        fn step<T>(what: &'static str, r: io::Result<T>) -> io::Result<T> {
            r.map_err(|e| io::Error::new(e.kind(), format!("{what}: {e}")))
        }
        // SAFETY: posix_openpt 只新建一对 pty,失败返回 -1
        let fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
        if fd < 0 {
            return step("posix_openpt", Err(io::Error::last_os_error()));
        }
        // SAFETY: fd 是刚打开的 pty master,所有权移交 File
        let master = unsafe { File::from_raw_fd(fd) };
        // SAFETY: 下面几步只作用于这个 master fd;ptsname 在 unlockpt 之后
        // 返回指向 libc 静态缓冲区的指针,立刻拷出
        let path = unsafe {
            if libc::grantpt(fd) < 0 {
                return step("grantpt", Err(io::Error::last_os_error()));
            }
            if libc::unlockpt(fd) < 0 {
                return step("unlockpt", Err(io::Error::last_os_error()));
            }
            let name = libc::ptsname(fd);
            if name.is_null() {
                return step("ptsname", Err(io::Error::last_os_error()));
            }
            PathBuf::from(OsStr::from_bytes(CStr::from_ptr(name).to_bytes()))
        };
        let out = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let reader = master.try_clone()?;
        let drain = std::thread::Builder::new()
            .name("pty-drain".into())
            .spawn({
                let out = Arc::clone(&out);
                let stop = Arc::clone(&stop);
                move || drain(reader, stop, out)
            })?;
        Ok(Self {
            master: Some(master),
            path,
            out,
            stop,
            drain: Some(drain),
        })
    }

    /// 在这个 PTY 里启动 `ltop`:新会话,PTY 是它的控制终端。
    /// `stdin_null` = stdin 接 /dev/null(ltop 自己回落去读 /dev/tty 的形态)。
    /// `wrap` = 外面套一层 /bin/sh,它在 ltop 退出后报告退出码与终端模式
    /// (`LTOP_RC=` / `LTOP_TTY=`)——mac 上会话外的进程读不了 tty 的 termios。
    /// `ctty` = 是否把 PTY 下成控制终端;false 造出「没有任何终端」的形态。
    /// 环境全部指向沙箱:不读宿主的配置、不写宿主的状态目录
    fn spawn(
        &self,
        stdin_null: bool,
        args: &[&str],
        home: &Path,
        wrap: bool,
        ctty: bool,
    ) -> io::Result<Child> {
        let stdin = if stdin_null {
            Stdio::from(File::open("/dev/null")?)
        } else {
            Stdio::from(open_slave(&self.path)?)
        };
        let out = open_slave(&self.path)?;
        let err = open_slave(&self.path)?;
        set_winsize(&out)?;
        let bin = env!("CARGO_BIN_EXE_ltop");
        let mut cmd = if wrap {
            // 参数都是本文件里的字面量(主机名、子命令),单引号包住即可
            let quoted: Vec<String> = args.iter().map(|a| format!("'{a}'")).collect();
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(format!(
                "\"$LTOP_BIN\" {}; rc=$?; echo \"{RC_MARK}$rc\"; \
                 if stty -a 2>/dev/null | grep -q -- '-icanon'; then echo \"{TTY_MARK}raw\"; \
                 else echo \"{TTY_MARK}cooked\"; fi",
                quoted.join(" ")
            ));
            c
        } else {
            let mut c = Command::new(bin);
            c.args(args);
            c
        };
        cmd.stdin(stdin)
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .env_clear()
            .env("LTOP_BIN", bin)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_STATE_HOME", home.join("state"))
            .env("XDG_RUNTIME_DIR", home.join("run"))
            .env("TERM", "xterm-256color")
            .env("LANG", "C")
            .env("PATH", "/usr/bin:/bin");
        // SAFETY: pre_exec 里只调 async-signal-safe 的 setsid/ioctl——新会话,
        // 再把 slave 认作控制终端(TIOCSCTTY 只能由会话首进程下发)
        unsafe {
            cmd.pre_exec(move || {
                libc::setsid();
                if ctty {
                    libc::ioctl(
                        libc::STDOUT_FILENO,
                        libc::TIOCSCTTY as libc::c_ulong,
                        0 as libc::c_ulong,
                    );
                }
                Ok(())
            });
        }
        cmd.spawn()
    }

    /// 关掉 master = 用户关掉了终端(tmux kill-session / ssh 断开)。先让排空
    /// 线程放手:它手里的 master 副本不关,pty 永远不算「没了」
    fn close_master(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.drain.take() {
            let _ = h.join();
        }
        self.master = None;
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.drain.take() {
            let _ = h.join();
        }
    }
}

/// 打开 pty 的 slave。一律带 O_NOCTTY:打开 tty 的进程若是没有控制终端的
/// 会话首进程,不带的话内核会把这个 pty 直接认作它的控制终端(测试进程自己)
fn open_slave(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(path)
}

/// 窗口尺寸设在 slave 侧:macOS 对 master 侧的 TIOCSWINSZ 报 ENOTTY
/// (Linux 两边都行——本机全绿、到 mac 才暴露)。只在 spawn 里、slave 本来
/// 就要打开的当口下:父进程单独「开 slave → 设尺寸 → 关」会在 Linux 上留出
/// 一个 slave 侧没人打开的瞬间,master 读到 EIO
fn set_winsize(slave: &File) -> io::Result<()> {
    let ws = libc::winsize {
        ws_row: 40,
        ws_col: 120,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: slave 是调用方刚打开的 pty slave,ws 指向一个完整的 winsize
    if unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ as libc::c_ulong, &ws) } < 0 {
        let e = io::Error::last_os_error();
        return Err(io::Error::new(e.kind(), format!("TIOCSWINSZ: {e}")));
    }
    Ok(())
}

/// 一直在排空 master:没人读的话 TUI 的帧写满 tty 缓冲,被测进程会卡在
/// write 上——那就不是在测「终端消失」了
fn drain(mut reader: File, stop: Arc<AtomicBool>, out: Arc<Mutex<Vec<u8>>>) {
    let mut buf = [0u8; 16 * 1024];
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let mut pfd = libc::pollfd {
            fd: reader.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: pfd 指向读者自己持有的 fd
        let rc = unsafe { libc::poll(&mut pfd, 1, 50) };
        if rc < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        if rc == 0 {
            continue;
        }
        // 读失败/EOF 多半是对端暂时全关(Linux 报 EIO,mac 报 EOF):不退场,
        // 小睡后再试——被测进程之后还会起来写帧;退不退场只听 stop 的。
        // 不睡的话对端真没了时 poll 立刻返回,这里会空转
        let Ok(n) = reader.read(&mut buf) else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        if n == 0 {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
        if o.len() < 1 << 20 {
            o.extend_from_slice(&buf[..n]);
        }
    }
}

fn has(out: &Mutex<Vec<u8>>, needle: &[u8]) -> bool {
    let o = out.lock().unwrap_or_else(|e| e.into_inner());
    o.windows(needle.len()).any(|w| w == needle)
}

/// 输出里 `mark` 之后的那个词(`LTOP_RC=0` → `0`);还没出现返回 None
fn mark_value(out: &Mutex<Vec<u8>>, mark: &str) -> Option<String> {
    let o = out.lock().unwrap_or_else(|e| e.into_inner());
    let i = o.windows(mark.len()).position(|w| w == mark.as_bytes())?;
    let tail = &o[i + mark.len()..];
    let end = tail
        .iter()
        .position(|&b| b == b'\r' || b == b'\n' || b == 0x1b)
        .unwrap_or(tail.len());
    Some(
        String::from_utf8_lossy(&tail[..end])
            .trim()
            .chars()
            .take(24)
            .collect(),
    )
}

/// 等到 ltop 的输出里出现 `needle`(上限 WAIT)
fn wait_output(out: &Mutex<Vec<u8>>, needle: &[u8]) -> bool {
    let deadline = Instant::now() + START;
    while Instant::now() < deadline {
        if has(out, needle) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// 等进程退出(上限 WAIT);到点还在就返回 None——收尸是守卫(Guarded)的事
fn wait_exit(child: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Some(st),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => return None,
            Err(e) => panic!("try_wait: {e}"),
        }
    }
}

/// 被测进程的守卫:测试无论从哪条路早退——断言失败时的 panic 展开也算
/// ——都不许把一个可能还在烧 CPU 的 TUI 留在机器上(Child 被 Drop 时
/// Rust 并不会替你杀子进程;而这组测试测的恰恰是「杀不死的进程」)
struct Guarded {
    child: Option<Child>,
    /// 包壳形态:被测进程是它的孙进程。新会话的首进程就是组长,组 id =
    /// 它的 pid,别的会话的进程进不来这个组——按组收就不会误伤旁人,
    /// 也不用在收尸之后按 pid 号去杀一个可能已被复用的号
    group: bool,
}

impl Guarded {
    fn new(child: Child, group: bool) -> Self {
        Self {
            child: Some(child),
            group,
        }
    }

    fn id(&self) -> u32 {
        self.child.as_ref().expect("guarded child").id()
    }

    fn running(&mut self) -> bool {
        self.child
            .as_mut()
            .expect("guarded child")
            .try_wait()
            .expect("try_wait")
            .is_none()
    }

    /// 整棵树 SIGKILL。只在组长还没被收尸时按组杀:组 id 在这期间不可能
    /// 被别的进程复用
    fn kill_tree(&self, leader: &mut Child) {
        if self.group {
            // SAFETY: 负 pid = 进程组,组 id 取自尚未收尸的会话首进程
            unsafe {
                libc::kill(-(leader.id() as libc::pid_t), libc::SIGKILL);
            }
        }
        let _ = leader.kill();
    }

    /// 等它退出(上限 WAIT);到点没退就整棵树杀掉收尸,返回 None
    fn stop(&mut self) -> Option<ExitStatus> {
        let mut c = self.child.take().expect("guarded child");
        if let Some(st) = wait_exit(&mut c) {
            return Some(st);
        }
        self.kill_tree(&mut c);
        c.wait().ok()
    }

    /// 不再等它:杀掉收尸,返回退出状态(只用于「这条路在本平台走不通」
    /// 的早退)
    fn abandon(&mut self) -> Option<ExitStatus> {
        self.reap()
    }

    fn reap(&mut self) -> Option<ExitStatus> {
        let mut c = self.child.take()?;
        if c.try_wait().map(|s| s.is_none()).unwrap_or(false) {
            self.kill_tree(&mut c);
        }
        c.wait().ok()
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        let _ = self.reap();
    }
}

fn exit_code(st: Option<ExitStatus>) -> Option<i32> {
    st.and_then(|s| s.code())
}

/// 沙箱 HOME:配置 / 状态 / 运行时目录都指向它
fn sandbox(tag: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("ltop-ttywatch-{}-{tag}", std::process::id()));
    for d in ["config", "state", "run"] {
        std::fs::create_dir_all(home.join(d)).expect("sandbox dir");
    }
    let run = home.join("run");
    let mut perm = std::fs::metadata(&run).expect("run metadata").permissions();
    perm.set_mode(0o700);
    std::fs::set_permissions(&run, perm).expect("run 0700");
    home
}

/// `parent` 的第一个子进程的 pid(包壳 sh 之下那个 ltop)
fn first_child_pid(parent: u32) -> Option<u32> {
    let out = Command::new("pgrep")
        .arg("-P")
        .arg(parent.to_string())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

fn kill(pid: u32, sig: i32) {
    // SAFETY: pid 来自刚 spawn 的进程树
    assert_eq!(
        unsafe { libc::kill(pid as libc::pid_t, sig) },
        0,
        "kill({pid}, {sig})"
    );
}

/// 关掉终端 → `ltop` 必须自己退出(看门狗)。修之前:stdin 是 tty 的形态下
/// 第九轮已修;stdin 不是 tty 的形态(`ltop < /dev/null`)看门狗根本没装,
/// 进程僵而不死、烧满一核,SIGTERM/SIGHUP 都杀不掉
fn dead_terminal_case(tag: &str, stdin_null: bool, args: &[&str]) {
    let home = sandbox(tag);
    let mut tty = Pty::open().expect("openpty");
    let mut ltop = Guarded::new(
        tty.spawn(stdin_null, args, &home, false, true)
            .expect("spawn ltop"),
        false,
    );
    let started = wait_output(&tty.out, ALT_ENTER);
    std::thread::sleep(LIVE);
    let survived = started && ltop.running();
    let st = if started {
        tty.close_master();
        ltop.stop()
    } else {
        ltop.abandon()
    };
    let _ = std::fs::remove_dir_all(&home);
    assert!(started, "TUI 没有启动(没看到进入备用屏的序列)");
    assert!(
        !has(&tty.out, b"cannot read config"),
        "沙箱 HOME 里没有 config.conf——新装机器的常态,TUI 不许为此出声"
    );
    assert!(
        survived,
        "终端还活着的时候 ltop 不许退出(看门狗误杀),状态 {:?}",
        st
    );
    assert_eq!(
        exit_code(st),
        Some(0),
        "终端关闭后 ltop 必须自己退出(看门狗);实际 {:?}",
        st,
    );
}

#[test]
fn dead_terminal_takes_the_tui_down_when_stdin_is_the_tty() {
    dead_terminal_case("stdin-tty", false, &[]);
}

#[test]
fn dead_terminal_takes_the_tui_down_when_stdin_is_not_a_tty() {
    dead_terminal_case("stdin-null", true, &[]);
}

#[test]
fn dead_terminal_takes_the_fleet_tui_down_too() {
    dead_terminal_case(
        "fleet-stdin-null",
        true,
        &["fleet", "--host", "nosuch.invalid"],
    );
}

#[test]
fn a_live_terminal_is_never_mistaken_for_a_dead_one() {
    // 看门狗探的是 HUP/ERR:活终端上什么都不该发生——等过两个 poll 周期,
    // 进程必须还在。之后外部 SIGTERM 走旗标路径正常退出,并还原终端
    let home = sandbox("live");
    let tty = Pty::open().expect("openpty");
    let mut ltop = Guarded::new(
        tty.spawn(false, &[], &home, false, true)
            .expect("spawn ltop"),
        false,
    );
    let started = wait_output(&tty.out, ALT_ENTER);
    if started {
        std::thread::sleep(LIVE);
    }
    let alive = ltop.running();
    if alive {
        kill(ltop.id(), libc::SIGTERM);
    }
    let st = if started { ltop.stop() } else { ltop.abandon() };
    let left = has(&tty.out, ALT_LEAVE);
    let _ = std::fs::remove_dir_all(&home);
    assert!(started, "TUI 没有启动");
    assert!(alive, "活终端上 ltop 不许退出(看门狗误杀)");
    assert_eq!(exit_code(st), Some(0), "SIGTERM 应走正常退出路径:{:?}", st);
    assert!(left, "退出前应离开备用屏");
}

/// 终端在 raw + 备用屏时被外部 SIGINT/SIGQUIT:默认动作是当场死掉、终端
/// 留在 raw 态;TUI 路径应接管这两个信号,走正常退出路径把终端还原。
/// 终端模式由会话内的包壳 shell 在 ltop 退出后用 stty 报告
fn signal_case(sig: i32, tag: &str) {
    let home = sandbox(tag);
    let tty = Pty::open().expect("openpty");
    let mut sh = Guarded::new(
        tty.spawn(false, &[], &home, true, true)
            .expect("spawn ltop"),
        true,
    );
    let started = wait_output(&tty.out, ALT_ENTER);
    let mut pid = None;
    for _ in 0..150 {
        pid = first_child_pid(sh.id());
        if pid.is_some() || !sh.running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut sent = false;
    if let (Some(pid), true) = (pid, sh.running()) {
        kill(pid, sig);
        sent = true;
    }
    let st = sh.stop();
    let _ = wait_output(&tty.out, TTY_MARK.as_bytes());
    let rc = mark_value(&tty.out, RC_MARK);
    let mode = mark_value(&tty.out, TTY_MARK);
    let left = has(&tty.out, ALT_LEAVE);
    let _ = std::fs::remove_dir_all(&home);
    assert!(started, "TUI 没有启动");
    assert!(sent, "没找到 ltop 进程(包壳 sh 的子进程)");
    assert!(st.is_some(), "ltop 没有在信号之后退出(外壳被测试杀掉)");
    assert_eq!(
        rc.as_deref(),
        Some("0"),
        "信号 {} 应走正常退出路径(退出码 0)",
        sig
    );
    assert!(left, "退出前应离开备用屏");
    assert_eq!(
        mode.as_deref(),
        Some("cooked"),
        "退出后终端应回到 canonical 模式(不能把用户的终端留在 raw 态)"
    );
}

#[test]
fn external_sigint_exits_cleanly_and_restores_the_terminal() {
    signal_case(libc::SIGINT, "sigint");
}

#[test]
fn external_sigquit_exits_cleanly_and_restores_the_terminal() {
    signal_case(libc::SIGQUIT, "sigquit");
}

#[test]
fn a_tui_with_nowhere_to_draw_says_so_in_plain_words() {
    // 新会话但不下放控制终端,stdin 接 /dev/null:/dev/tty 打不开,TUI 必须
    // 一句人话退出——不是 crossterm 的 Failed to initialize input reader,
    // 更不是挂死
    let home = sandbox("no-ctty");
    let tty = Pty::open().expect("openpty");
    let mut sh = Guarded::new(
        tty.spawn(true, &[], &home, true, false)
            .expect("spawn ltop"),
        true,
    );
    let st = sh.stop();
    let rc = mark_value(&tty.out, RC_MARK);
    let said = has(&tty.out, b"no controlling terminal");
    let jargon = has(&tty.out, b"Failed to initialize input reader");
    let drew = has(&tty.out, ALT_ENTER);
    let _ = std::fs::remove_dir_all(&home);
    assert!(st.is_some(), "无终端时必须自己退出");
    assert_ne!(rc.as_deref(), Some("0"), "无终端不许以成功收场");
    assert!(said, "必须给一句人话(no controlling terminal)");
    assert!(!jargon, "不许把 crossterm 的黑话甩给用户");
    assert!(!drew, "没终端就不该进 TUI");
}
