//! Authentication realms independent of HTTP framework and Python runtime.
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
    fn bearer_compatibility() {
        assert_eq!(
            bearer_token(Some("bEaReR \u{1c} token \u{2003}")),
            Some("token")
        );
        assert_eq!(bearer_token(Some("Bearer  ")), Some(""));
        assert_eq!(bearer_token(Some("Bearer ")), None);
        assert_eq!(bearer_token(Some("Bearer\ttoken")), None);
    }
}
