//! Session monitoring log: periodic JSONL snapshots of per-process totals
//! (network bytes + disk bytes) for post-hoc analysis of abnormal processes.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// 录制的单会话字节上限:录制是排障用的,不是归档——繁忙桌面约
/// 80-300KB/行(默认 60s 一行)≈ 150-300MB/天,无上限的长跑会话会
/// 把盘吃穿(殃及同机其他服务)。到顶自动停,原因走 last_error 通道
/// (状态行 recording 行可见)。watch 采集共用同一上限。
pub(crate) const MAX_RECORD_BYTES: u64 = 256 * 1024 * 1024;

pub struct MonLog {
    pub enabled: bool,
    pub interval: Duration,
    /// days to keep session files; 0 = never delete
    pub retention_days: u32,
    /// 本会话字节上限(到顶自动停);测试注入小值
    pub max_bytes: u64,
    written: u64,
    last: Instant,
    file: Option<(PathBuf, File)>,
    host: String,
    /// 最近一次录制失败的原因(短词):设置弹窗的 recording 行显示它,
    /// 不许"按了键没反应/盘满静默停"没人知道
    pub last_error: Option<String>,
}

impl MonLog {
    pub fn new(interval: Duration, retention_days: u32, host: String) -> Self {
        Self {
            enabled: false,
            interval,
            retention_days,
            max_bytes: MAX_RECORD_BYTES,
            written: 0,
            last: Instant::now(),
            file: None,
            host,
            last_error: None,
        }
    }

    /// Delete session logs older than the retention window. Returns the number
    /// of files removed. retention_days == 0 keeps everything.
    pub fn purge_old(&self) -> usize {
        if self.retention_days == 0 {
            return 0;
        }
        let cutoff = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
            .saturating_sub(self.retention_days as u64 * 86_400);
        let dir = log_dir();
        let Ok(rd) = fs::read_dir(&dir) else {
            return 0;
        };
        let mut removed = 0;
        for e in rd.flatten() {
            let path = e.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let Some(ts) = session_ts(name) else {
                continue;
            };
            if ts < cutoff && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    /// Start/stop recording; returns the log path when recording starts
    pub fn toggle(&mut self) -> Option<PathBuf> {
        if self.enabled {
            self.finalize();
            return None;
        }
        self.open_session_in(&log_dir())
    }

    /// 开新会话文件(目录可注入,测试用):头行、0600、字节计账从零
    fn open_session_in(&mut self, dir: &std::path::Path) -> Option<PathBuf> {
        if let Err(e) = fs::create_dir_all(dir) {
            self.last_error = Some(format!("dir: {e}"));
            return None;
        }
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // -<pid> 后缀:同秒双实例不再互相截断(截断者继续写旧偏移会产出
        // NUL 稀疏文件,report 计为 skipped,静默腐蚀)
        let path = dir.join(format!("ltop-log-{secs}-{}.jsonl", std::process::id()));
        // 会话日志记录全量连接对端/进程名/主机名,隐私敏感:建文件即
        // 0600,不依赖 umask(多用户系统的共享 home 下 644 可跨用户读);
        // 先 0644 再 chmod 会留一个可读窗口
        let f = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&path)
            }
            #[cfg(not(unix))]
            {
                fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&path)
            }
        };
        let f = match f {
            Ok(f) => f,
            Err(e) => {
                self.last_error = Some(format!("file: {e}"));
                return None;
            }
        };
        let mut file = (path.clone(), f);
        let host = json_str(&self.host);
        let iv = self.interval.as_secs();
        // 头行与快照行同一条纪律:写不动 = 自动停,不许"灯亮着实际没录"
        let header =
            format!("{{\"session_start\":{secs},\"host\":\"{host}\",\"interval_s\":{iv}}}");
        if writeln!(file.1, "{header}").is_err() {
            self.last_error = Some("write failed".to_string());
            return None;
        }
        self.file = Some(file);
        self.enabled = true;
        // 新会话从零计账:written 是进程级字段(App 终身一个 MonLog),
        // 不清零会让第二段录制继承上一段的字节计数,一开就被封顶停
        self.written = header.len() as u64 + 1;
        self.last_error = None;
        self.last = Instant::now();
        let _ = self.purge_old();
        Some(path)
    }

    /// Write a snapshot if the interval has elapsed (called every tick)
    pub fn maybe_write(&mut self, snap: &crate::snapshot::Snapshot) {
        if !self.enabled || self.last.elapsed() < self.interval {
            return;
        }
        self.last = Instant::now();
        self.write_snapshot_v2(snap);
    }

    /// Flush and close; report the log path on stderr so the user can find it
    pub fn finalize(&mut self) -> Option<PathBuf> {
        self.enabled = false;
        let (path, mut f) = self.file.take()?;
        let _ = f.flush();
        Some(path)
    }

    /// v2:全盒快照行(与 `ltop --json` 同 schema);tracked_only 时 procs
    /// 仅记录置顶进程
    fn write_snapshot_v2(&mut self, snap: &crate::snapshot::Snapshot) {
        let Some((_, f)) = self.file.as_mut() else {
            return;
        };
        let line = serde_json::to_string(snap).unwrap_or_default();
        let n = line.len() as u64 + 1;
        // 大小封顶:先查后写,超限的那行不落盘
        if self.written + n > self.max_bytes {
            self.enabled = false;
            self.last_error = Some(format!(
                "size cap {} MiB reached",
                self.max_bytes / (1024 * 1024)
            ));
            self.file = None;
            return;
        }
        if writeln!(f, "{line}").is_err() {
            // 磁盘满/句柄失效:静默丢行等于"记录还在"的假象——自动停,
            // 设置行的 recording 行显示原因
            self.enabled = false;
            self.last_error = Some("write failed".to_string());
            self.file = None;
        } else {
            self.written += n;
        }
    }
}

pub(crate) fn log_dir() -> PathBuf {
    if let Ok(x) = std::env::var("XDG_STATE_HOME") {
        if !x.is_empty() {
            return PathBuf::from(x).join("ltop");
        }
    }
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() => PathBuf::from(h).join(".local/state/ltop"),
        _ => PathBuf::from("/tmp/ltop"),
    }
}

/// unix ts from a `<prefix>-<ts>[-<pid>].jsonl` file name(新旧名兼容)。
/// monlog 清理只认 ltop-log-/session-(watch 产物 ltop-session-* 不归它管)
fn session_ts(name: &str) -> Option<u64> {
    parse_prefixed_ts(name, &["ltop-log-", "session-"])
}

/// replay 的会话文件发现:三类前缀都算(TUI monlog、watch 采集、旧版裸名)
pub(crate) fn session_file_ts(name: &str) -> Option<u64> {
    parse_prefixed_ts(name, &["ltop-log-", "ltop-session-", "session-"])
}

fn parse_prefixed_ts(name: &str, prefixes: &[&str]) -> Option<u64> {
    let stem = prefixes
        .iter()
        .find_map(|p| name.strip_prefix(p))?
        .strip_suffix(".jsonl")?;
    // 新文件名带 -<pid> 后缀(同秒碰撞防护);旧名是纯秒
    stem.split('-').next()?.parse::<u64>().ok()
}

pub(crate) fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn write_failure_auto_stops_and_records_the_reason() {
        let dir = std::env::temp_dir().join(format!("ltop-logtest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut log = MonLog::new(Duration::from_millis(1000), 7, "h".into());
        // 只读句柄:写入必失败(模拟盘满/句柄失效)
        let path = dir.join("ro.jsonl");
        std::fs::write(&path, "").unwrap();
        let ro = std::fs::OpenOptions::new().read(true).open(&path).unwrap();
        log.file = Some((path.clone(), ro));
        log.enabled = true;
        // 用 fleet 的夹具(字段全,免手写 Meta)
        let snap = crate::fleet::model::fixture::snap("h", 0.0, 0.0);
        log.write_snapshot_v2(&snap);
        assert!(!log.enabled, "写失败必须自动停");
        assert!(
            log.last_error.as_deref() == Some("write failed"),
            "原因要落 last_error: {:?}",
            log.last_error
        );
        assert!(log.file.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn size_cap_auto_stops_and_records_the_reason() {
        let dir = std::env::temp_dir().join(format!("ltop-logtest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut log = MonLog::new(Duration::from_millis(1000), 7, "h".into());
        log.max_bytes = u64::MAX;
        let path = dir.join("cap.jsonl");
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        log.file = Some((path.clone(), f));
        log.enabled = true;
        let snap = crate::fleet::model::fixture::snap("h", 0.0, 0.0);
        // 第一行落得下
        log.write_snapshot_v2(&snap);
        assert!(log.enabled, "没到顶必须继续录");
        // 收紧上限到"再写一行必超":自动停,原因落 last_error(与写失败
        // 同一条状态行通道)
        log.max_bytes = log.written + 1;
        log.write_snapshot_v2(&snap);
        assert!(!log.enabled, "到顶必须自动停");
        assert!(
            log.last_error
                .as_deref()
                .is_some_and(|e| e.starts_with("size cap ")),
            "原因要落 last_error: {:?}",
            log.last_error
        );
        assert!(log.file.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_session_starts_with_a_fresh_byte_budget() {
        let dir = std::env::temp_dir().join(format!("ltop-logtest2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut log = MonLog::new(Duration::from_millis(1000), 7, "h".into());
        log.max_bytes = u64::MAX;
        let snap = crate::fleet::model::fixture::snap("h", 0.0, 0.0);
        // 第一段:写一行后把上限收到恰好顶满,再写一行 → 封顶停
        log.open_session_in(&dir).unwrap();
        log.write_snapshot_v2(&snap);
        log.max_bytes = log.written;
        log.write_snapshot_v2(&snap);
        assert!(!log.enabled, "第一段顶满要停");
        // 第二段:开新会话计账必须从零(旧 bug = written 继承,一开就被封顶)
        log.open_session_in(&dir).unwrap();
        log.write_snapshot_v2(&snap);
        assert!(
            log.enabled,
            "第二段不许继承第一段的字节计数: {:?}",
            log.last_error
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn parses_session_file_names() {
        assert_eq!(session_ts("session-1792368483.jsonl"), Some(1792368483));
        assert_eq!(session_ts("ltop-log-1792368483.jsonl"), Some(1792368483));
        // -<pid> 后缀(同秒碰撞防护)与纯秒旧名都认
        assert_eq!(
            session_ts("ltop-log-1792368483-1234.jsonl"),
            Some(1792368483)
        );
        assert_eq!(session_ts("session-abc.jsonl"), None);
        assert_eq!(session_ts("other.jsonl"), None);
        assert_eq!(session_ts("session-12.txt"), None);
        // monlog 清理不碰 watch 采集产物
        assert_eq!(session_ts("ltop-session-1792368483.jsonl"), None);
        // replay 发现:三类前缀都认
        assert_eq!(
            session_file_ts("ltop-session-1792368483-99.jsonl"),
            Some(1792368483)
        );
        assert_eq!(
            session_file_ts("ltop-log-1792368483.jsonl"),
            Some(1792368483)
        );
        assert_eq!(
            session_file_ts("session-1792368483.jsonl"),
            Some(1792368483)
        );
        assert_eq!(session_file_ts("other.jsonl"), None);
    }
}
