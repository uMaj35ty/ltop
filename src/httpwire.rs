//! 手写 HTTP/1.1 单端点线缆层:`ltop serve` 的服务端与 fleet 管理机的
//! 客户端共用。只有一个端点、两端都是自己的代码、形状固定——~150 行
//! 可全测的纯 std 实现,不引入 HTTP 依赖(供应链门禁从宽;仓库对解析
//! 器的既有纪律:防御性、封顶、恒定时间比较)。
//!
//! 协议约定:一连接一请求,`Connection: close`;`GET /json`;认证
//! `Authorization: Bearer <token>`(恒定时间比较);请求/响应头 16 KiB、
//! 正文 8 MiB 封顶;请求头另有 10 秒总时限(调用方的逐读超时会被
//! 慢速滴答不断重置,没有总时限的话一条头能拖到一天)。

use std::io::{Read, Write};
use std::time::{Duration, Instant};

/// 请求头/响应头封顶(字节)
pub(crate) const MAX_HEAD: usize = 16 * 1024;
/// 正文封顶(对齐 fleet 拉取端的 8 MiB 口径)
pub(crate) const MAX_BODY: usize = 8 * 1024 * 1024;

/// serve 处理一次连接的结果(打日志用,不含任何敏感值)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Served {
    Ok,
    Forbidden,
    NotFound,
    BadRequest,
}

/// 恒定时间比较:长度不同立即 false(长度本身不是秘密),等长时把
/// 全部字节异或完再判——不因首个不同字节提前返回
fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 请求头总时限(调用方设定的逐读超时每次成功读都会重置,慢速滴答
/// 客户端可以无限拖住一条连接——这里给硬上限)
const HEAD_DEADLINE: Duration = Duration::from_secs(10);

/// 请求头读取的结果
enum Head {
    Complete(String),
    TooLarge,
    /// 对端闭嘴/断开/总超时
    Eof,
}

/// 读出请求头(读到 \r\n\r\n 为止)。逐读超时由调用方设,这里补总时限
fn read_head<S: Read>(s: &mut S, deadline: Duration) -> Head {
    let started = Instant::now();
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        if head.len() > MAX_HEAD {
            return Head::TooLarge;
        }
        if started.elapsed() >= deadline {
            return Head::Eof;
        }
        let n = match s.read(&mut buf) {
            Ok(0) | Err(_) => return Head::Eof,
            Ok(n) => n,
        };
        head.extend_from_slice(&buf[..n]);
        // 封顶在读完后再查一次:终结符和溢出可能落在同一次 read 里,
        // 只查循环顶部的话 MAX_HEAD+1023 字节的头也能被收下
        if head.len() > MAX_HEAD {
            return Head::TooLarge;
        }
        if let Some(pos) = find_head_end(&head) {
            return Head::Complete(String::from_utf8_lossy(&head[..pos]).into_owned());
        }
    }
}

/// 服务端:处理一条连接上的单个请求并写响应(调用方随后关流)。
/// 请求/响应都按既定形状解析,不认识的头一律忽略。
pub(crate) fn serve_one<S: Read + Write>(s: &mut S, token: &str, body: &[u8]) -> Served {
    let head = match read_head(s, HEAD_DEADLINE) {
        Head::Complete(t) => t,
        // 超大头:与 503 同款纪律——先短暂排水再回包。还在发头的客户端
        // 收不到 431 只会看见 ECONNRESET(实弹实测);500ms 内排不完也
        // 要把回包送出去
        Head::TooLarge => {
            let _ = read_head(s, Duration::from_millis(500));
            respond(s, 431, b"request too large\n");
            return Served::BadRequest;
        }
        Head::Eof => {
            respond(s, 400, b"incomplete request\n");
            return Served::BadRequest;
        }
    };
    let mut lines = head.split("\r\n");
    let Some(reqline) = lines.next() else {
        respond(s, 400, b"bad request line\n");
        return Served::BadRequest;
    };
    // "GET /json HTTP/1.1" —— 方法与路径必须逐字对上
    let mut parts = reqline.split_whitespace();
    let ok_req = parts.next() == Some("GET")
        && parts.next() == Some("/json")
        && parts.next().is_some_and(|v| v.starts_with("HTTP/1."));
    if !ok_req {
        respond(s, 404, b"not found\n");
        return Served::NotFound;
    }
    let auth = lines
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("authorization")
                .then(|| v.trim().to_string())
        })
        .next()
        .unwrap_or_default();
    let given = auth.strip_prefix("Bearer ").unwrap_or("");
    if !ct_eq(given, token) {
        respond(s, 403, b"forbidden\n");
        return Served::Forbidden;
    }
    respond(s, 200, body);
    Served::Ok
}

/// 找 "\r\n\r\n" 的结束位置(返回头区末尾偏移)
fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

/// 非 200 的裸响应(serve 的防御路径);先把请求头读干净再应答——
/// 不读就回包关流的话,客户端的请求字节会打在一个已关闭的 socket 上,
/// 内核回 RST 把已写出的状态码一起冲掉,客户端只能看到连接重置
pub(crate) fn serve_unavailable<S: Read + Write>(s: &mut S) -> Served {
    let _ = read_head(s, HEAD_DEADLINE);
    respond_status(s, 503);
    Served::BadRequest
}

/// 连接数超限的 503:同样先清掉请求头(短时限——accept 线程还要回头
/// 接客,不能为垃圾客户端等满 10 秒)
pub(crate) fn serve_busy<S: Read + Write>(s: &mut S) -> Served {
    let _ = read_head(s, Duration::from_millis(500));
    respond_status(s, 503);
    Served::BadRequest
}

/// 裸状态码响应(503 兜底用)
pub(crate) fn respond_status<S: Write>(s: &mut S, status: u16) {
    respond(
        s, status, b"{}
",
    );
}

fn respond<S: Write>(s: &mut S, status: u16, body: &[u8]) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body));
    let _ = s.flush();
}

/// 客户端半边:写请求(管理机把它写进 `ssh -W` 的 stdin)
pub(crate) fn write_request<W: Write>(w: &mut W, token: &str) -> std::io::Result<()> {
    let req = format!(
        "GET /json HTTP/1.1\r\nHost: ltop\r\nAuthorization: Bearer {token}\r\n\
         Connection: close\r\n\r\n"
    );
    w.write_all(req.as_bytes())
}

/// 客户端半边:从完整响应字节(EOF 收尾)里解析出正文。
/// 服务端一连接一请求、Connection: close,EOF 就是正文终点
pub(crate) fn read_response(buf: &[u8]) -> Result<Vec<u8>, String> {
    if buf.len() > MAX_HEAD + MAX_BODY {
        return Err("response over the size cap".into());
    }
    let pos = find_head_end(buf).ok_or_else(|| "response head truncated".to_string())?;
    let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "not an HTTP response".to_string())?;
    if status != 200 {
        return Err(format!("http status {status}"));
    }
    let body = &buf[pos..];
    // Content-Length 若在:正文按它取(防尾部粘连);否则信 EOF
    let len = head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<usize>().ok())
            .flatten()
    });
    match len {
        Some(n) if n <= body.len() => Ok(body[..n].to_vec()),
        // 对端声称的正文超过 8 MiB 封顶(读端按 cap 截停):自述原因,
        // 别让调用方把超限误读成"撕裂响应"
        Some(n) if n > MAX_BODY => Err(format!(
            "response exceeds the {} MiB cap ({n})",
            MAX_BODY / (1024 * 1024)
        )),
        Some(n) => Err(format!("body shorter than content-length ({n})")),
        None => Ok(body.to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// 内存双工流:read 出 self.read 的内容,write 收进 self.written
    struct Mock {
        read: Cursor<Vec<u8>>,
        written: Vec<u8>,
    }
    impl Read for Mock {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            self.read.read(out)
        }
    }
    impl Write for Mock {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn serve_serves_json_with_the_bearer_token() {
        let mut m = Mock {
            read: Cursor::new(b"GET /json HTTP/1.1\r\nAuthorization: Bearer abc\r\n\r\n".to_vec()),
            written: Vec::new(),
        };
        assert_eq!(serve_one(&mut m, "abc", b"{\"x\":1}"), Served::Ok);
        let out = String::from_utf8(m.written).unwrap();
        assert!(out.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(out.contains("Content-Length: 7"));
        assert!(out.ends_with("{\"x\":1}"));
    }

    #[test]
    fn wrong_token_or_path_is_rejected() {
        let req = |path: &str, tok: &str| {
            format!("GET {path} HTTP/1.1\r\nAuthorization: Bearer {tok}\r\n\r\n")
        };
        let mut m = Mock {
            read: Cursor::new(req("/json", "wrong").into_bytes()),
            written: Vec::new(),
        };
        assert_eq!(serve_one(&mut m, "abc", b"{}"), Served::Forbidden);
        assert!(String::from_utf8(m.written)
            .unwrap()
            .starts_with("HTTP/1.1 403"));
        let mut m = Mock {
            read: Cursor::new(req("/other", "abc").into_bytes()),
            written: Vec::new(),
        };
        assert_eq!(serve_one(&mut m, "abc", b"{}"), Served::NotFound);
        // 缺认证头:同为 403(不给探测者"路径对但没带 token"的信号差异)
        let mut m = Mock {
            read: Cursor::new(b"GET /json HTTP/1.1\r\n\r\n".to_vec()),
            written: Vec::new(),
        };
        assert_eq!(serve_one(&mut m, "abc", b"{}"), Served::Forbidden);
    }

    #[test]
    fn oversized_or_incomplete_requests_are_dropped() {
        // 2×封顶:头结束符远在封顶之后,循环顶部的检查必然先触发
        let big = format!(
            "GET /json HTTP/1.1\r\nX: {}\r\n\r\n",
            "a".repeat(MAX_HEAD * 2)
        );
        let mut m = Mock {
            read: Cursor::new(big.into_bytes()),
            written: Vec::new(),
        };
        assert_eq!(serve_one(&mut m, "t", b"{}"), Served::BadRequest);
        let mut m = Mock {
            read: Cursor::new(b"GET /json HTTP/1.1\r\n".to_vec()), // 客户端中途闭嘴
            written: Vec::new(),
        };
        assert_eq!(serve_one(&mut m, "t", b"{}"), Served::BadRequest);
    }

    #[test]
    fn client_reads_body_and_enforces_the_cap() {
        let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n{\"x\"";
        assert_eq!(read_response(resp).unwrap(), b"{\"x\"");
        // 没有 Content-Length:信 EOF
        let resp = b"HTTP/1.1 200 OK\r\n\r\ntail-body";
        assert_eq!(read_response(resp).unwrap(), b"tail-body");
        // 非 200:带状态报错
        let resp = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(read_response(resp).unwrap_err(), "http status 403");
        // 头被截断 / 不是 HTTP
        assert!(read_response(b"HTTP/1.1 200 OK\r\n").is_err());
        assert!(read_response(b"hello there").is_err());
    }

    #[test]
    fn token_compare_is_constant_time_in_shape() {
        // 行为面:等值 true、不等 false、长度不等 false(不走逐字节循环)
        assert!(ct_eq("abc", "abc"));
        assert!(!ct_eq("abc", "abd"));
        assert!(!ct_eq("abc", "abcd"));
    }

    /// 慢速滴答客户端:逐读超时每次成功读都会重置,总时限必须兜底
    /// (1 字节/5s 的滴答能把一条头拖到以天计)
    #[test]
    fn a_trickling_head_hits_the_total_deadline() {
        struct Trickle(u32);
        impl Read for Trickle {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.0 >= 3 {
                    return Ok(0);
                }
                self.0 += 1;
                out[0] = b'a';
                std::thread::sleep(Duration::from_millis(40));
                Ok(1)
            }
        }
        let started = Instant::now();
        let mut t = Trickle(0);
        let head = read_head(&mut t, Duration::from_millis(60));
        assert!(matches!(head, Head::Eof), "总超时按不完整请求收场");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "不许拖远超总时限:{:?}",
            started.elapsed()
        );
    }

    /// 预热期兜底:503 之前必须把请求头读完——不读就回包关流,客户端
    /// 的请求字节会触发 RST,连 503 都看不到(实测)
    #[test]
    fn serve_unavailable_reads_the_request_then_answers_503() {
        let mut m = Mock {
            read: Cursor::new(b"GET /json HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n".to_vec()),
            written: Vec::new(),
        };
        assert_eq!(serve_unavailable(&mut m), Served::BadRequest);
        let out = String::from_utf8(m.written).unwrap();
        assert!(out.starts_with("HTTP/1.1 503"), "{out}");
    }

    /// 超限 503 同样先清请求头(短时限版):不读就回包 = 客户端只见 RST
    #[test]
    fn serve_busy_drains_then_answers_503() {
        let mut m = Mock {
            read: Cursor::new(b"GET /json HTTP/1.1\r\n\r\n".to_vec()),
            written: Vec::new(),
        };
        assert_eq!(serve_busy(&mut m), Served::BadRequest);
        assert!(String::from_utf8(m.written)
            .unwrap()
            .starts_with("HTTP/1.1 503"));
    }

    /// 硬上限:终结符与溢出落在同一次 read 里也必须拒(旧版只查循环
    /// 顶部,带终结符的 MAX_HEAD+1023 字节头能混进来)
    #[test]
    fn head_just_over_cap_with_terminator_is_rejected() {
        let pad = "a".repeat(MAX_HEAD - 23);
        let req = format!("GET /json HTTP/1.1\r\nX: {pad}\r\n\r\n");
        assert_eq!(req.len(), MAX_HEAD + 4, "夹具:略超上限且带终结符");
        let mut m = Mock {
            read: Cursor::new(req.into_bytes()),
            written: Vec::new(),
        };
        assert_eq!(serve_one(&mut m, "t", b"{}"), Served::BadRequest);
        assert!(String::from_utf8(m.written)
            .unwrap()
            .starts_with("HTTP/1.1 431"));
    }
}
