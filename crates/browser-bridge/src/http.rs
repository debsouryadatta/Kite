//! Minimal HTTP/1.1 request-head parsing and the checks that gate the bridge.

use tokio::io::{AsyncRead, AsyncReadExt};

pub const MAX_HEAD: usize = 16 * 1024;

#[derive(Debug, Clone, Default)]
pub struct Head {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
}

impl Head {
    /// Case-insensitive header lookup (first match).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// True if a comma-separated header contains `token` (case-insensitive).
    pub fn header_has_token(&self, name: &str, token: &str) -> bool {
        self.header(name).is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
    }

    /// The path without its query string.
    pub fn route(&self) -> &str {
        self.path.split('?').next().unwrap_or("")
    }
}

/// Read bytes until the end of the request head. Returns `None` on EOF, oversize or garbage.
pub async fn read_head<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Option<Head>> {
    let mut buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    // Byte-at-a-time is fine for a few hundred bytes of head, and guarantees we never
    // consume the first WebSocket frame that may follow it.
    loop {
        let n = r.read(&mut byte).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.push(byte[0]);
        if buf.ends_with(b"\r\n\r\n") {
            break;
        }
        if buf.len() > MAX_HEAD {
            return Ok(None);
        }
    }
    Ok(parse_head(&buf))
}

pub fn parse_head(buf: &[u8]) -> Option<Head> {
    let text = std::str::from_utf8(buf).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let version = first.next()?;
    if !version.starts_with("HTTP/1.") || method.is_empty() || !path.starts_with('/') {
        return None;
    }
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (k, v) = line.split_once(':')?;
        headers.push((k.trim().to_string(), v.trim().to_string()));
    }
    Some(Head { method, path, headers })
}

/// The only Origin allowed to open `/ext`.
pub fn expected_origin(ext_id: &str) -> String {
    format!("chrome-extension://{ext_id}")
}

/// Strict, exact Origin check for the extension socket.
pub fn origin_allowed(origin: Option<&str>, ext_id: &str) -> bool {
    origin.is_some_and(|o| o == expected_origin(ext_id))
}

/// Host must be loopback: blocks DNS-rebinding pages from reaching `/status`.
pub fn host_allowed(host: Option<&str>) -> bool {
    let Some(h) = host else { return false };
    let name = if let Some(rest) = h.strip_prefix('[') {
        // [::1]:port
        rest.split(']').next().unwrap_or("")
    } else {
        h.rsplit_once(':').map_or(h, |(n, port)| if port.chars().all(|c| c.is_ascii_digit()) { n } else { h })
    };
    matches!(name.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "::1")
}

pub fn response(status: u16, reason: &str, content_type: &str, extra_headers: &[(&str, String)], body: &[u8]) -> Vec<u8> {
    let mut s = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        s.push_str(k);
        s.push_str(": ");
        s.push_str(v);
        s.push_str("\r\n");
    }
    s.push_str("\r\n");
    let mut out = s.into_bytes();
    out.extend_from_slice(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_upgrade_request() {
        let raw = b"GET /ext?x=1 HTTP/1.1\r\nHost: 127.0.0.1:47823\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\nOrigin: chrome-extension://abc\r\nSec-WebSocket-Key: k==\r\n\r\n";
        let h = parse_head(raw).unwrap();
        assert_eq!(h.method, "GET");
        assert_eq!(h.route(), "/ext");
        assert_eq!(h.header("origin"), Some("chrome-extension://abc"));
        assert!(h.header_has_token("connection", "upgrade"));
        assert!(h.header_has_token("Upgrade", "WebSocket"));
        assert!(parse_head(b"garbage\r\n\r\n").is_none());
        assert!(parse_head(b"GET nopath HTTP/1.1\r\n\r\n").is_none());
    }

    #[test]
    fn origin_check_is_exact() {
        let id = "alenhaegjfinnodeieajaamlnbglcoef";
        assert!(origin_allowed(Some("chrome-extension://alenhaegjfinnodeieajaamlnbglcoef"), id));
        for bad in [
            None,
            Some(""),
            Some("null"),
            Some("http://127.0.0.1:47823"),
            Some("https://evil.example"),
            Some("chrome-extension://bphdnlcghkpiaoiplkhfofpfboddahce"),
            Some("chrome-extension://alenhaegjfinnodeieajaamlnbglcoef/"),
            Some("chrome-extension://alenhaegjfinnodeieajaamlnbglcoefx"),
            Some("CHROME-EXTENSION://alenhaegjfinnodeieajaamlnbglcoef"),
            Some("moz-extension://alenhaegjfinnodeieajaamlnbglcoef"),
        ] {
            assert!(!origin_allowed(bad, id), "{bad:?} must be refused");
        }
    }

    #[test]
    fn host_check() {
        for ok in ["127.0.0.1:47823", "localhost:47824", "127.0.0.1", "[::1]:47823", "LOCALHOST"] {
            assert!(host_allowed(Some(ok)), "{ok}");
        }
        for bad in ["evil.example", "evil.example:47823", "127.0.0.1.evil.example", "", "10.0.0.2:47823"] {
            assert!(!host_allowed(Some(bad)), "{bad}");
        }
        assert!(!host_allowed(None));
    }
}
