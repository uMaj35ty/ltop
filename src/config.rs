//! Persistent user config: `~/.config/ltop/config.conf`, plain `key = value`.
//! Loaded at startup; menu settings changes mutate the app and rewrite the
//! file immediately (no hot file watching — restart-free by construction).

use std::fs;
use std::path::{Path, PathBuf};

use crate::app::LayoutMode;
use crate::collect::conn::{ConnFilter, ConnSort};
use crate::collect::lan::LanSort;
use crate::collect::proc::ProcSort;
use crate::ui::graph::GraphMode;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Zh,
}

impl Lang {
    pub fn next(self) -> Self {
        match self {
            Self::En => Self::Zh,
            Self::Zh => Self::En,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Zh => "zh",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "en" => Some(Self::En),
            "zh" => Some(Self::Zh),
            _ => None,
        }
    }

    /// UI strings for the bottom bar, menus and config panels only — box
    /// titles stay English in every language.
    pub fn tr(self, k: &str) -> &'static str {
        match self {
            Self::En => match k {
                "quit" => "quit",
                "menu" => "menu",
                "graph" => "graph",
                "layout" => "layout",
                "boxes" => "boxes",
                "scroll" => "scroll",
                "themes" => "themes",
                "settings" => "settings",
                "help" => "help",
                "reset" => "reset",
                "graphs" => "graphs",
                "about" => "about",
                "close" => "close",
                "hint" => " \u{2190}/\u{2192} select \u{b7} enter apply \u{b7} esc close ",
                "hint_reset" => " letter executes \u{b7} \u{2191}\u{2193} select \u{b7} esc close ",
                "letters_hint" => " letter cycles \u{b7} esc close",
                "language" => "language",
                "net" => "net graphs",
                "disk" => "disk graphs",
                "refresh" => "refresh",
                "log" => "log",
                "recording" => "recording",
                "log_interval" => "log interval",
                "log_retention" => "log retention",
                "sweep_interval" => "sweep interval",
                "never" => "never",
                "sweep" => "sweep",
                "tracked_only" => "log tracked only",
                "global_kill" => "global kill key",
                "pause" => "pause",
                "search" => "search",
                "paused" => "paused",
                "search_hint" => " enter filter \u{b7} esc clear ",
                "filter" => "filter",
                "lifetime" => "alive",
                "uptime" => "up",
                "clear" => "clear",
                "udp_on" => " udp per-process accounting: eBPF active (ltop-bpf)",
                "udp_off" => " udp per-process accounting: off \u{2014} shows up once ltop-bpf runs",
                "caliber_head" => " data scopes (mismatch \u{2260} bug)",
                "caliber_procs" => " PROCS = payload bytes (eBPF, session); NET box = NIC bytes (headers, retransmits, kernel traffic)",
                "caliber_conns" => " CONNS: TCP \u{3a3} counts since connection setup (kernel); UDP \u{3a3} is session; proxied traffic counts under the proxy",
                "caliber_keys" => " space pauses sampling \u{b7} / filters procs & conns (enter applies, esc clears)",
                "tombstone" => "tombstones",
                "proc_groups" => "conns proc groups",
                "expanded" => "expanded",
                "collapsed" => "collapsed",
                "on" => "on",
                "off" => "off",
                "press_any" => " press any key to close",
                "reset_net" => "reset net totals",
                "reset_disk" => "reset disk totals",
                "reset_all" => "reset all totals",
                "config_path" => "config file",
                "boxes_close" => "toggle boxes",
                "hint_close_short" => "or hide",
                "set_both" => "set both",
                "detail_desc" => "open item detail",
                "zoom_desc" => "zoom focused box (lan / conns / procs)",
                "focus_desc" => "focus procs / conns / lan (toggle)",
                "order_desc" => "procs sort",
                "expand_desc" => "expand mounts, aim keys at disks",
                "filter_desc" => "conns filter all/lan",
                "conn_order_desc" => "conns sort",
                "net_io_desc" => "iface / io mode",
                "lan_order_desc" => "lan sort (ip / hostname / mac / iface)",
                "track_desc" => "track item in detail",
                "kill_desc" => "SIGTERM in detail",
                "log_desc" => "logging on/off",
                "sweep_desc" => "lan sweep on/off",
                "refresh_desc" => "refresh interval",
                "sel_scroll_desc" => "select / scroll / drag scrollbar",
                "quit_menu_desc" => "quit / menu",
                "confirm_kill" => " Send SIGTERM to {name} (pid {pid})?",
                "confirm_restart" => {
                    " Restart {name} (pid {pid})? SIGTERM, then relaunch its command line."
                }
                "yes" => "yes",
                "no" => "no",
                "about_line" => " local list monitor: net / lan / disk io / conns / procs",
                "keys_header" => " \u{2500}\u{2500} keys \u{2500}\u{2500}",
                "exit_zoom" => "exit zoom",
                "unfocus" => "unfocus",
                "zoom" => "zoom",
                "kill" => "kill",
                "global_log" => "global record key",
                "group_general" => "general",
                "group_graphs" => "graphs",
                "group_recording" => "recording",
                "group_lan" => "lan",
                "group_procs" => "conns & procs",
                "hint_track_on" => "[space] [x] tracked",
                "hint_track_off" => "[space] [ ] track",
                "hint_copy" => "[y] copy",
                "hint_close" => "[esc] close",
                "hint_kill" => "[k] kill pid {p}",
                "hint_start" => "[s] start/restart",
                "running" => "running",
                "exited" => "exited",
                "restarts_cmd" => "s restarts `{cmd}`",
                _ => "",
            },
            Self::Zh => match k {
                "quit" => "\u{9000}\u{51fa}",
                "menu" => "\u{83dc}\u{5355}",
                "graph" => "\u{56fe}\u{8868}",
                "layout" => "\u{5e03}\u{5c40}",
                "boxes" => "\u{76d2}\u{5b50}",
                "scroll" => "\u{6eda}\u{52a8}",
                "themes" => "\u{4e3b}\u{9898}",
                "settings" => "\u{8bbe}\u{7f6e}",
                "help" => "\u{5e2e}\u{52a9}",
                "reset" => "\u{91cd}\u{7f6e}",
                "graphs" => "\u{56fe}\u{8868}\u{6837}\u{5f0f}",
                "about" => "\u{5173}\u{4e8e}",
                "close" => "\u{5173}\u{95ed}",
                "hint" => " \u{2190}/\u{2192} \u{9009}\u{62e9} \u{b7} enter \u{786e}\u{8ba4} \u{b7} esc \u{5173}\u{95ed} ",
                "hint_reset" => " \u{5b57}\u{6bcd}\u{76f4}\u{63a5}\u{6267}\u{884c} \u{b7} \u{2191}\u{2193} \u{9009}\u{62e9} \u{b7} esc \u{5173}\u{95ed} ",
                "letters_hint" => " \u{5b57}\u{6bcd}\u{5faa}\u{73af} \u{b7} esc \u{5173}\u{95ed}",
                "language" => "\u{8bed}\u{8a00}",
                "net" => "\u{7f51}\u{7edc}\u{56fe}\u{8868}",
                "disk" => "\u{786c}\u{76d8}\u{56fe}\u{8868}",
                "refresh" => "\u{5237}\u{65b0}",
                "log" => "\u{65e5}\u{5fd7}",
                "recording" => "\u{5f55}\u{5236}",
                "log_interval" => "\u{65e5}\u{5fd7}\u{95f4}\u{9694}",
                "log_retention" => "\u{65e5}\u{5fd7}\u{4fdd}\u{7559}",
                "sweep_interval" => "\u{626b}\u{63cf}\u{95f4}\u{9694}",
                "never" => "\u{6c38}\u{4e0d}\u{5220}\u{9664}",
                "sweep" => "\u{626b}\u{63cf}",
                "tracked_only" => "\u{4ec5}\u{8bb0}\u{5f55}\u{8ffd}\u{8e2a}\u{9879}",
                "global_kill" => "\u{5168}\u{5c40} kill \u{952e}",
                "pause" => "\u{6682}\u{505c}",
                "search" => "\u{641c}\u{7d22}",
                "paused" => "\u{5df2}\u{6682}\u{505c}",
                "search_hint" => " enter \u{8fc7}\u{6ee4} \u{b7} esc \u{6e05}\u{9664} ",
                "filter" => "\u{8fc7}\u{6ee4}",
                "lifetime" => "\u{5b58}\u{6d3b}",
                "uptime" => "\u{8fd0}\u{884c}",
                "clear" => "\u{6e05}\u{9664}",
                "udp_on" => " udp \u{6bcf}\u{8fdb}\u{7a0b}\u{8ba1}\u{8d39}: eBPF \u{6d3b}\u{8dc3}(ltop-bpf)",
                "udp_off" => " udp \u{6bcf}\u{8fdb}\u{7a0b}\u{8ba1}\u{8d39}: \u{672a}\u{542f}\u{7528} \u{2014} sudo \u{8fd0}\u{884c} ltop-bpf \u{540e}\u{81ea}\u{52a8}\u{51fa}\u{73b0}",
                "caliber_head" => " \u{6570}\u{636e}\u{53e3}\u{5f84}(\u{5bf9}\u{4e0d}\u{4e0a}\u{4e0d}\u{662f} bug)",
                "caliber_procs" => " PROCS = \u{5e94}\u{7528}\u{5c42}\u{5b57}\u{8282}(eBPF \u{4f1a}\u{8bdd}\u{7d2f}\u{8ba1});NET \u{76d2} = \u{7f51}\u{5361}\u{5b57}\u{8282}(\u{542b}\u{5305}\u{5934}/\u{91cd}\u{4f20}/\u{5185}\u{6838}\u{6d41}\u{91cf})",
                "caliber_conns" => " CONNS:TCP \u{3a3} \u{4e3a}\u{5185}\u{6838}\u{81ea}\u{5efa}\u{8fde}\u{7d2f}\u{8ba1}(\u{542b}\u{542f}\u{52a8}\u{524d});UDP \u{3a3} \u{4e3a}\u{4f1a}\u{8bdd}\u{7d2f}\u{8ba1};\u{4ee3}\u{7406}\u{6d41}\u{91cf}\u{8bb0}\u{5728}\u{4ee3}\u{7406}\u{5934}\u{4e0a}",
                "caliber_keys" => " space \u{6682}\u{505c}\u{91c7}\u{6837} \u{b7} / \u{641c}\u{7d22}\u{8fc7}\u{6ee4}\u{8fdb}\u{7a0b}\u{4e0e}\u{8fde}\u{63a5}(enter \u{5e94}\u{7528} esc \u{6e05}\u{9664})",
                "tombstone" => "\u{5893}\u{7891}\u{884c}",
                "proc_groups" => "conns \u{8fdb}\u{7a0b}\u{5206}\u{7ec4}",
                "expanded" => "\u{5c55}\u{5f00}",
                "collapsed" => "\u{6298}\u{53e0}",
                "on" => "\u{5f00}",
                "off" => "\u{5173}",
                "press_any" => " \u{6309}\u{4efb}\u{610f}\u{952e}\u{5173}\u{95ed}",
                "reset_net" => "\u{6e05}\u{96f6}\u{7f51}\u{7edc}\u{7d2f}\u{8ba1}",
                "reset_disk" => "\u{6e05}\u{96f6}\u{786c}\u{76d8}\u{7d2f}\u{8ba1}",
                "reset_all" => "\u{5168}\u{90e8}\u{6e05}\u{96f6}",
                "config_path" => "\u{914d}\u{7f6e}\u{6587}\u{4ef6}",
                "boxes_close" => "\u{76d2}\u{5b50}\u{5f00}\u{5173}",
                "hint_close_short" => "\u{6216}\u{9690}\u{85cf}",
                "set_both" => "\u{540c}\u{65f6}\u{8bbe}\u{7f6e}",
                "detail_desc" => "\u{6253}\u{5f00}\u{6761}\u{76ee}\u{8be6}\u{60c5}",
                "zoom_desc" => "\u{5168}\u{5c4f}\u{805a}\u{7126}\u{76d2}\u{5b50}（lan / conns / procs）",
                "focus_desc" => "\u{805a}\u{7126} procs / conns / lan（再按取消）",
                "order_desc" => "procs \u{6392}\u{5e8f}\u{4e94}\u{6001}",
                "expand_desc" => "\u{5c55}\u{5f00}\u{6302}\u{8f7d}\u{70b9}\u{ff0c}\u{65b9}\u{5411}\u{952e}\u{6307}\u{5411}\u{78c1}\u{76d8}",
                "filter_desc" => "conns \u{8fc7}\u{6ee4} all/lan",
                "conn_order_desc" => "conns \u{6392}\u{5e8f}\u{4e09}\u{6001}",
                "net_io_desc" => "\u{5207}\u{7f51}\u{5361} / io \u{6a21}\u{5f0f}",
                "lan_order_desc" => "lan \u{6392}\u{5e8f}(ip / \u{4e3b}\u{673a}\u{540d} / mac / \u{63a5}\u{53e3})",
                "track_desc" => "\u{8be6}\u{60c5}\u{4e2d}\u{52fe}\u{9009}\u{8ffd}\u{8e2a}",
                "kill_desc" => "\u{8be6}\u{60c5}\u{4e2d} SIGTERM",
                "log_desc" => "\u{65e5}\u{5fd7}\u{5f55}\u{5236}\u{5f00}/\u{5173}",
                "sweep_desc" => "\u{626b}\u{63cf}\u{5f00}/\u{5173}",
                "refresh_desc" => "\u{5237}\u{65b0}\u{95f4}\u{9694}",
                "sel_scroll_desc" => "\u{9009}\u{4e2d} / \u{6eda}\u{52a8} / \u{62d6}\u{52a8}\u{6eda}\u{52a8}\u{6761}",
                "quit_menu_desc" => "\u{9000}\u{51fa} / \u{83dc}\u{5355}",
                "confirm_kill" => " 向 {name}(pid {pid})发送 SIGTERM?",
                "confirm_restart" => " 重启 {name}(pid {pid})?先 SIGTERM,再按原命令行拉起。",
                "yes" => "是",
                "no" => "否",
                "about_line" => " 本机监控:网络 / 局域网 / 磁盘 I/O / 连接 / 进程",
                "keys_header" => " \u{2500}\u{2500} 键位 \u{2500}\u{2500}",
                "exit_zoom" => "退出全屏",
                "unfocus" => "取消聚焦",
                "zoom" => "全屏",
                "kill" => "终止",
                "global_log" => "全局录制键",
                "group_general" => "通用",
                "group_graphs" => "图表",
                "group_recording" => "录制",
                "group_lan" => "局域网",
                "group_procs" => "连接与进程",
                "hint_track_on" => "[space] [x] 已跟踪",
                "hint_track_off" => "[space] [ ] 跟踪",
                "hint_copy" => "[y] 复制",
                "hint_close" => "[esc] 关闭",
                "hint_kill" => "[k] 终止 pid {p}",
                "hint_start" => "[s] 启动/重启",
                "running" => "运行中",
                "exited" => "已退出",
                "restarts_cmd" => "s 重启 `{cmd}`",
                _ => "",
            },
        }
    }
}

pub struct Config {
    pub lang: Lang,
    pub layout: LayoutMode,
    pub tick_ms: u64,
    pub graph_net: GraphMode,
    pub graph_disk: GraphMode,
    pub boxes: [bool; 6],
    pub log_interval_ms: u64,
    /// 0 = keep logs forever
    pub log_retention_days: u32,
    pub sweep_interval_s: u64,
    pub sweep: bool,
    /// log only processes pinned from the detail panel
    pub log_tracked_only: bool,
    /// expose the global kill key (advanced)
    pub allow_global_kill: bool,
    /// expose the global record hotkey `L` (advanced; default off so an
    /// accidental Shift+L never starts writing a log). Recording stays
    /// available via `--log` and the settings panel
    pub allow_global_log: bool,
    pub lan_sort: LanSort,
    pub conn_filter: ConnFilter,
    /// CONNS 墓碑行保留时长;0 = 关闭墓碑
    pub tombstone_ttl_ms: u64,
    /// "omarchy" = 跟随 omarchy 当前主题;其余为内嵌 btop 主题名
    pub theme: String,
    /// 运行中实时跟随 omarchy 主题文件重写(omarchy-theme-set);默认关:
    /// 非 omarchy 系统无意义,省一次每 tick 的 stat。CLI --follow-theme 可临时开
    pub theme_live_follow: bool,
    /// proc 分组默认展开(true)或折叠(false)
    pub proc_expand_default: bool,
    /// 退出进程账本保留分钟数(防 pid 账本无界增长);0 = 永久保留
    pub proc_exit_retention_min: u64,
    pub net_graph_coupled: bool,
    pub net_graph_scale_ratio: u32,
    pub conn_sort: ConnSort,
    pub proc_sort: ProcSort,
    /// 未知键/注释行原样保留(load 收集,content 回写):升级、降级、
    /// 用户手写内容都不因一次保存而丢失
    pub extra: Vec<String>,
    /// 已知键的坏值行(解析失败,用默认):load 时 stderr 警告一次——
    /// 静默回落等于"配置没生效"且没人知道
    pub bad_lines: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            extra: Vec::new(),
            bad_lines: Vec::new(),
            lang: Lang::En,
            layout: LayoutMode::Classic,
            // 首装默认 2.0s:采样刷新对监控场景足够,省电优先;配置文件里
            // 写了 tick_ms 的用户不受默认变化影响,+/- 热键仍 ±250ms
            tick_ms: 2000,
            graph_net: GraphMode::Hybrid,
            graph_disk: GraphMode::Centered,
            boxes: [true; 6],
            log_interval_ms: 60_000,
            log_retention_days: 7,
            sweep_interval_s: 60,
            sweep: true,
            log_tracked_only: false,
            allow_global_kill: false,
            lan_sort: LanSort::Ip,
            conn_filter: ConnFilter::All,
            tombstone_ttl_ms: 5000,
            theme: "omarchy".to_string(),
            theme_live_follow: false,
            proc_expand_default: false,
            proc_exit_retention_min: 30,
            net_graph_coupled: false,
            net_graph_scale_ratio: 5,
            conn_sort: ConnSort::Proc,
            proc_sort: ProcSort::NetSum,
            allow_global_log: false,
        }
    }
}

fn parse_layout(s: &str) -> Option<LayoutMode> {
    match s {
        "classic" => Some(LayoutMode::Classic),
        "wide" => Some(LayoutMode::Wide),
        "tall" => Some(LayoutMode::Tall),
        _ => None,
    }
}

/// 原子写崩溃残留的 tmp(`<stem>.tmp.<pid>[.<seq>]`)启动时顺手清:
/// SIGKILL 落在 create 与 rename 之间会留小文件,每次崩溃一个,无人
/// 收拾就永远躺在配置目录里。pid 已死才删——并发实例在写的 tmp 不动;
/// kill 探活的 EPERM(pid 活着但属他人)只能说明原主死后 pid 被回收
/// (他人实例写不进本人 HOME),一样当死处理。尾巴不是纯数字/点的不
/// 认,不误伤同目录其他文件
pub(crate) fn sweep_stale_atomic_tmp(dir: &std::path::Path, stem: &str) {
    #[cfg(not(unix))]
    let _ = (dir, stem);
    #[cfg(unix)]
    {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        let prefix = format!("{stem}.tmp.");
        for e in rd.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            let Some(rest) = name.strip_prefix(&prefix) else {
                continue;
            };
            if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit() || c == '.') {
                continue;
            }
            let Some(pid) = rest.split('.').next().and_then(|p| p.parse::<u32>().ok()) else {
                continue;
            };
            if unsafe { libc::kill(pid as i32, 0) } != 0 {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

fn parse_graph(s: &str) -> Option<GraphMode> {
    match s {
        "bar" => Some(GraphMode::Solid),
        "center" => Some(GraphMode::Centered),
        "line" => Some(GraphMode::Line),
        "heart" => Some(GraphMode::Heartbeat),
        "hybrid" => Some(GraphMode::Hybrid),
        "block" => Some(GraphMode::Block),
        _ => None,
    }
}

impl Config {
    pub fn config_dir() -> Option<PathBuf> {
        let base = match std::env::var("XDG_CONFIG_HOME") {
            Ok(x) if !x.is_empty() => PathBuf::from(x),
            _ => PathBuf::from(std::env::var("HOME").ok()?).join(".config"),
        };
        Some(base.join("ltop"))
    }

    pub fn path() -> Option<PathBuf> {
        Self::config_dir().map(|d| d.join("config.conf"))
    }

    /// One-time rename of legacy `lanmon` dirs so existing config survives the
    /// project rename.
    pub fn migrate_legacy_dirs() {
        if let Ok(home) = std::env::var("HOME") {
            for (old, new) in [
                // localist-top → ltop(2026-10-21 更名);新的在前:两者都在时新者优先
                (
                    PathBuf::from(&home).join(".config/localist-top"),
                    PathBuf::from(&home).join(".config/ltop"),
                ),
                (
                    PathBuf::from(&home).join(".local/state/localist-top"),
                    PathBuf::from(&home).join(".local/state/ltop"),
                ),
                (
                    PathBuf::from(&home).join(".config/lanmon"),
                    PathBuf::from(&home).join(".config/ltop"),
                ),
                (
                    PathBuf::from(&home).join(".local/state/lanmon"),
                    PathBuf::from(&home).join(".local/state/ltop"),
                ),
            ] {
                if old.exists() && !new.exists() {
                    let _ = fs::rename(&old, &new);
                }
            }
        }
    }

    pub fn load() -> Self {
        // 测试与宿主用户配置双向隔离:App::new 读真实 config 会让渲染类
        // 测试随宿主的 boxes/lang/layout 漂移(实测:宿主 config 里被误
        // hide 的盒子令 Air 上 4 个渲染测试失败);save 同理 no-op
        #[cfg(test)]
        {
            Self::default()
        }
        #[cfg(not(test))]
        {
            Self::load_persisted()
        }
    }

    #[cfg(not(test))]
    fn load_persisted() -> Self {
        let mut cfg = Self::default();
        let Some(path) = Self::path() else {
            return cfg;
        };
        // 上次崩溃/kill -9 残留的原子写 tmp 顺手清(pid 已死的才删)
        if let Some(dir) = path.parent() {
            sweep_stale_atomic_tmp(dir, "config");
        }
        let unreadable = cfg.read_from(&path);
        // 出声:读不动 / 不是 UTF-8 / 坏值行——静默回落等于「配置没生效」
        // 且没人知道(fleet 的同款纪律)。Config::load 每次运行会被调多次
        // (App::new/boot,fleet 表格模式每轮一次),只警告一次
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            if let Some(w) = unreadable {
                eprintln!("ltop: {w}");
            }
            for bad in &cfg.bad_lines {
                let bad = crate::sanitize_text(bad);
                eprintln!(
                    "ltop: config line not in effect — bad value, default kept (the line stays in the file): {bad}"
                );
            }
        }
        cfg
    }

    /// 读 `path` 处的配置盖到 self 上(load_persisted 的内核;测试带临时
    /// 文件直调)。返回 Some(警告文案) = 文件在却读不动 / 不是 UTF-8,出声
    /// 归调用方;None = 读到了,**或者文件不存在**——还没建过 config.conf
    /// 是每个新装用户的常态,不是错误,一个字都不该出声。第八轮把
    /// NotFound 并进「读不动」一起警告:新装机器上连 `fleet --help` 都先
    /// 吐一行 cannot read config,TUI 启动时那行还留在屏幕上(修后复查时
    /// 沙箱 HOME 里抓到——两台开发机都有配置文件,实机从没见过)
    fn read_from(&mut self, path: &Path) -> Option<String> {
        match fs::read(path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => {
                    // UTF-8 BOM:编辑器存成 "UTF-8 with BOM" 会在文件头前置
                    // U+FEFF,首行键变成 "U+FEFF+lang" 静默落未知行(fleet
                    // 的 cfg.rs 在 parse 入口剥同一个坑)
                    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
                    for line in text.lines() {
                        self.apply_line(line);
                    }
                    None
                }
                Err(_) => Some(format!(
                    "config file is not valid UTF-8 — using defaults ({})",
                    path.display()
                )),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => Some(format!(
                "cannot read config — using defaults ({e}) ({})",
                path.display()
            )),
        }
    }

    /// 单行应用(load_persisted 的循环体;测试直调以覆盖未知键保留)
    fn apply_line(&mut self, line: &str) {
        let Some((k, v)) = line.split_once('=') else {
            self.extra.push(line.to_string());
            return;
        };
        let (k, v) = (k.trim(), v.trim());
        // 布尔键统一收口:只认 true/false,其余进坏值行(警告+保留)
        macro_rules! bool_key {
            ($field:expr) => {{
                match v {
                    "true" => $field = true,
                    "false" => $field = false,
                    _ => {
                        self.bad_lines.push(line.to_string());
                        self.extra.push(line.to_string());
                    }
                }
            }};
        }
        // 枚举键统一收口:值不在 label 集合里 = 坏值行(警告+保留)。
        // label 必须与 collect 侧 *::label() 一致(conn_sort 的 "proc" 曾
        // 只写不读——默认一翻就会静默回退,评审轮 8)
        macro_rules! enum_key {
            ($field:expr, {$($lit:literal => $variant:expr),* $(,)?}) => {{
                match v {
                    $($lit => $field = $variant,)*
                    _ => {
                        self.bad_lines.push(line.to_string());
                        self.extra.push(line.to_string());
                    }
                }
            }};
        }
        macro_rules! num_key {
            ($field:expr, $ty:ty, $lo:expr, $hi:expr) => {{
                match v.parse::<$ty>() {
                    Ok(x) => $field = x.clamp($lo, $hi),
                    Err(_) => {
                        self.bad_lines.push(line.to_string());
                        self.extra.push(line.to_string());
                    }
                }
            }};
        }
        match k {
            "lang" => match Lang::parse(v) {
                Some(x) => self.lang = x,
                None => {
                    self.bad_lines.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            },
            "layout" => match parse_layout(v) {
                Some(x) => self.layout = x,
                None => {
                    self.bad_lines.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            },
            "tick_ms" => {
                num_key!(self.tick_ms, u64, 250, 5000);
            }
            "graph_net" => match parse_graph(v) {
                Some(x) => self.graph_net = x,
                None => {
                    self.bad_lines.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            },
            "graph_disk" => match parse_graph(v) {
                Some(x) => self.graph_disk = x,
                None => {
                    self.bad_lines.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            },
            "boxes" => {
                // 6 位 0/1 之外(长度不对/混入别的字符)按坏值行处理:
                // all-off 守卫会把用户意图整个吞掉,得让他看见
                if v.len() == 6 && v.chars().all(|c| c == '0' || c == '1') {
                    for (i, c) in v.chars().enumerate() {
                        self.boxes[i] = c == '1';
                    }
                    // never allow everything off:全关是用户意图无法兑现
                    // 的形状,按坏值行出声,不许静默翻成全开
                    if !self.boxes.iter().any(|&b| b) {
                        self.bad_lines.push(line.to_string());
                        self.extra.push(line.to_string());
                    }
                } else {
                    self.bad_lines.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            }
            "log_interval_ms" => {
                num_key!(self.log_interval_ms, u64, 1000, 3_600_000);
            }
            "log_retention_days" => {
                num_key!(self.log_retention_days, u32, 0, u32::MAX);
            }
            "sweep_interval_s" => {
                num_key!(self.sweep_interval_s, u64, 5, 86_400);
            }
            "sweep" => {
                bool_key!(self.sweep);
            }
            "log_tracked_only" => {
                bool_key!(self.log_tracked_only);
            }
            "allow_global_kill" => {
                bool_key!(self.allow_global_kill);
            }
            "allow_global_log" => {
                bool_key!(self.allow_global_log);
            }
            "lan_sort" => {
                enum_key!(self.lan_sort, {
                    "ip" => LanSort::Ip,
                    "host" => LanSort::Hostname,
                    "mac" => LanSort::Mac,
                    "iface" => LanSort::Iface,
                });
            }
            "tombstone_ttl_ms" => match v.parse() {
                Ok(x) => self.tombstone_ttl_ms = x,
                Err(_) => {
                    self.bad_lines.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            },
            "proc_expand_default" => {
                bool_key!(self.proc_expand_default);
            }
            "proc_exit_retention_min" => match v.parse() {
                Ok(x) => self.proc_exit_retention_min = x,
                Err(_) => {
                    self.bad_lines.push(line.to_string());
                    self.extra.push(line.to_string());
                }
            },
            "net_graph_coupled" => {
                bool_key!(self.net_graph_coupled);
            }
            "net_graph_scale_ratio" => {
                num_key!(self.net_graph_scale_ratio, u32, 2, 20);
            }
            "theme" => {
                // 空值是有意的「清除回默认」语义,不是坏值:静默收下、
                // 不进坏值行——与其余键的坏值警告口径不同,这里是声明过
                // 的 deliberate 差异(配置矩阵复核时记录)
                if !v.is_empty() {
                    self.theme = v.to_string();
                }
            }
            "theme_live_follow" => {
                bool_key!(self.theme_live_follow);
            }
            "conn_filter" => {
                enum_key!(self.conn_filter, {
                    "all" => ConnFilter::All,
                    "lan" => ConnFilter::Lan,
                    "tcp" => ConnFilter::Tcp,
                    "udp" => ConnFilter::Udp,
                });
            }
            "conn_sort" => {
                enum_key!(self.conn_sort, {
                    "name" => ConnSort::Name,
                    "rate" => ConnSort::Rate,
                    "sum" => ConnSort::Sum,
                    "proc" => ConnSort::Proc,
                });
            }
            "proc_sort" => {
                enum_key!(self.proc_sort, {
                    "name" => ProcSort::Name,
                    "net-sum" => ProcSort::NetSum,
                    "net-rate" => ProcSort::NetRate,
                    "disk-sum" => ProcSort::DiskSum,
                    "disk-rate" => ProcSort::DiskRate,
                });
            }
            _ => self.extra.push(line.to_string()),
        }
    }

    pub fn content(&self) -> String {
        let mut out = self.content_lines();
        for line in &self.extra {
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    /// 已知键内容(固定顺序);extra 行由 content() 追加
    fn content_lines(&self) -> String {
        let boxes: String = self
            .boxes
            .iter()
            .map(|&b| if b { '1' } else { '0' })
            .collect();
        format!(
            "lang = {}\nlayout = {}\ntick_ms = {}\ngraph_net = {}\ngraph_disk = {}\nboxes = {}\nlog_interval_ms = {}\nlog_retention_days = {}\nsweep_interval_s = {}\nsweep = {}\nlog_tracked_only = {}\nallow_global_kill = {}\nallow_global_log = {}\nlan_sort = {}\nconn_filter = {}\nconn_sort = {}\nproc_sort = {}\ntombstone_ttl_ms = {}\ntheme = {}\ntheme_live_follow = {}\nproc_expand_default = {}\nproc_exit_retention_min = {}\nnet_graph_coupled = {}\nnet_graph_scale_ratio = {}\n",
            self.lang.label(),
            match self.layout {
                LayoutMode::Classic => "classic",
                LayoutMode::Wide => "wide",
                LayoutMode::Tall => "tall",
            },
            self.tick_ms,
            self.graph_net.label(),
            self.graph_disk.label(),
            boxes,
            self.log_interval_ms,
            self.log_retention_days,
            self.sweep_interval_s,
            self.sweep,
            self.log_tracked_only,
            self.allow_global_kill,
            self.allow_global_log,
            self.lan_sort.label(),
            self.conn_filter.label(),
            self.conn_sort.label(),
            self.proc_sort.label(),
            self.tombstone_ttl_ms,
            self.theme,
            self.theme_live_follow,
            self.proc_expand_default,
            self.proc_exit_retention_min,
            self.net_graph_coupled,
            self.net_graph_scale_ratio,
        )
    }

    #[cfg(not(test))]
    pub fn save(&self) {
        if let Some(dir) = Self::config_dir() {
            if fs::create_dir_all(&dir).is_ok() {
                if let Some(path) = Self::path() {
                    let _ = Self::write_atomic(&path, &self.content());
                }
            }
        }
    }

    /// 原子写:同目录 tmp + rename,断电/崩溃不会留下半截 config。
    /// tmp 带 pid 且 create_new:并发实例互不踩踏、不跟随预置的同名链接;
    /// 既有文件的自定义权限(如 600)经 rename 存续
    fn write_atomic(path: &std::path::Path, content: &str) -> std::io::Result<()> {
        use std::io::Write;
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        let mode = fs::metadata(path).ok().map(|m| m.permissions());
        // rename 前落盘(fleet 的同款修复);失败路径一律收走 tmp,不
        // 留垃圾文件
        let outcome = (|| -> std::io::Result<()> {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            f.write_all(content.as_bytes())?;
            f.sync_all()?;
            if let Some(p) = mode {
                let _ = fs::set_permissions(&tmp, p);
            }
            fs::rename(&tmp, path)
        })();
        if outcome.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        outcome
    }
    // 测试环境 no-op:不写宿主真实 config(与 load 隔离配套)
    #[cfg(test)]
    pub fn save(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_labels_all_parse_back() {
        // conn_sort 的 "proc" 曾只写不读(label 是 proc,解析只认
        // name/rate/sum)——默认一翻就会静默回退所有 proc-sort 用户
        let c = Config {
            conn_sort: ConnSort::Proc,
            ..Default::default()
        };
        let text = c.content();
        let mut back = Config::default();
        for line in text.lines() {
            back.apply_line(line);
        }
        assert_eq!(
            back.conn_sort,
            ConnSort::Proc,
            "自己写出的 label 必须能读回"
        );
        assert!(
            back.bad_lines.is_empty(),
            "自己写出的内容不得有坏值行: {:?}",
            back.bad_lines
        );
    }

    #[test]
    fn bad_bool_and_enum_values_warn_and_stay() {
        let mut c = Config::default();
        c.apply_line("sweep = 1");
        c.apply_line("conn_sort = procx");
        c.apply_line("boxes = xyz");
        assert_eq!(c.bad_lines.len(), 3, "{:?}", c.bad_lines);
        assert!(c.extra.iter().any(|l| l.contains("sweep = 1")));
        assert!(c.extra.iter().any(|l| l.contains("boxes = xyz")));
        assert!(c.sweep, "坏值不改动默认");
        assert!(c.boxes.iter().all(|&b| b), "all-off 守卫保住默认");
    }

    /// 带序号的临时 config.conf 路径(目录已建)
    fn tmp_config(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("ltop-cfg-read-{}-{tag}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.conf")
    }

    #[test]
    fn a_missing_config_file_is_the_normal_first_run_not_an_error() {
        // 新装用户没有 config.conf:默认值,且不产出任何警告文案。第八轮
        // 的「读不动要出声」把 NotFound 也算了进去——`fleet --help` 都先吐
        // 一行 cannot read config
        let path = tmp_config("missing");
        let mut c = Config::default();
        assert_eq!(c.read_from(&path), None);
        assert_eq!(c.tick_ms, Config::default().tick_ms);
        assert!(matches!(c.lang, Lang::En), "没文件 = 默认语言");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_unreadable_config_file_speaks_up() {
        // 用「文件的位置是个目录」制造读失败:不是 NotFound,也不靠 chmod
        // (root 下 chmod 拦不住读)
        let path = tmp_config("unreadable");
        std::fs::create_dir_all(&path).unwrap();
        let mut c = Config::default();
        let warning = c.read_from(&path).expect("文件在却读不动,必须出声");
        assert!(
            warning.starts_with("cannot read config — using defaults"),
            "{warning}"
        );
        assert!(warning.contains("config.conf"), "{warning}");
        assert_eq!(c.tick_ms, Config::default().tick_ms, "默认值不动");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_non_utf8_config_file_speaks_up() {
        let path = tmp_config("utf8");
        std::fs::write(&path, [0xff, 0xfe, 0xfd, b'\n']).unwrap();
        let mut c = Config::default();
        let warning = c.read_from(&path).expect("不是 UTF-8,必须出声");
        assert!(
            warning.starts_with("config file is not valid UTF-8 — using defaults"),
            "{warning}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_present_config_file_is_applied_including_its_bad_lines() {
        let path = tmp_config("applied");
        std::fs::write(&path, "lang = zh\nsweep = maybe\n").unwrap();
        let mut c = Config::default();
        assert_eq!(c.read_from(&path), None, "读到了就没有读盘警告");
        assert!(matches!(c.lang, Lang::Zh));
        assert_eq!(c.bad_lines, vec!["sweep = maybe".to_string()]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn content_preserves_extra_lines() {
        let mut cfg = Config::default();
        cfg.apply_line("# hand-written note");
        cfg.apply_line("custom_thing = 7");
        cfg.apply_line("lang = zh");
        let out = cfg.content();
        assert!(out.contains("# hand-written note"), "注释行要回写");
        assert!(out.contains("custom_thing = 7"), "未知键要回写");
        assert!(out.contains("lang = zh"));
        assert!(
            out.starts_with("lang = "),
            "已知键仍在固定头部,extra 只追加在尾"
        );
    }

    #[test]
    fn write_atomic_replaces_and_leaves_no_tmp() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("ltop-cfg-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.conf");
        Config::write_atomic(&p, "first").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "first");
        Config::write_atomic(&p, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "second");
        assert!(
            !dir.join("config.conf.tmp").exists(),
            "tmp 必须被 rename 吃掉"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_removes_only_dead_pid_tmps() {
        use std::process::Command;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("ltop-sweep-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 活 pid:真子进程攥着(并发实例在写的 tmp 不许动)
        let mut alive = Command::new("sleep").arg("30").spawn().unwrap();
        let alive_pid = alive.id();
        // 死 pid:spawn 后立刻 wait,确定已死
        let mut doomed = Command::new("sleep").arg("0").spawn().unwrap();
        let dead_pid = doomed.id();
        let _ = doomed.wait();
        let keep = dir.join(format!("config.tmp.{alive_pid}"));
        let stale = dir.join(format!("config.tmp.{dead_pid}.3"));
        let junk = dir.join("config.tmp.notapid");
        let stranger = dir.join("unrelated.file");
        for f in [&keep, &stale, &junk, &stranger] {
            std::fs::write(f, b"x").unwrap();
        }
        sweep_stale_atomic_tmp(&dir, "config");
        assert!(keep.exists(), "活 pid 的 tmp 不许动");
        assert!(!stale.exists(), "死 pid 的 tmp 要清");
        assert!(junk.exists(), "非数字尾巴不认");
        assert!(stranger.exists(), "别的文件不碰");
        let _ = alive.kill();
        let _ = alive.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
