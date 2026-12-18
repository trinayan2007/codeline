//! Request checks shared by the two HTTP servers (dashboard and MCP).
//!
//! Both servers can edit files, so both require a secret token. The
//! dashboard also accepts only its own Origin and a local Host (against DNS
//! rebinding and cross-site requests); MCP over HTTP rejects any Origin that
//! is present and not local.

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

/// True if `origin` is an `http://` or `https://` origin on a local host.
/// `null` and other schemes are not local.
pub fn is_local_origin(origin: &str) -> bool {
    let o = origin.trim().to_ascii_lowercase();
    let rest = match o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")) {
        Some(r) => r,
        None => return false,
    };
    let authority = rest.split('/').next().unwrap_or("");
    !authority.contains('@') && is_local_host(authority)
}

/// True if the Origin header is absent or local.
pub fn origin_absent_or_local(req: &tiny_http::Request) -> bool {
    header_value(req, "origin").map_or(true, |o| is_local_origin(&o))
}

/// True if the Host header is local and the Origin header, when present,
/// is an http(s) URL on a local host.
pub fn is_local_request(req: &tiny_http::Request) -> bool {
    let host_ok = header_value(req, "host").map_or(false, |h| is_local_host(&h));
    host_ok && origin_absent_or_local(req)
}

/// Shortest token either server accepts.
pub const MIN_TOKEN_LEN: usize = 16;

/// Refuses tokens that are too short or contain whitespace or control
/// characters (which cannot be sent reliably in a header).
pub fn check_token(token: &str) -> anyhow::Result<()> {
    if token.chars().count() < MIN_TOKEN_LEN {
        anyhow::bail!("the token must be at least {MIN_TOKEN_LEN} characters long");
    }
    if token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        anyhow::bail!("the token must not contain whitespace or control characters");
    }
    Ok(())
}

/// Where the MCP-over-HTTP token came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenSource {
    File,
    Env,
    Flag,
    Generated,
}

/// Picks the HTTP bearer token: `--token-file`, then the `CODELINE_TOKEN`
/// environment value (`env`), then `--token`, else a random one. A file or
/// environment value is trimmed of surrounding whitespace. Every supplied
/// token is checked with `check_token`. Errors never contain the token.
pub fn resolve_token(
    flag: Option<&str>,
    file: Option<&std::path::Path>,
    env: Option<&str>,
) -> anyhow::Result<(String, TokenSource)> {
    let (token, source) = if let Some(path) = file {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("cannot read token file {}: {e}", path.display()))?;
        (text.trim().to_string(), TokenSource::File)
    } else if let Some(v) = env.filter(|v| !v.trim().is_empty()) {
        (v.trim().to_string(), TokenSource::Env)
    } else if let Some(v) = flag {
        (v.to_string(), TokenSource::Flag)
    } else {
        return Ok((random_token(), TokenSource::Generated));
    };
    check_token(&token).map_err(|e| {
        let from = match source {
            TokenSource::File => "token file",
            TokenSource::Env => "CODELINE_TOKEN",
            _ => "--token",
        };
        anyhow::anyhow!("{from}: {e}")
    })?;
    Ok((token, source))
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
    fn local_origins() {
        for o in ["http://localhost:3000", "https://127.0.0.1", "http://[::1]:8080", "HTTP://LOCALHOST"] {
            assert!(is_local_origin(o), "{o}");
        }
        for o in ["null", "http://evil.com", "http://localhost.evil.com", "file://", "http://localhost@evil.com", "ws://localhost"] {
            assert!(!is_local_origin(o), "{o}");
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
