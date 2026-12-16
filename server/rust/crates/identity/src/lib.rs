//! Authentication realms independent of HTTP framework and Python runtime.
use base64::{
    Engine as _,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use subtle::ConstantTimeEq;

/// Compatibility realm: a server without an operator token has open ordinary
/// routes. Privileged realms explicitly reject that configuration below.
pub fn token_matches(expected: &str, candidate: Option<&str>) -> bool {
    if expected.is_empty() {
        return true;
    }
    match candidate {
        Some(candidate) if !candidate.is_empty() => {
            bool::from(expected.as_bytes().ct_eq(candidate.as_bytes()))
        }
        _ => false,
    }
}

fn python_whitespace(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

pub fn bearer_token(authorization: Option<&str>) -> Option<&str> {
    let (scheme, value) = authorization?.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") && !value.is_empty() {
        Some(value.trim_matches(python_whitespace))
    } else {
        None
    }
}

/// Ordinary client realm: legacy desktop/mobile requests accept Bearer,
/// either compatibility token header, or a URL token. Header lookup uses the
/// first value, matching Starlette's Headers.get on the maintained host.
pub fn ordinary_request_authorized(
    expected: &str,
    headers: &[(Vec<u8>, Vec<u8>)],
    query_token: Option<&str>,
) -> bool {
    if expected.is_empty() {
        return true;
    }
    let header = |name: &[u8]| {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.iter().copied().map(char::from).collect::<String>())
    };
    let authorization = header(b"authorization");
    let agent = header(b"x-agentsdock-token");
    let legacy = header(b"x-zenithdock-token");
    token_matches(expected, bearer_token(authorization.as_deref()))
        || token_matches(expected, agent.as_deref())
        || token_matches(expected, legacy.as_deref())
        || token_matches(expected, query_token)
}

/// The maintained socket client offers a fixed endpoint protocol followed by
/// `agentsdock-token.<base64url UTF-8>`. Keep the selected protocol non-secret
/// when the fixed offer is present, as the legacy server does.
pub fn websocket_token_subprotocol<'a>(expected: &str, protocols: &'a [&str]) -> Option<&'a str> {
    if expected.is_empty() {
        return None;
    }
    protocols.iter().copied().find(|protocol| {
        let Some(encoded) = protocol.strip_prefix("agentsdock-token.") else {
            return false;
        };
        if encoded.is_empty() || encoded.len() > 8192 {
            return false;
        }
        let decoded = URL_SAFE_NO_PAD
            .decode(encoded)
            .or_else(|_| URL_SAFE.decode(encoded));
        decoded
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .is_some_and(|candidate| token_matches(expected, Some(&candidate)))
    })
}

pub fn websocket_authorized(
    expected: &str,
    headers: &[(Vec<u8>, Vec<u8>)],
    query_token: Option<&str>,
    protocols: &[&str],
) -> bool {
    ordinary_request_authorized(expected, headers, query_token)
        || websocket_token_subprotocol(expected, protocols).is_some()
}

pub fn websocket_endpoint_subprotocol<'a>(
    expected: &str,
    endpoint: &str,
    protocols: &'a [&str],
) -> Option<&'a str> {
    protocols
        .iter()
        .copied()
        .find(|value| *value == endpoint)
        .or_else(|| websocket_token_subprotocol(expected, protocols))
}

pub fn exact_header_secret(value: &[u8]) -> Option<&str> {
    if value.is_empty() || !value.is_ascii() {
        return None;
    }
    let text = std::str::from_utf8(value).ok()?;
    (!text.chars().any(python_whitespace)).then_some(text)
}

/// Native privileged realm accepts exactly one token header and no alternative
/// credentials, matching the existing desktop control contract.
pub fn exact_native_header_authorized(
    expected: &str,
    headers: &[(Vec<u8>, Vec<u8>)],
    query_has_token: bool,
) -> bool {
    if expected.is_empty() || query_has_token {
        return false;
    }
    let mut candidate = None;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case(b"authorization") || name.eq_ignore_ascii_case(b"cookie") {
            return false;
        }
        if name.eq_ignore_ascii_case(b"x-agentsdock-token")
            || name.eq_ignore_ascii_case(b"x-zenithdock-token")
        {
            if candidate.is_some() {
                return false;
            }
            candidate = Some(value.as_slice());
        }
    }
    candidate
        .and_then(exact_header_secret)
        .is_some_and(|value| token_matches(expected, Some(value)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordinary_and_privileged_realms_remain_distinct() {
        assert!(token_matches("", None));
        assert!(!exact_native_header_authorized("", &[], false));
        assert!(token_matches("中文", Some("中文")));
        assert!(!token_matches("中文", Some("wrong")));
    }
    #[test]
    fn strict_header_rules() {
        let header = (b"X-AgentsDock-Token".to_vec(), b"secret".to_vec());
        assert!(exact_native_header_authorized(
            "secret",
            std::slice::from_ref(&header),
            false
        ));
        assert!(!exact_native_header_authorized(
            "secret",
            &[header.clone(), header.clone()],
            false
        ));
        assert!(!exact_native_header_authorized(
            "secret",
            std::slice::from_ref(&header),
            true
        ));
        assert!(!exact_native_header_authorized(
            "secret",
            &[header, (b"Cookie".to_vec(), vec![])],
            false
        ));
        for byte in (0_u8..=32).filter(|byte| matches!(byte,9..=13|28..=32)) {
            assert!(exact_header_secret(&[b'a', byte, b'b']).is_none());
        }
    }

    #[test]
    fn websocket_auth_and_protocol_selection_match_desktop_offers() {
        let offered = ["agentsdock-events-v1", "agentsdock-token.c2VjcmV0"];
        assert!(websocket_authorized("secret", &[], None, &offered));
        assert_eq!(
            websocket_token_subprotocol("secret", &offered),
            Some(offered[1])
        );
        assert_eq!(
            websocket_endpoint_subprotocol("secret", "agentsdock-events-v1", &offered),
            Some(offered[0])
        );
        assert_eq!(
            websocket_endpoint_subprotocol("secret", "other", &offered),
            Some(offered[1])
        );
        assert!(!websocket_authorized("wrong", &[], None, &offered));
        assert!(websocket_authorized("secret", &[], Some("secret"), &[]));
        assert!(websocket_authorized("", &[], None, &[]));
        assert_eq!(websocket_token_subprotocol("", &offered), None);
        for encoded in ["", "invalid", "////", "w7w", "c2VjcmV0.evil"] {
            let offer = format!("agentsdock-token.{encoded}");
            assert!(
                !websocket_authorized("secret", &[], None, &[&offer]),
                "{offer}"
            );
        }
    }
    #[test]
    fn bearer_compatibility() {
        assert_eq!(
            bearer_token(Some("bEaReR \u{1c} token \u{2003}")),
            Some("token")
        );
        assert_eq!(bearer_token(Some("Bearer  ")), Some(""));
        assert_eq!(bearer_token(Some("Bearer ")), None);
        assert_eq!(bearer_token(Some("Bearer\ttoken")), None);
    }
    #[test]
    fn ordinary_client_auth_accepts_legacy_sources_without_changing_native_realm() {
        let header = |name: &[u8], value: &[u8]| (name.to_vec(), value.to_vec());
        assert!(ordinary_request_authorized("", &[], None));
        assert!(!ordinary_request_authorized("secret", &[], None));
        assert!(ordinary_request_authorized(
            "secret",
            &[header(b"Authorization", b"Bearer secret")],
            None
        ));
        assert!(ordinary_request_authorized(
            "secret",
            &[header(b"x-zenithdock-token", b"secret")],
            None
        ));
        assert!(ordinary_request_authorized("secret", &[], Some("secret")));
        assert!(!ordinary_request_authorized(
            "secret",
            &[header(b"x-agentsdock-token", b"wrong")],
            None
        ));
        assert!(!ordinary_request_authorized(
            "secret",
            &[
                header(b"x-agentsdock-token", b"wrong"),
                header(b"x-agentsdock-token", b"secret")
            ],
            None
        ));
        assert!(!exact_native_header_authorized(
            "secret",
            &[header(b"Authorization", b"Bearer secret")],
            false
        ));
    }
}
