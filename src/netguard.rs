//! Request checks shared by the two HTTP servers (dashboard and MCP).
//!
//! Both servers can edit files. The dashboard accepts only requests whose
//! Host and Origin are local (against DNS rebinding and cross-site POSTs);
//! MCP over HTTP requires a bearer token.

use std::io::Read;

/// Largest request body either server will read.
pub const MAX_BODY: u64 = 8 * 1024 * 1024;

/// Value of the first header named `name` (case-insensitive).
pub fn header_value(req: &tiny_http::Request, name: &str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str().to_string())
}

/// `localhost`, `127.0.0.1` or `[::1]`, with or without a port.
pub fn is_local_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    let name = if let Some(rest) = h.strip_prefix('[') {
        rest.split(']').next().unwrap_or("").to_string()
    } else {
        h.rsplit_once(':').map_or(h.as_str(), |(n, p)| if p.chars().all(|c| c.is_ascii_digit()) { n } else { h.as_str() }).to_string()
    };
    matches!(name.as_str(), "localhost" | "127.0.0.1" | "::1")
}

/// True if the Host header is local and the Origin header, when present,
/// is an http(s) URL on a local host.
pub fn is_local_request(req: &tiny_http::Request) -> bool {
    let host_ok = header_value(req, "host").map_or(false, |h| is_local_host(&h));
    let origin_ok = match header_value(req, "origin") {
        None => true,
        Some(o) => {
            let rest = o.trim().trim_start_matches("http://").trim_start_matches("https://");
            o.starts_with("http") && is_local_host(rest.split('/').next().unwrap_or(""))
        }
    };
    host_ok && origin_ok
}

/// True if Content-Type is `application/json`. Requiring it means a
/// cross-site form or `text/plain` simple request cannot skip the CORS preflight.
pub fn is_json(req: &tiny_http::Request) -> bool {
    header_value(req, "content-type")
        .map_or(false, |c| c.to_ascii_lowercase().starts_with("application/json"))
}

/// Reads the body as UTF-8, at most `MAX_BODY` bytes. `None` if larger,
/// unreadable, or not valid UTF-8.
pub fn read_body(req: &mut tiny_http::Request) -> Option<String> {
    let mut buf = Vec::new();
    req.as_reader().take(MAX_BODY + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_BODY {
        return None;
    }
    String::from_utf8(buf).ok()
}

/// Constant-time byte comparison for secrets.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// True if the request carries `Authorization: Bearer <token>` matching
/// `token` (scheme case-insensitive).
pub fn bearer_ok(req: &tiny_http::Request, token: &str) -> bool {
    let Some(v) = header_value(req, "authorization") else { return false };
    let v = v.trim();
    let Some((scheme, given)) = v.split_once(' ') else { return false };
    scheme.eq_ignore_ascii_case("bearer") && ct_eq(given.trim().as_bytes(), token.as_bytes())
}

/// A 32-hex-char bearer token from the operating system's secure random source.
pub fn random_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).expect("the OS random number generator is unavailable");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_hosts() {
        for h in ["localhost", "localhost:8080", "127.0.0.1:1", "[::1]:9", "LOCALHOST"] {
            assert!(is_local_host(h), "{h}");
        }
        for h in ["evil.com", "evil.com:8080", "127.0.0.1.evil.com", "localhost.evil.com:80"] {
            assert!(!is_local_host(h), "{h}");
        }
    }

    #[test]
    fn tokens_compare_in_constant_time_and_differ() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
        assert_ne!(random_token(), random_token());
        assert_eq!(random_token().len(), 32);
    }
}
