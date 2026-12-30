//! Only provider-reported terminals of the active thread are candidates.
//! Never inspect the shared app-server's descriptors or interpret a processId as a PID.
use super::*;
use crate::{
    codex_controls::{Background, background},
    session_creation,
    session_metadata::{error, response},
};
use agentsdock_sessions::registry::Result as ApiResult;
use std::io::{Seek, SeekFrom};

const LIMIT: u64 = 512 * 1024;

pub(crate) async fn processes(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Response {
    response(inspect(&s, &id, None).await)
}
pub(crate) async fn log(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(q): RawQuery,
) -> Response {
    response(
        async {
            let params = query(q);
            let path = params
                .get("path")
                .ok_or_else(|| error(422, "path is required"))?;
            let count = params
                .get("lines")
                .map(|v| v.trim().parse::<i64>())
                .transpose()
                .map_err(|_| error(422, "invalid lines"))?
                .unwrap_or(200);
            inspect(
                &s,
                &id,
                Some((
                    path.clone(),
                    if count == 0 {
                        200
                    } else {
                        count.clamp(1, 1000) as usize
                    },
                )),
            )
            .await
        }
        .await,
    )
}

async fn inspect(s: &ServiceState, id: &str, request: Option<(String, usize)>) -> ApiResult<Value> {
    let rows = s.sessions.snapshot().await?;
    let row = rows
        .records
        .get(id)
        .ok_or_else(|| error(404, "session not found"))?;
    let mut info = s
        .turn_control
        .process_info(id, row, &session_creation::timestamp()?);
    let inactive = || error(404, "session has no live process");
    let denied = || error(403, "log path is not attached to the live process");
    let Some(run) = info["run_id"].as_str().map(str::to_owned) else {
        return if request.is_some() {
            Err(inactive())
        } else {
            Ok(info)
        };
    };
    let want_log = request.is_some();
    let root = PathBuf::from(row["cwd"].as_str().unwrap_or_default());
    if !preview_enabled(s)
        || s.ownership.validate().is_err()
        || !root.is_absolute()
        || root.components().any(|v| matches!(v, Component::ParentDir))
    {
        return if want_log { Err(denied()) } else { Ok(info) };
    }
    let unavailable = || error(503, "process inspection unavailable");
    let permit = WORKERS.try_acquire().map_err(|_| unavailable())?;
    let terminals = match tokio::time::timeout(
        std::time::Duration::from_secs(3),
        background(s, id, Background::Inspect),
    )
    .await
    {
        Ok(Ok(v)) => v,
        _ => {
            return if want_log {
                Err(unavailable())
            } else {
                Ok(info)
            };
        }
    };
    let (processes, tail) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        collect(
            &Workspace {
                root,
                archived: false,
            },
            &terminals,
            request,
        )
    })
    .await
    .map_err(|_| unavailable())?;
    if !s.turn_control.tool_active(id, &run) {
        return if want_log {
            Err(inactive())
        } else {
            Ok(s.turn_control
                .process_info(id, row, &session_creation::timestamp()?))
        };
    }
    if want_log {
        let mut result = tail
            .ok_or_else(denied)?
            .map_err(|_| error(404, "log file not found"))?;
        result["generated_at"] = json!(session_creation::timestamp()?);
        return Ok(result);
    }
    info["processes"] = Value::Array(processes);
    Ok(info)
}

fn collect(
    ws: &Workspace,
    data: &Value,
    request: Option<(String, usize)>,
) -> (Vec<Value>, Option<std::io::Result<Value>>) {
    let mut processes = Vec::new();
    for terminal in data["terminals"].as_array().into_iter().flatten().take(128) {
        let Some(pid) = terminal["osPid"]
            .as_u64()
            .filter(|v| *v > 0 && *v <= u32::MAX.into())
        else {
            continue;
        };
        let cwd = PathBuf::from(terminal["cwd"].as_str().unwrap_or_default());
        if !cwd.starts_with(&ws.root) {
            continue;
        }
        let command = terminal["command"].as_str().unwrap_or_default();
        let mut hints = Vec::new();
        for path in candidates(&cwd, command) {
            let Some(file) = open_log(ws, &path) else {
                continue;
            };
            let Some(name) = path.to_str() else { continue };
            if let Some((target, count)) = &request {
                if name == target {
                    return (processes, Some(read_tail(file, name, *count)));
                }
            } else {
                hints.push(json!({"path":name,"source":"command","label":path.file_name().and_then(|p|p.to_str())}));
            }
        }
        processes.push(json!({"pid":pid,"command":"Codex terminal","cwd":cwd,"cpu_percent":terminal["cpuPercent"],"rss_kb":terminal["rssKb"],"log_hints":hints}));
    }
    (processes, None)
}

fn candidates(cwd: &std::path::Path, command: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if command.len() > 65536 {
        return paths;
    }
    #[cfg(windows)]
    let command = command.replace('\\', "/");
    for word in shlex::split(command.as_ref()).unwrap_or_default() {
        let path = cwd.join(word.trim_matches(['\'', '"', ',', ';']));
        let ext = path
            .extension()
            .and_then(|p| p.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(
            ext.as_str(),
            "log" | "out" | "err" | "stderr" | "stdout" | "txt" | "jsonl" | "trace"
        ) && !paths.contains(&path)
        {
            paths.push(path);
            if paths.len() == 8 {
                break;
            }
        }
    }
    paths
}

fn open_log(ws: &Workspace, path: &std::path::Path) -> Option<std::fs::File> {
    let relative = path.strip_prefix(&ws.root).ok()?.to_str()?;
    #[cfg(windows)]
    let relative = relative.replace('\\', "/");
    let names = parts(relative.as_ref()).ok()?;
    if names
        .iter()
        .any(|n| n.starts_with('.') || n.contains(':') || n.ends_with([' ', '.']))
    {
        return None;
    }
    let (name, dirs) = names.split_last()?;
    let file = open_file(&ws.directory(dirs).ok()?, name).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    if meta.nlink() != 1 {
        return None;
    }
    Some(file)
}

fn read_tail(mut file: std::fs::File, path: &str, count: usize) -> std::io::Result<Value> {
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(LIMIT)))?;
    let mut data = Vec::new();
    file.take(size.min(LIMIT)).read_to_end(&mut data)?;
    let text = String::from_utf8_lossy(&data).replace("\r\n", "\n");
    let mut lines: Vec<_> = text
        .split_terminator([
            '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .rev()
        .take(count)
        .collect();
    lines.reverse();
    Ok(
        json!({"path":path,"size":size,"truncated":size>LIMIT,"lines":count,"text":lines.join("\n")}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_live_terminal_arguments_attach_workspace_files() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace {
            root: dir.path().to_owned(),
            archived: false,
        };
        let path = dir.path().join("test file.log");
        std::fs::write(&path, "old\r\n中文\r\nlast\n").unwrap();
        let mut data = json!({"terminals":[{"processId":"42","command":"tool 'test file.log' 'test file.log' password","cwd":ws.root}]});
        let request = Some((path.to_str().unwrap().to_owned(), 2));
        assert!(collect(&ws, &data, request.clone()).1.is_none());
        data["terminals"][0]["osPid"] = json!(123);
        let (rows, _) = collect(&ws, &data, None);
        assert_eq!(rows[0]["log_hints"].as_array().unwrap().len(), 1);
        assert!(!json!(rows).to_string().contains("password"));
        assert_eq!(
            collect(&ws, &data, request.clone()).1.unwrap().unwrap()["text"],
            "中文\nlast"
        );
        data["terminals"][0]["command"] = json!("tool different.log");
        assert!(collect(&ws, &data, request.clone()).1.is_none());
        assert!(open_log(&ws, &ws.root.join("../test file.log")).is_none());
        std::fs::hard_link(&path, ws.root.join("second.log")).unwrap();
        assert!(open_log(&ws, &path).is_none());
    }
    #[test]
    fn bounded_lossy_tail_with_mixed_separators() {
        use std::io::Write;
        let mut f = tempfile::tempfile().unwrap();
        f.write_all(&vec![65; LIMIT as usize]).unwrap();
        f.write_all(b"\rtest\x0b\xff\n").unwrap();
        let tail = read_tail(f, "test.log", 2).unwrap();
        assert_eq!(tail["truncated"], true);
        assert_eq!(tail["text"], "test\n�");
    }
}
