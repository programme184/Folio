//! Decimal event cursors have no machine-word truncation or overflow.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sequence(String);
impl Sequence {
    pub fn zero() -> Self {
        Self("0".into())
    }
    pub fn positive(digits: String) -> Option<Self> {
        (digits
            .as_bytes()
            .first()
            .is_some_and(|digit| matches!(digit, b'1'..=b'9'))
            && digits.bytes().all(|digit| digit.is_ascii_digit()))
        .then_some(Self(digits))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn successor(&self) -> Self {
        let mut bytes = self.0.as_bytes().to_vec();
        for digit in bytes.iter_mut().rev() {
            if *digit < b'9' {
                *digit += 1;
                return Self(String::from_utf8(bytes).expect("decimal digits"));
            }
            *digit = b'0';
        }
        bytes.insert(0, b'1');
        Self(String::from_utf8(bytes).expect("decimal digits"))
    }
}
impl Default for Sequence {
    fn default() -> Self {
        Self::zero()
    }
}
impl Ord for Sequence {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0
            .len()
            .cmp(&other.0.len())
            .then_with(|| self.0.cmp(&other.0))
    }
}
impl PartialOrd for Sequence {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl std::fmt::Display for Sequence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_word_size_limit() {
        let n = Sequence::positive("9".repeat(100)).unwrap();
        assert_eq!(n.successor().as_str(), format!("1{}", "0".repeat(100)));
        assert!(n.successor() > n);
        assert_eq!(Sequence::zero().successor().as_str(), "1");
        for value in ["", "0", "01", "-1", "true", "1.0"] {
            assert!(Sequence::positive(value.into()).is_none());
        }
    }
}
