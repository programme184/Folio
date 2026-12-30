//! Repository-wide Git operations, exclusively on the native control transport.
use super::*;
use std::{
    fs as disk,
    io::Write as _,
    path::Path as FsPath,
    time::{Duration, Instant},
};
mod actions;
mod command;

pub(crate) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route("/api/sessions/{id}/workspace/git", get(status))
        .route("/api/sessions/{id}/workspace/git/diff", get(diff))
        .route("/api/sessions/{id}/workspace/git/conflict", get(conflict))
        .route(
            "/api/sessions/{id}/workspace/git/action",
            axum::routing::post(action).layer(DefaultBodyLimit::max(MAX_TEXT * 6 + 8192)),
        )
}
async fn status(State(state): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    with_workspace(state, id, |ws| Repo::open(ws)?.status()).await
}
async fn diff(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    with_workspace(state, id, move |ws| {
        let q = query(raw);
        Repo::open(ws)?.diff(
            q.get("path").ok_or_else(invalid_path)?,
            q.get("view").map_or("unstaged", String::as_str),
        )
    })
    .await
}
async fn conflict(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    with_workspace(state, id, move |ws| {
        Repo::open(ws)?.conflict(query(raw).get("path").ok_or_else(invalid_path)?)
    })
    .await
}
async fn action(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    with_workspace(state, id, move |ws| {
        if ws.archived {
            return Err(problem(
                "workspace_read_only",
                "Archived chats cannot modify repositories.",
            ));
        }
        Repo::open(ws)?.action(&body)
    })
    .await
}
fn problem(code: &str, message: &str) -> Failure {
    fail(StatusCode::CONFLICT, code, message)
}
fn bad(code: &str, message: &str) -> Failure {
    fail(StatusCode::BAD_REQUEST, code, message)
}
fn stale() -> Failure {
    problem(
        "git_stale_revision",
        "Repository changed since review. Refresh and review the current changes.",
    )
}
fn unsafe_path() -> Failure {
    bad(
        "git_invalid_path",
        "Choose a repository-relative file outside Git metadata.",
    )
}
fn utf8(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| {
        fail(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "git_filename_encoding",
            "This repository uses non-UTF-8 filenames.",
        )
    })
}
fn text(bytes: &[u8]) -> (&str, bool) {
    match std::str::from_utf8(bytes) {
        Ok(s) if !s.contains('\0') => (s, false),
        _ => ("", true),
    }
}
fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    {
        meta.is_symlink()
    }
}
fn optional_meta(path: &FsPath) -> Result<Option<Metadata>> {
    match path.symlink_metadata() {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(std_io_error(e)),
    }
}
struct Repo {
    root: PathBuf,
    gitdir: PathBuf,
    index: PathBuf,
    binary: PathBuf,
    deadline: Instant,
    _pin: OwnedFd,
}
impl Repo {
    fn open(ws: Workspace) -> Result<Self> {
        let pin = ws.open()?;
        let mut repo = Self {
            root: ws.root,
            gitdir: PathBuf::new(),
            index: PathBuf::new(),
            binary: command::binary()?,
            deadline: Instant::now() + Duration::from_secs(30),
            _pin: pin,
        };
        let (out, success, _) = repo.run(&["rev-parse", "--show-toplevel"], None, None, false)?;
        if !success || out.is_empty() {
            return Err(fail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "workspace_not_git",
                "The working directory is not inside a Git worktree.",
            ));
        }
        repo.root = normalized_path(&out)?;
        repo._pin = repo.workspace().open()?;
        repo.gitdir = normalized_path(&repo.git(&["rev-parse", "--absolute-git-dir"])?)?;
        repo.index = repo.gitdir.join("index");
        if optional_meta(&repo.index)?.is_some_and(|m| linked(&m) || !m.is_file()) {
            return Err(problem(
                "git_unsafe_index",
                "Git index must be a regular file.",
            ));
        }
        Ok(repo)
    }
    fn workspace(&self) -> Workspace {
        Workspace {
            root: self.root.clone(),
            archived: false,
        }
    }
    fn validate(&self, path: &str) -> Result<()> {
        let components = parts(path).map_err(|_| unsafe_path())?;
        let (_, dirs) = components.split_last().ok_or_else(unsafe_path)?;
        for part in &components {
            if part.eq_ignore_ascii_case(".git")
                || cfg!(windows)
                    && (part.eq_ignore_ascii_case("git~1")
                        || part.contains(':')
                        || part.ends_with(['.', ' ']))
            {
                return Err(unsafe_path());
            }
        }
        let mut current = self.root.clone();
        for part in dirs {
            current.push(part);
            let Some(meta) = optional_meta(&current)? else {
                break;
            };
            if !meta.is_dir() || linked(&meta) {
                return Err(bad("git_unsafe_path", "Git paths cannot traverse links."));
            }
        }
        Ok(())
    }
    fn bytes(&self, path: &str) -> Result<Vec<u8>> {
        self.validate(path)?;
        let components = parts(path)?;
        let (name, dirs) = components.split_last().ok_or_else(unsafe_path)?;
        let parent = self.workspace().directory(dirs)?;
        if optional_meta(&self.root.join(path))?.is_none() {
            return Ok(vec![]);
        }
        let f = open_file(&parent, name)?;
        if !f.metadata().map_err(std_io_error)?.is_file() {
            return Err(unsafe_path());
        }
        let mut bytes = vec![];
        f.take(MAX_TEXT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(std_io_error)?;
        if bytes.len() > MAX_TEXT {
            return Err(too_large());
        }
        Ok(bytes)
    }
    fn operation(&self) -> Option<&'static str> {
        [
            ("rebase-merge", "rebase"),
            ("rebase-apply", "rebase"),
            ("MERGE_HEAD", "merge"),
            ("CHERRY_PICK_HEAD", "cherry-pick"),
            ("REVERT_HEAD", "revert"),
        ]
        .into_iter()
        .find_map(|(file, op)| self.gitdir.join(file).exists().then_some(op))
    }
    fn status(&self) -> Result<Value> {
        let raw = self.git(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ])?;
        let mut entries = raw.split(|b| *b == 0);
        let mut files = vec![];
        let mut digest = Sha256::new();
        digest.update(self.root.as_os_str().as_encoded_bytes());
        digest.update(self.gitdir.as_os_str().as_encoded_bytes());
        digest.update(&raw);
        while let Some(item) = entries.next() {
            if item.is_empty() {
                continue;
            }
            let xy = utf8(item.get(..2).ok_or_else(stale)?)?;
            let path = utf8(item.get(3..).ok_or_else(stale)?)?;
            let x = xy.as_bytes()[0] as char;
            let y = xy.as_bytes()[1] as char;
            let mut file = json!({"path":path,"index_status":x,"worktree_status":y,"staged":!matches!(x,' '|'?'),"unstaged":y!=' ',"untracked":xy=="??","conflicted":matches!(xy,"DD"|"AU"|"UD"|"UA"|"DU"|"AA"|"UU")});
            if xy.contains(['R', 'C']) {
                file["original_path"] = json!(utf8(entries.next().ok_or_else(stale)?)?);
            }
            for p in [Some(path), file["original_path"].as_str()]
                .into_iter()
                .flatten()
            {
                self.validate(p)?;
                match optional_meta(&self.root.join(p))? {
                    Some(m) => {
                        digest.update(m.len().to_le_bytes());
                        digest.update(modified_ns(&m).to_le_bytes());
                        #[cfg(unix)]
                        {
                            digest.update(m.ino().to_le_bytes());
                            digest.update(m.mode().to_le_bytes());
                            digest.update(m.ctime_nsec().to_le_bytes());
                        }
                        #[cfg(windows)]
                        {
                            use std::os::windows::fs::MetadataExt;
                            digest.update(m.creation_time().to_le_bytes());
                            digest.update(m.file_attributes().to_le_bytes());
                        }
                    }
                    None => digest.update(b"missing"),
                }
            }
            files.push(file);
        }
        let (head, has_head, _) =
            self.run(&["rev-parse", "--verify", "HEAD"], None, None, false)?;
        let (branch, named, _) = self.run(
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
            None,
            None,
            false,
        )?;
        digest.update(&head);
        digest.update(&branch);
        if let Some(m) = optional_meta(&self.index)? {
            if linked(&m) || !m.is_file() {
                return Err(unsafe_path());
            }
            let mut f = disk::File::open(&self.index).map_err(std_io_error)?;
            std::io::copy(&mut f, &mut digest).map_err(std_io_error)?;
        } else {
            digest.update(b"unborn-index")
        }
        for name in [
            "HEAD",
            "MERGE_HEAD",
            "MERGE_MSG",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "ORIG_HEAD",
            "rebase-merge/head-name",
            "rebase-merge/onto",
            "rebase-merge/git-rebase-todo",
            "rebase-merge/done",
            "rebase-apply/next",
            "rebase-apply/last",
            "sequencer/todo",
        ] {
            let path = self.gitdir.join(name);
            if optional_meta(&path)?.is_some_and(|m| m.is_file() && !linked(&m)) {
                digest.update(name);
                std::io::copy(
                    &mut disk::File::open(path)
                        .map_err(std_io_error)?
                        .take(MAX_TEXT as u64),
                    &mut digest,
                )
                .map_err(std_io_error)?;
            }
        }
        Ok(
            json!({"root":self.root,"head":has_head.then(||String::from_utf8_lossy(&head).trim().to_owned()),"branch":named.then(||String::from_utf8_lossy(&branch).trim().to_owned()),"operation":self.operation(),"revision":format!("{:x}",digest.finalize()),
            "staged_count":files.iter().filter(|f|f["staged"]==true&&f["conflicted"]==false).count(),
            "conflict_count":files.iter().filter(|f|f["conflicted"]==true).count(),"files":files}),
        )
    }
    fn check(&self, expected: &Value) -> Result<Value> {
        let status = self.status()?;
        if status["revision"] != *expected {
            return Err(stale());
        }
        Ok(status)
    }
    fn diff(&self, path: &str, view: &str) -> Result<Value> {
        self.validate(path)?;
        if !matches!(view, "staged" | "unstaged") {
            return Err(bad(
                "git_invalid_view",
                "Select staged or unstaged changes.",
            ));
        }
        let status = self.status()?;
        let file = status["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == path)
            .ok_or_else(|| {
                fail(
                    StatusCode::NOT_FOUND,
                    "git_file_not_changed",
                    "File no longer has changes.",
                )
            })?;
        let (diff, binary, truncated) = if file["untracked"] == true && view == "unstaged" {
            let bytes = self.bytes(path)?;
            let (content, binary) = text(&bytes);
            let mut output = String::new();
            if !content.is_empty() {
                let count = content.split_inclusive('\n').count();
                let range = if count == 1 {
                    "1".into()
                } else {
                    format!("1,{count}")
                };
                output = format!("--- /dev/null\n+++ b/{path}\n@@ -0,0 +{range} @@\n");
                for line in content.split_inclusive('\n') {
                    output.push('+');
                    output.push_str(line);
                }
            }
            (
                String::from_utf8_lossy(&output.as_bytes()[..MAX_TEXT.min(output.len())])
                    .into_owned(),
                binary,
                output.len() > MAX_TEXT,
            )
        } else {
            let mut args = vec![
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--no-renames",
            ];
            if view == "staged" {
                args.push("--cached")
            }
            args.extend(["--", path]);
            if let Some(original) = file["original_path"].as_str() {
                args.push(original)
            }
            let (bytes, ok, truncated) = self.run(&args, None, None, true)?;
            if !ok {
                return Err(command::failed());
            }
            let diff = String::from_utf8_lossy(&bytes).into_owned();
            let binary = diff.contains("Binary files ") || diff.contains("GIT binary patch");
            (diff, binary, truncated)
        };
        self.check(&status["revision"])?;
        Ok(
            json!({"revision":status["revision"],"path":path,"view":view,"diff":diff,"binary":binary,"truncated":truncated}),
        )
    }
    fn conflict(&self, path: &str) -> Result<Value> {
        self.validate(path)?;
        let status = self.status()?;
        if !status["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == path && f["conflicted"] == true)
        {
            return Err(problem("git_not_conflicted", "File has no conflict."));
        }
        let mut result = json!({"revision":status["revision"],"path":path,"base":null,"ours":null,"theirs":null});
        let mut binary = false;
        let raw = self.git(&["ls-files", "--unmerged", "-z", "--", path])?;
        for record in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let header = utf8(record)?.split_once('\t').ok_or_else(stale)?.0;
            let mut fields = header.split(' ');
            let mode = fields.next().ok_or_else(stale)?;
            let oid = fields.next().ok_or_else(stale)?;
            let key = match fields.next() {
                Some("1") => "base",
                Some("2") => "ours",
                Some("3") => "theirs",
                _ => return Err(stale()),
            };
            if !matches!(mode, "100644" | "100755") {
                binary = true;
                continue;
            }
            let bytes = self.git(&["cat-file", "blob", oid])?;
            let (content, bin) = text(&bytes);
            binary |= bin;
            result[key] = json!(content);
        }
        let bytes = self.bytes(path)?;
        let (content, bin) = text(&bytes);
        result["result"] = json!(content);
        result["binary"] = json!(binary || bin);
        self.check(&status["revision"])?;
        if result.to_string().len() > 12 * 1024 * 1024 {
            return Err(too_large());
        }
        Ok(result)
    }
}
fn normalized_path(bytes: &[u8]) -> Result<PathBuf> {
    let path = PathBuf::from(utf8(bytes)?.trim_end_matches(['\r', '\n']));
    if !path.is_absolute() {
        return Err(unsafe_path());
    }
    Ok(crate::session_creation::session_path(
        path.canonicalize().map_err(std_io_error)?,
    ))
}
