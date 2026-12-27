//! URL allowlist validation and curl response trailer parsing for auto-updates.

const ALLOWED_GITHUB_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

pub(super) fn url_origin(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    if authority.is_empty() {
        return None;
    }
    let end = scheme.len() + 3 + authority.len();
    Some(&url[..end])
}

pub(super) fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("");
    matches!(host, "127.0.0.1" | "localhost")
}

pub(super) fn validate_url(url: &str, allowed_origin: Option<&str>) -> Result<(), String> {
    if url.is_empty()
        || url
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("invalid update URL".into());
    }
    if let Some(origin) = allowed_origin
        && url_origin(url) == Some(origin)
        && (url.starts_with("https://") || is_loopback_http(url))
    {
        return Ok(());
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err("update URL must use HTTPS".into());
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("");
    if ALLOWED_GITHUB_HOSTS.contains(&host) {
        Ok(())
    } else {
        Err(format!("untrusted update host: {host}"))
    }
}

pub(super) fn split_status_and_effective_url(trailer: &[u8]) -> Result<(&[u8], u16, &str), String> {
    let Some(url_split) = trailer.iter().rposition(|&b| b == b'\n') else {
        return Err("unexpected HTTP response format".into());
    };
    let effective_url = std::str::from_utf8(&trailer[url_split + 1..])
        .unwrap_or("")
        .trim();
    let before_url = &trailer[..url_split];
    let Some(status_split) = before_url.iter().rposition(|&b| b == b'\n') else {
        return Err("unexpected HTTP response format".into());
    };
    let status_str = std::str::from_utf8(&before_url[status_split + 1..])
        .unwrap_or("")
        .trim();
    let status = status_str
        .parse::<u16>()
        .map_err(|_| format!("invalid HTTP status: {status_str}"))?;
    Ok((&before_url[..status_split], status, effective_url))
}
