//! Stream directly from the checked file handle. Never reopen a path after validation.
use super::*;
use axum::{
    body::Body,
    http::{HeaderMap, Method},
};
use std::io::{Seek, SeekFrom};
use tokio::io::AsyncReadExt;
use tokio_util::io::ReaderStream;

pub(super) fn limit() -> u64 {
    std::env::var("AGENTSDOCK_WORKSPACE_PREVIEW_MAX_BYTES")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(100 * 1024 * 1024)
        .max(1)
}
pub(super) fn types() -> std::collections::BTreeSet<&'static str> {
    [
        "a.avif", "a.bmp", "a.gif", "a.ico", "a.jpg", "a.mov", "a.mp4", "a.pdf", "a.png", "a.tif",
        "a.webm", "a.webp",
    ]
    .into_iter()
    .filter_map(media_type)
    .collect()
}
fn media_type(name: &str) -> Option<&'static str> {
    Some(
        match std::path::Path::new(name)
            .extension()?
            .to_str()?
            .to_ascii_lowercase()
            .as_str()
        {
            "avif" => "image/avif",
            "bmp" => "image/bmp",
            "gif" => "image/gif",
            "ico" => "image/x-icon",
            "jpg" | "jpeg" => "image/jpeg",
            "mov" => "video/quicktime",
            "mp4" | "m4v" => "video/mp4",
            "pdf" => "application/pdf",
            "png" => "image/png",
            "tif" | "tiff" => "image/tiff",
            "webm" => "video/webm",
            "webp" => "image/webp",
            _ => return None,
        },
    )
}

// Return (start, length). Only one inclusive range is accepted.
fn range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (unit, spec) = value.trim().split_once('=')?;
    if size == 0 || !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let number = |s: &str| {
        if s.len() > 20 || !s.bytes().all(|v| v.is_ascii_digit()) {
            return None;
        }
        Some(s.parse::<u128>().ok()?.min(u64::MAX as u128) as u64)
    };
    if a.is_empty() {
        let len = number(b)?.min(size);
        return (len > 0).then_some((size - len, len));
    }
    let start = number(a)?;
    let end = if b.is_empty() {
        size - 1
    } else {
        number(b)?.min(size - 1)
    };
    if start > end {
        return None;
    }
    Some((start, end - start + 1))
}

fn attachment(name: &str) -> String {
    let mut result = String::from("attachment; filename*=UTF-8''");
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            result.push(b as char)
        } else {
            use std::fmt::Write;
            write!(result, "%{b:02X}").unwrap()
        }
    }
    result
}

pub(super) async fn serve<const PREVIEW: bool, const ABS: bool>(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    method: Method,
    headers: HeaderMap,
) -> Response {
    run_workspace(state, id, move |mut ws| {
        let mut query = query(raw);
        if ABS {
            absolute::prepare_query(&mut ws, &mut query)?;
        }
        let path = query.get("path").ok_or_else(invalid_path)?;
        let parts = parts(path)?;
        let (name, dirs) = parts.split_last().ok_or_else(invalid_path)?;
        let parent = ws.directory(dirs)?;
        let file = open_file(&parent, name)?;
        let meta = file.metadata().map_err(std_io_error)?;
        if !meta.is_file() {
            return Err(invalid_path());
        }
        let size = meta.len();
        let media = if PREVIEW {
            let max = limit();
            if size > max {
                return Err(fail(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "workspace_preview_too_large",
                    "File exceeds the preview limit.",
                ));
            }
            media_type(name).ok_or_else(|| {
                fail(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "workspace_preview_unsupported",
                    "Unsupported media type.",
                )
            })?
        } else {
            "application/octet-stream"
        };
        let disposition = if PREVIEW {
            "inline".to_owned()
        } else {
            attachment(name)
        };
        stream(file, media, &disposition, PREVIEW, &method, &headers)
    })
    .await
}

pub(crate) fn stream(
    mut file: std::fs::File,
    media: &str,
    disposition: &str,
    ranges: bool,
    method: &Method,
    headers: &HeaderMap,
) -> Result<Response> {
    let meta = file.metadata().map_err(std_io_error)?;
    let size = meta.len();
    #[cfg(unix)]
    let identity = (meta.dev(), meta.ino());
    #[cfg(windows)]
    let identity = agentsdock_storage::private_directory::identity(&file).map_err(std_io_error)?;
    let rev = format!(
        "{:x}",
        Sha256::digest(format!("{identity:?}:{size}:{}", modified_ns(&meta)))
    );
    let mut response = Response::builder()
        .header("Content-Type", media)
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .header("ETag", format!("\"{rev}\""))
        .header("X-AgentsDock-Revision", rev)
        .header("Content-Disposition", disposition);
    let mut length = size;
    if ranges {
        response = response.header("Accept-Ranges", "bytes");
        if let Some(value) = headers
            .get("range")
            .filter(|v| !v.as_bytes().iter().all(u8::is_ascii_whitespace))
        {
            let parsed = value
                .to_str()
                .ok()
                .and_then(|s| range(s, size))
                .filter(|_| headers.get_all("range").iter().count() == 1);
            let Some((start, len)) = parsed else {
                return Ok((StatusCode::RANGE_NOT_SATISFIABLE,[("Content-Range",format!("bytes */{size}")),("Accept-Ranges","bytes".into()),("Cache-Control","no-store".into()),("X-Content-Type-Options","nosniff".into())],Json(json!({"detail":{"code":"workspace_preview_range_unsatisfiable","message":"The requested byte range cannot be served."}}))).into_response());
            };
            length = len;
            file.seek(SeekFrom::Start(start)).map_err(std_io_error)?;
            response = response.status(StatusCode::PARTIAL_CONTENT).header(
                "Content-Range",
                format!("bytes {start}-{}/{size}", start + len - 1),
            );
        }
    }
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from_stream(ReaderStream::new(
            tokio::fs::File::from_std(file).take(length),
        ))
    };
    response
        .header("Content-Length", length)
        .body(body)
        .map_err(|_| invalid_path())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_ranges() {
        assert_eq!(range("BYTES=1-3", 5), Some((1, 3)));
        assert_eq!(range("bytes=2-", 5), Some((2, 3)));
        assert_eq!(range("bytes=-3", 5), Some((2, 3)));
        assert_eq!(range("bytes=-30", 5), Some((0, 5)));
        assert_eq!(range("bytes=0-99", 5), Some((0, 5)));
        assert_eq!(range("bytes=0-0", 0), None);
        for bad in [
            "bytes=1-0",
            "bytes=-",
            "bytes=-0",
            "bytes=5-",
            "bytes=0-1,2-4",
            "bytes=+2-",
            "items=1-2",
        ] {
            assert_eq!(range(bad, 5), None)
        }
    }
    #[test]
    fn media_and_attachment() {
        assert_eq!(media_type("a.SVG"), None);
        assert_eq!(media_type("a.PDF"), Some("application/pdf"));
        assert_eq!(
            attachment("中 a+.md"),
            "attachment; filename*=UTF-8''%E4%B8%AD%20a%2B.md"
        );
    }
}
