//! Endpoint-only Python byte encodings and non-finite metadata constants.
use serde_json::Value;
pub(super) fn parse(raw: &[u8]) -> Result<Value, ()> {
    let (raw, encoding) = if raw.starts_with(&[0, 0, 254, 255]) {
        (&raw[4..], 32)
    } else if raw.starts_with(&[255, 254, 0, 0]) {
        (&raw[4..], -32)
    } else if raw.starts_with(&[254, 255]) {
        (&raw[2..], 16)
    } else if raw.starts_with(&[255, 254]) {
        (&raw[2..], -16)
    } else if raw.starts_with(&[239, 187, 191]) {
        (&raw[3..], 8)
    } else if raw.len() >= 4 && raw[0] == 0 && raw[1] == 0 && raw[2] == 0 {
        (raw, 32)
    } else if raw.len() >= 4 && raw[1] == 0 && raw[2] == 0 && raw[3] == 0 {
        (raw, -32)
    } else if raw.len() >= 2 && raw[0] == 0 {
        (raw, 16)
    } else if raw.len() >= 2 && raw[1] == 0 {
        (raw, -16)
    } else {
        (raw, 8)
    };
    let text = match encoding {
        8 => std::str::from_utf8(raw).map_err(|_| ())?.to_owned(),
        16 | -16 => {
            if !raw.len().is_multiple_of(2) {
                return Err(());
            }
            let words = raw.as_chunks::<2>().0.iter().map(|word| {
                if encoding == 16 {
                    u16::from_be_bytes([word[0], word[1]])
                } else {
                    u16::from_le_bytes([word[0], word[1]])
                }
            });
            char::decode_utf16(words)
                .collect::<Result<String, _>>()
                .map_err(|_| ())?
        }
        _ => {
            if !raw.len().is_multiple_of(4) {
                return Err(());
            }
            raw.as_chunks::<4>()
                .0
                .iter()
                .map(|word| {
                    let word = [word[0], word[1], word[2], word[3]];
                    char::from_u32(if encoding == 32 {
                        u32::from_be_bytes(word)
                    } else {
                        u32::from_le_bytes(word)
                    })
                    .ok_or(())
                })
                .collect::<Result<String, _>>()?
        }
    };
    // Non-finite values cannot provide IDs, booleans or efforts. Preserve
    // truthiness with a nonzero number; never replace text inside strings.
    let mut output = String::with_capacity(text.len());
    let mut rest = text.as_str();
    let mut quoted = false;
    let mut escaped = false;
    while !rest.is_empty() {
        let character = rest.chars().next().ok_or(())?;
        if !quoted
            && (output.is_empty()
                || output
                    .ends_with(|c: char| c.is_ascii_whitespace() || [':', ',', '['].contains(&c)))
            && let Some(token) = ["NaN", "Infinity", "-Infinity"]
                .into_iter()
                .find(|token| rest.starts_with(token))
        {
            let tail = &rest[token.len()..];
            if tail.is_empty()
                || tail
                    .starts_with(|c: char| c.is_ascii_whitespace() || [',', ']', '}'].contains(&c))
            {
                output.push('1');
                rest = tail;
                continue;
            }
        }
        output.push(character);
        rest = &rest[character.len_utf8()..];
        if quoted {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
        } else if character == '"' {
            quoted = true;
        }
    }
    agentsdock_contracts::json::parse(&output).map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permissive_constants_do_not_repair_invalid_syntax_or_change_strings() {
        for text in ["1NaN", "[1Infinity]", "[-NaN]", "[NaNtail]", "{NaN:1}"] {
            assert!(parse(text.as_bytes()).is_err());
        }
        assert_eq!(
            parse(br#"{"text":"NaN Infinity -Infinity","value":NaN}"#).unwrap()["text"],
            "NaN Infinity -Infinity"
        );
        assert!(parse(b"\xef\xbb\xbf\xef\xbb\xbf{}").is_err());
        assert!(parse(&[0xff, 0xfe, 0x7b]).is_err());
    }
}
