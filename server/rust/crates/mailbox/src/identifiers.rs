//! Fallible UUID-v4 receipt identifiers. Entropy failure is a transaction error,
//! not a panic or permission to generate a predictable receipt.
use crate::{Error, Result};
pub(crate) fn random_id(prefix: &str) -> Result<String> {
    random_id_with(prefix, getrandom::fill)
}
fn random_id_with(
    prefix: &str,
    fill: impl FnOnce(&mut [u8]) -> std::result::Result<(), getrandom::Error>,
) -> Result<String> {
    let mut bytes = [0; 16];
    fill(&mut bytes).map_err(Error::Entropy)?;
    Ok(format!(
        "{prefix}{}",
        uuid::Builder::from_random_bytes(bytes).into_uuid().simple()
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_preserve_uuid_v4_layout_and_fail_without_entropy() {
        assert_eq!(
            random_id_with("mailread_", |bytes| {
                bytes.fill(0);
                Ok(())
            })
            .unwrap(),
            "mailread_00000000000040008000000000000000"
        );
        assert!(random_id_with("mailwake_", |_| Err(getrandom::Error::UNSUPPORTED)).is_err());
    }
}
