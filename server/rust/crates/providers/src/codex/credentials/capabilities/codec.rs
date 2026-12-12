//! Optional records retain legacy shapes and bounds, never secret material.
use super::*;
use agentsdock_storage::private_directory::Directory;
pub(super) const CATALOG_LIMIT: usize = 384 * 1024;
pub(super) const SUMMARY_LIMIT: usize = 192 * 1024;
pub(super) fn read(root: &Directory, name: &str, limit: usize) -> Result<Option<Vec<u8>>> {
    Ok(root.read(name, limit)?)
}
pub(super) fn object(bytes: &[u8]) -> Result<Value> {
    let value =
        agentsdock_contracts::json::parse(std::str::from_utf8(bytes).map_err(|_| unavailable())?)
            .map_err(|_| unavailable())?;
    if !value.is_object() {
        return Err(unavailable());
    }
    Ok(value)
}
pub(super) fn version(value: &Value) -> bool {
    value == true || value.as_f64() == Some(1.0)
}
pub(super) fn valid(record: &Value, subject: &Subject) -> bool {
    version(&record["version"])
        && record["credential_id"].as_str() == subject.credential_id()
        && record["binding"] == subject.binding()
        && record["catalog_key"] == subject.key()
}
/// Python's private writer uses ensure_ascii=True. Retain its encoded-size
/// boundary even for non-ASCII labels and unknown catalog row fields.
pub(super) fn ascii<T: serde::Serialize>(value: &T) -> Result<Vec<u8>> {
    let raw = serde_json::to_string(value).map_err(|_| unavailable())?;
    let mut output = String::with_capacity(raw.len());
    use std::fmt::Write;
    for c in raw.chars() {
        let code = c as u32;
        if code < 127 {
            output.push(c)
        } else if code <= 0xffff {
            write!(&mut output, "\\u{code:04x}").expect("string write");
        } else {
            let n = code - 0x10000;
            write!(
                &mut output,
                "\\u{:04x}\\u{:04x}",
                0xd800 + (n >> 10),
                0xdc00 + (n & 1023)
            )
            .expect("string write");
        }
    }
    Ok(output.into_bytes())
}
pub(super) fn publish(
    root: &Directory,
    name: &str,
    bytes: &[u8],
    limit: usize,
    guard: &dyn Fn() -> std::io::Result<()>,
) -> Result<()> {
    guard()?;
    // Optional publication errors retain in-process evidence. Never replace a
    // symlink, hardlink, unsafe record or a lost descriptor-rooted namespace.
    let _ = (|| -> std::io::Result<()> {
        let before = root.read(name, limit)?;
        guard()?;
        root.write(name, bytes, before.as_deref(), limit)
    })();
    guard()?;
    Ok(())
}
