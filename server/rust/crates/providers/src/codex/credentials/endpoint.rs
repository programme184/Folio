//! urllib-compatible ASCII base URL policy; never browser/WHATWG rewriting.
use super::{Result, trim, unavailable};
pub(super) fn model(value: &serde_json::Value) -> Result<String> {
    let text = trim(value.as_str().ok_or_else(unavailable)?);
    if text.is_empty() || text.len() > 256 || !text.bytes().all(|c| (33..=126).contains(&c)) {
        return Err(unavailable());
    }
    Ok(text.into())
}
pub(super) fn normalize(raw: &str) -> Result<String> {
    let text = trim(raw);
    if text.is_empty() || text.len() > 2048 {
        return Err(unavailable());
    }
    let text = text.trim_end_matches('/');
    if !text.bytes().all(|c| (33..=126).contains(&c)) || text.contains('\\') {
        return Err(unavailable());
    }
    let (text, fragment) = text.split_once('#').map_or((text, ""), |(a, b)| (a, b));
    let (text, query) = text.split_once('?').map_or((text, ""), |(a, b)| (a, b));
    if !fragment.is_empty() || !query.is_empty() {
        return Err(unavailable());
    }
    let (scheme, rest) = text.split_once("://").ok_or_else(unavailable)?;
    let scheme = scheme.to_ascii_lowercase();
    if !["https", "http"].contains(&scheme.as_str()) {
        return Err(unavailable());
    }
    let (authority, path) = rest
        .find('/')
        .map_or((rest, ""), |at| (&rest[..at], &rest[at..]));
    if authority.is_empty() || authority.contains('@') {
        return Err(unavailable());
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, suffix) = bracketed.split_once(']').ok_or_else(unavailable)?;
        if !suffix.is_empty() && !suffix.starts_with(':') {
            return Err(unavailable());
        }
        // Current maintained urllib accepts the IPvFuture marker case-
        // insensitively. Older writers canonicalize saved netlocs to lowercase.
        let future = host
            .strip_prefix('v')
            .or_else(|| host.strip_prefix('V'))
            .is_some_and(|rest| {
                rest.split_once('.').is_some_and(|(v, tail)| {
                    !v.is_empty() && v.bytes().all(|b| b.is_ascii_hexdigit()) && !tail.is_empty()
                })
            });
        if !future {
            let address = if let Some((address, zone)) = host.split_once('%') {
                if zone.is_empty() || zone.contains('%') {
                    return Err(unavailable());
                }
                address
            } else {
                host
            };
            if address.parse::<std::net::Ipv6Addr>().is_err() {
                return Err(unavailable());
            }
        }
        let port = suffix.split_once(':').map(|(_, port)| port);
        (host, port)
    } else {
        if authority.contains(['[', ']']) {
            return Err(unavailable());
        }
        authority
            .split_once(':')
            .map_or((authority, None), |(host, port)| (host, Some(port)))
    };
    if host.is_empty() {
        return Err(unavailable());
    }
    if let Some(port) = port.filter(|port| !port.is_empty()) {
        if !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(unavailable());
        }
        // Arbitrarily many leading zeros are valid in the maintained parser.
        let digits = port.trim_start_matches('0');
        if digits.is_empty() || digits.parse::<u16>().ok().filter(|n| *n > 0).is_none() {
            return Err(unavailable());
        }
    }
    let host = host.to_ascii_lowercase();
    if scheme == "http" && !["localhost", "127.0.0.1", "::1"].contains(&host.as_str())
        || ["/responses", "/chat/completions"]
            .iter()
            .any(|suffix| path.to_ascii_lowercase().ends_with(suffix))
    {
        return Err(unavailable());
    }
    Ok(format!(
        "{scheme}://{}{path}",
        authority.to_ascii_lowercase()
    ))
}
