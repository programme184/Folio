use super::*;

/// Hold the real Git lock while Git works on an adjacent copy. Preserve both
/// files if publication fails after HEAD or the worktree may have changed.
struct Index {
    lock: PathBuf,
    temp: PathBuf,
    preserve: bool,
}
impl Drop for Index {
    fn drop(&mut self) {
        if !self.preserve {
            let _ = disk::remove_file(&self.temp);
            let _ = disk::remove_file(&self.lock);
        }
    }
}
impl Index {
    fn acquire(repo: &Repo) -> Result<Self> {
        let lock = repo.gitdir.join("index.lock");
        disk::File::create_new(&lock).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                problem(
                    "git_index_locked",
                    "The index is locked. Wait for Git or check for an index recovery file.",
                )
            } else {
                std_io_error(e)
            }
        })?;
        let index = Self {
            lock,
            temp: repo
                .gitdir
                .join(format!("folio-index-{}", uuid::Uuid::new_v4().simple())),
            preserve: false,
        };
        if let Some(meta) = optional_meta(&repo.index)? {
            if linked(&meta) || !meta.is_file() {
                return Err(unsafe_path());
            }
            let mut output = disk::File::create_new(&index.temp).map_err(std_io_error)?;
            std::io::copy(
                &mut disk::File::open(&repo.index).map_err(std_io_error)?,
                &mut output,
            )
            .map_err(std_io_error)?;
        }
        Ok(index)
    }
    fn publish(&mut self, repo: &Repo) -> Result<()> {
        self.preserve = true;
        let recovery = |_: std::io::Error| {
            fail(
                StatusCode::INSUFFICIENT_STORAGE,
                "git_index_recovery_required",
                "Index publication failed. Keep index.lock and recover the adjacent folio-index file before further writes.",
            )
        };
        disk::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.temp)
            .and_then(|f| f.sync_all())
            .map_err(recovery)?;
        disk::rename(&self.temp, &repo.index).map_err(recovery)?;
        self.preserve = false;
        #[cfg(unix)]
        disk::File::open(&repo.gitdir)
            .and_then(|dir| dir.sync_all())
            .map_err(std_io_error)?;
        Ok(())
    }
}
fn unresolved() -> Failure {
    problem(
        "git_unresolved_conflict",
        "Resolve all selected conflicts before continuing.",
    )
}
impl Repo {
    fn check_config(&self, action: &str, paths: &[&str]) -> Result<()> {
        if matches!(action, "stage" | "resolve" | "continue" | "abort") && !paths.is_empty() {
            let mut input = Vec::new();
            for path in paths {
                input.extend_from_slice(path.as_bytes());
                input.push(0);
            }
            let (attrs, ok, _) = self.run(
                &["check-attr", "-z", "--stdin", "filter", "merge"],
                None,
                Some(&input),
                false,
            )?;
            if !ok {
                return Err(command::failed());
            }
            let fields: Vec<_> = attrs.split(|b| *b == 0).collect();
            for field in fields.chunks_exact(3) {
                if matches!(field[2], b"unspecified" | b"unset")
                    || field[1] == b"merge"
                        && (matches!(action, "stage" | "resolve")
                            || matches!(field[2], b"set" | b"text" | b"binary" | b"union"))
                {
                    continue;
                }
                return Err(problem(
                    "git_custom_driver",
                    "Use the terminal for custom Git filters and merge drivers.",
                ));
            }
        }
        if matches!(action, "commit" | "continue" | "abort") {
            let hooks = self.git(&["rev-parse", "--git-path", "hooks"])?;
            let directory = self.root.join(utf8(&hooks)?.trim_end_matches(['\r', '\n']));
            if directory.exists() {
                for item in disk::read_dir(directory).map_err(std_io_error)? {
                    let path = item.map_err(std_io_error)?.path();
                    if path.extension().is_some_and(|s| s == "sample") || !path.is_file() {
                        continue;
                    }
                    #[cfg(unix)]
                    if path.metadata().map_err(std_io_error)?.mode() & 0o111 == 0 {
                        continue;
                    }
                    return Err(problem(
                        "git_hooks_require_terminal",
                        "Run Git in the terminal so repository hooks can run normally.",
                    ));
                }
            }
        }
        if action == "continue" && self.operation() == Some("rebase") {
            let todo = self.gitdir.join("rebase-merge/git-rebase-todo");
            if todo.is_file()
                && disk::read_to_string(todo)
                    .map_err(std_io_error)?
                    .lines()
                    .any(|line| matches!(line.split_whitespace().next(), Some("exec" | "x")))
            {
                return Err(problem(
                    "git_rebase_exec",
                    "Use the terminal for a rebase with executable commands.",
                ));
            }
        }
        Ok(())
    }
    pub(super) fn action(&self, body: &Value) -> Result<Value> {
        let action = body["action"].as_str().unwrap_or_default();
        let mut index = Index::acquire(self)?;
        let expected = &body["expected_revision"];
        let before = self.check(expected)?;
        let conflicts = before["conflict_count"] != 0;
        let files = before["files"].as_array().unwrap();
        match action {
            "stage" | "unstage" => {
                let invalid = || {
                    bad(
                        "git_invalid_selection",
                        "Select files from the current changes.",
                    )
                };
                let selected = body["paths"]
                    .as_array()
                    .filter(|p| (1..=1000).contains(&p.len()))
                    .ok_or_else(invalid)?;
                let mut paths = vec![];
                for p in selected {
                    let file = files.iter().find(|f| f["path"] == *p).ok_or_else(invalid)?;
                    if file["conflicted"] == true {
                        return Err(unresolved());
                    }
                    paths.push(p.as_str().ok_or_else(invalid)?);
                    if let Some(old) = file["original_path"].as_str() {
                        paths.push(old)
                    }
                }
                paths.sort_unstable();
                paths.dedup();
                self.check_config(action, &paths)?;
                let mut args = if action == "stage" {
                    vec!["add", "--"]
                } else if before["head"].is_null() {
                    vec!["update-index", "--force-remove", "--"]
                } else {
                    vec!["reset", "--quiet", "HEAD", "--"]
                };
                args.extend(paths);
                if !self.run(&args, Some(&index.temp), None, false)?.1 {
                    return Err(command::failed());
                }
                self.check(expected)?;
            }
            "commit" => {
                let message = body["message"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty() && s.len() <= 65536 && !s.contains('\0'))
                    .ok_or_else(|| bad("git_commit_message_required", "Enter a commit message."))?;
                if conflicts {
                    return Err(unresolved());
                }
                if !before["operation"].is_null() {
                    return Err(problem(
                        "git_operation_in_progress",
                        "Use Continue to finish the current Git operation.",
                    ));
                }
                if before["staged_count"] == 0 {
                    return Err(problem(
                        "git_nothing_staged",
                        "Stage and review files before committing.",
                    ));
                }
                self.check_config(action, &[])?;
                self.check(expected)?;
                let result = self.run(
                    &["commit", "--file=-"],
                    Some(&index.temp),
                    Some(message.as_bytes()),
                    true,
                );
                index.publish(self)?;
                if !result?.1 {
                    return Err(command::failed());
                }
                drop(index);
                return self.status();
            }
            "resolve" => {
                let path = body["path"].as_str().ok_or_else(unsafe_path)?;
                self.validate(path)?;
                self.check_config(action, &[path])?;
                let conflict = self.conflict(path)?;
                if conflict["revision"] != *expected {
                    return Err(stale());
                }
                if conflict["binary"] == true {
                    return Err(problem(
                        "git_binary_conflict",
                        "Resolve binary conflicts in a terminal.",
                    ));
                }
                let content = body["content"]
                    .as_str()
                    .filter(|s| !s.contains('\0') && s.len() <= MAX_TEXT)
                    .ok_or_else(|| {
                        bad("git_resolution_required", "Provide resolved UTF-8 text.")
                    })?;
                if content.lines().any(|line| {
                    matches!(
                        line.split(' ').next(),
                        Some("<<<<<<<" | "=======" | ">>>>>>>" | "|||||||")
                    )
                }) {
                    return Err(problem(
                        "git_conflict_markers",
                        "Remove conflict markers before saving.",
                    ));
                }
                self.check(expected)?;
                let old = conflict["result"].as_str().ok_or_else(stale)?;
                let current = read_file(self.workspace(), path)?;
                if current["content"] != old {
                    return Err(stale());
                }
                let revision = &current["revision"];
                write_file(
                    self.workspace(),
                    json!({"path":path,"expected_revision":revision,"content":content}),
                )?;
                let saved = || {
                    problem(
                        "git_resolution_saved_not_staged",
                        "Resolution saved but not staged. Refresh the repository.",
                    )
                };
                if !self
                    .run(&["add", "--", path], Some(&index.temp), None, false)
                    .map_err(|_| saved())?
                    .1
                {
                    return Err(saved());
                }
                let (bytes, ok, _) = self
                    .run(
                        &["show", &format!(":{path}")],
                        Some(&index.temp),
                        None,
                        false,
                    )
                    .map_err(|_| saved())?;
                if !ok || bytes != content.as_bytes() || self.bytes(path)? != bytes {
                    return Err(saved());
                }
            }
            "continue" | "abort" => {
                let op = before["operation"].as_str().ok_or_else(|| {
                    problem("git_no_operation", "No Git operation is in progress.")
                })?;
                if action == "abort" && body["confirmed"] != true {
                    return Err(bad(
                        "git_abort_confirmation_required",
                        "Confirm aborting the operation.",
                    ));
                }
                if action == "continue" && conflicts {
                    return Err(unresolved());
                }
                let tracked = self.git(&["ls-files", "-z"])?;
                self.check_config(
                    action,
                    &utf8(&tracked)?.split_terminator('\0').collect::<Vec<_>>(),
                )?;
                self.check(expected)?;
                let result = self.run(&[op, &format!("--{action}")], Some(&index.temp), None, true);
                index.publish(self)?;
                drop(index);
                if !result?.1
                    && (action != "continue"
                        || self.git(&["ls-files", "--unmerged", "-z"])?.is_empty())
                {
                    return Err(command::failed());
                }
                return self.status();
            }
            _ => return Err(bad("git_invalid_action", "Unsupported Git action.")),
        }
        index.publish(self)?;
        drop(index);
        self.status()
    }
}
