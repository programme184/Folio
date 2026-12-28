use super::*;
#[tokio::test]
async fn dropping_an_observed_live_command_terminates_its_exact_leader_and_descendant() {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).unwrap();
    let directory = std::env::temp_dir().join(format!(
        "native-command-cleanup-{}-{}",
        std::process::id(),
        uuid::Uuid::from_bytes(nonce)
    ));
    std::fs::create_dir(&directory).unwrap();
    struct Root(std::path::PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = Root(directory);
    let runner = Runner::new(1).unwrap();
    let mut command = spec(
        "trap '' TERM; /bin/sleep 30 & child=$!; printf '%s %s' \"$$\" \"$child\" > pids; wait",
    );
    command.cwd = root.0.clone();
    let job = runner.start(command).unwrap();
    let mut completion = job.completion();
    let pids = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(root.0.join("pids")) {
                let pids = text
                    .split_whitespace()
                    .map(|value| value.parse::<i32>().unwrap())
                    .collect::<Vec<_>>();
                if pids.len() == 2 {
                    break pids;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(!*completion.borrow());
    drop(job);
    tokio::time::timeout(Duration::from_secs(2), completion.wait_for(|done| *done))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        unsafe { libc::kill(pids[0], 0) },
        -1,
        "owned leader must be reaped"
    );
    #[cfg(target_os = "linux")]
    // Reaping the leader does not synchronize signal delivery to its child.
    // Require the child to disappear or reach zombie state within the deadline.
    tokio::time::timeout(Duration::from_secs(2), async {
        let path = format!("/proc/{}/stat", pids[1]);
        loop {
            match std::fs::read_to_string(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => panic!("cannot verify descendant termination: {e}"),
                Ok(stat) if stat.rsplit_once(") ").unwrap().1.starts_with('Z') => break,
                Ok(_) => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    })
    .await
    .expect("owned descendant survived cleanup");
}
fn spec(script: &str) -> Spec {
    Spec {
        executable: "/bin/sh".into(),
        arguments: vec!["-c".into(), script.into()],
        cwd: "/".into(),
        environment: BTreeMap::new(),
        input: vec![],
        timeout: Duration::from_secs(3),
        exit_grace: Duration::from_millis(20),
        stream_limit: 1024,
        private_outputs: false,
    }
}

#[tokio::test]
async fn runner_shutdown_fences_clones_and_joins_admitted_work_without_callers() {
    let runner = Runner::new(2).unwrap();
    let clone = runner.clone();
    let one = runner.start(spec("/bin/sleep 20")).unwrap();
    let two = clone.start(spec("/bin/sleep 20")).unwrap();
    let mut completion = one.completion();
    drop(one);
    runner.shutdown().await.unwrap();
    completion.wait_for(|done| *done).await.unwrap();
    assert_eq!(two.wait().await.unwrap_err().kind, ErrorKind::Closed);
    assert_eq!(
        clone.start(spec("exit 0")).err().unwrap().kind,
        ErrorKind::Closed
    );
    clone.shutdown().await.unwrap();
}

#[tokio::test]
async fn separate_bounded_streams_no_ambient_environment_and_private_outputs() {
    let runner = Runner::new(1).unwrap();
    let mut command = spec("printf '%s' \"${HOME-unset}\"; printf 'private-stderr' >&2; umask");
    command.private_outputs = true;
    let output = runner.start(command).unwrap().wait().await.unwrap();
    assert!(
        String::from_utf8(output.stdout.clone())
            .unwrap()
            .starts_with("unset0077")
    );
    assert_eq!(output.stderr, b"private-stderr");
    assert!(!format!("{output:?}").contains("private-stderr"));
    assert!(runner.start(spec("exit 0")).unwrap().wait().await.is_ok());
}

#[tokio::test]
async fn either_output_stream_exceeding_limit_fails_without_echoing_raw_output() {
    let runner = Runner::new(1).unwrap();
    for target in ["", " >&2"] {
        let mut command = spec(&format!("printf 'raw-secret-data'{target}"));
        command.stream_limit = 4;
        let error = runner.start(command).unwrap().wait().await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Capacity);
        assert_eq!(error.delivery, Delivery::Sent);
        assert!(!format!("{error:?}").contains("raw-secret-data"));
    }
}

#[tokio::test]
async fn failed_exit_is_redacted_and_capacity_released_before_receipt() {
    let runner = Runner::new(1).unwrap();
    let error = runner
        .start(spec("printf 'raw-secret-data' >&2; exit 19"))
        .unwrap()
        .wait()
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Rejected);
    assert_eq!(error.delivery, Delivery::Sent);
    assert!(!format!("{error:?}").contains("raw-secret-data"));
    assert!(runner.start(spec("exit 0")).unwrap().wait().await.is_ok());
}

#[tokio::test]
async fn cancellation_and_timeout_join_exact_group_and_release_admission() {
    let runner = Runner::new(1).unwrap();
    let job = runner
        .start(spec("trap '' TERM; /bin/sleep 10 & wait"))
        .unwrap();
    assert_eq!(
        runner.start(spec("exit 0")).err().unwrap().kind,
        ErrorKind::Capacity
    );
    let mut done = job.completion();
    assert_eq!(
        job.cancel_and_wait().await.unwrap_err().kind,
        ErrorKind::Closed
    );
    done.wait_for(|done| *done).await.unwrap();
    let mut command = spec("trap '' TERM; /bin/sleep 10 & wait");
    command.timeout = Duration::from_millis(30);
    assert_eq!(
        runner
            .start(command)
            .unwrap()
            .wait()
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Timeout
    );
    assert!(runner.start(spec("exit 0")).unwrap().wait().await.is_ok());
}

#[tokio::test]
async fn dropped_waiter_keeps_tracked_cleanup_and_leader_exit_cannot_leave_pipes_held() {
    let runner = Runner::new(1).unwrap();
    let job = runner
        .start(spec("trap '' TERM; /bin/sleep 10 & wait"))
        .unwrap();
    let mut completion = job.completion();
    drop(job);
    tokio::time::timeout(Duration::from_secs(2), completion.wait_for(|done| *done))
        .await
        .unwrap()
        .unwrap();
    let started = tokio::time::Instant::now();
    let output = runner
        .start(spec("/bin/sleep 10 & printf 'leader-finished'; exit 0"))
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert_eq!(output.stdout, b"leader-finished");
    assert!(started.elapsed() < Duration::from_secs(2));
}
