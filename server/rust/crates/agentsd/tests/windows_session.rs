//! Exercise a real listener without sharing credentials, projects or state.
#![cfg(windows)]
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Server(Child, String);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn launch(state: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_agentsd"))
        .args(["serve", "--bind", "127.0.0.1", "--port", "0", "--state-dir"])
        .arg(state)
        .env("AGENTSDOCK_AGENT_TOKEN", "native-test-only")
        .env("AGENTSDOCK_WINDOWS_WORKSPACE_PREVIEW", "1")
        .env_remove("AGENTSDOCK_NATIVE_DESKTOP_PREVIEW")
        .env_remove("AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}
impl Server {
    fn start(state: &Path) -> Self {
        let mut server = Self(launch(state), String::new());
        let mut line = String::new();
        BufReader::new(server.0.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let event: Value = serde_json::from_str(&line).unwrap();
        server.1 = event["address"].as_str().unwrap().into();
        server
    }
    fn request(&self, method: &str, path: &str, body: Value, status: u16) -> Value {
        let (_, payload) = self.raw_request(method, path, body, status, "");
        serde_json::from_str(&payload).unwrap()
    }
    fn raw_request(
        &self,
        method: &str,
        path: &str,
        body: Value,
        status: u16,
        extra: &str,
    ) -> (String, String) {
        let mut stream = TcpStream::connect(&self.1).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        let token = if status == 401 {
            "wrong"
        } else {
            "native-test-only"
        };
        let bytes = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let auth = if path.contains("/workspace/absolute-entr") && status != 401 {
            format!("X-AgentsDock-Token: {token}")
        } else {
            format!("Authorization: Bearer {token}")
        };
        write!(stream,"{method} /api/{path} HTTP/1.1\r\n{extra}Host: {}\r\n{auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bytes}",self.1,bytes.len()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, payload) = response.split_once("\r\n\r\n").unwrap();
        assert!(
            head.starts_with(&format!("HTTP/1.1 {status} ")),
            "{method} {path} {response}"
        );
        (head.to_string(), payload.to_string())
    }
}
fn absolute_files(server: &Server, ws: &str, base: &Path) {
    let other = base.join("other project");
    fs::create_dir(&other).unwrap();
    let url = |path: &Path| {
        path.to_str()
            .unwrap()
            .bytes()
            .map(|b| format!("%{b:02X}"))
            .collect::<String>()
    };
    let list = format!("{ws}/absolute-entries?path={}", url(&other));
    server.raw_request(
        "GET",
        &list,
        Value::Null,
        401,
        "X-AgentsDock-Token: native-test-only\r\n",
    );
    server.raw_request(
        "GET",
        &list,
        Value::Null,
        403,
        "Origin: https://example.org\r\n",
    );
    server.request(
        "GET",
        &format!("{list}&remote_host=remote"),
        Value::Null,
        501,
    );
    let entry = format!("{ws}/absolute-entry");
    let file = format!("{ws}/absolute-file");
    for path in [
        r"C:relative",
        r"C:\..\escape",
        r"\\server\share\file",
        r"C:\file:stream",
        r"C:\\bad",
        r"\\?\C:\file",
    ] {
        server.request("POST", &entry, json!({"path":path,"kind":"file"}), 400);
    }
    let src = other.join("测试.md");
    let created = server.request("POST", &entry, json!({"path":src,"kind":"file"}), 200);
    assert_eq!(created["file"]["path"], json!(src));
    let edit = json!({"path":src,"content":"新稿","expected_revision":created["file"]["revision"]});
    let (_, payload) =
        server.raw_request("PUT", &file, edit.clone(), 200, "Sec-Fetch-Mode: cors\r\n");
    let saved: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(saved["scope"], "absolute");
    server.request("PUT", &file, edit, 409);
    let read = server.request(
        "GET",
        &format!("{file}?path={}", url(&src)),
        Value::Null,
        200,
    );
    assert_eq!(read["content"], "新稿");
    let page = server.request("GET", &list, Value::Null, 200);
    assert_eq!(page["entries"][0]["path"], json!(src));
    let dest = other.join("dir");
    server.request("POST", &entry, json!({"path":dest,"kind":"directory"}), 200);
    let moved = dest.join("moved.md");
    let req = json!({"path":src,"destination_path":moved,"expected_revision":page["entries"][0]["revision"]});
    fs::write(&moved, "existing").unwrap();
    server.request("PATCH", &entry, req.clone(), 409);
    assert_eq!(fs::read_to_string(&moved).unwrap(), "existing");
    fs::remove_file(&moved).unwrap();
    let result = server.request("PATCH", &entry, req, 200);
    assert_eq!(result["entry"]["path"], json!(moved));
    assert_eq!(result["previous_path"], json!(src));
    assert_eq!(fs::read_to_string(&moved).unwrap(), "新稿");
    let renamed=server.request("PATCH",&entry,json!({"path":moved,"new_name":"renamed.md","expected_revision":result["entry"]["revision"]}),200);
    let path = dest.join("renamed.md");
    server.request(
        "DELETE",
        &format!(
            "{entry}?path={}&expected_revision={}",
            url(&path),
            renamed["entry"]["revision"].as_str().unwrap()
        ),
        Value::Null,
        200,
    );
    assert!(!path.exists());
    let png = other.join("图.png");
    fs::write(&png, "012345").unwrap();
    let preview = format!("{ws}/absolute-preview?path={}", url(&png));
    for method in ["GET", "HEAD"] {
        let (head, body) =
            server.raw_request(method, &preview, Value::Null, 206, "Range: bytes=2-4\r\n");
        assert!(head.contains("content-range: bytes 2-4/6"));
        assert_eq!(body, if method == "HEAD" { "" } else { "234" });
    }
}

#[test]
fn windows_session_lifecycle() {
    let tmp = std::env::temp_dir().join(format!(
        "folio-native-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&tmp).unwrap();
    let root = Fixture(tmp);
    let state = root.0.join("state");
    let cwd = root.0.join("测试");
    fs::create_dir_all(cwd.join("项目")).unwrap();
    fs::write(cwd.join("skip.txt"), "ignored").unwrap();
    let server = Server::start(&state);
    let mut second = launch(&state);
    for _ in 0..80 {
        if second.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if second.try_wait().unwrap().is_none() {
        let _ = second.kill();
    }
    let out = second.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("Another process owns"));
    server.request("GET", "sessions", Value::Null, 401);
    let escaped = cwd
        .to_str()
        .unwrap()
        .as_bytes()
        .iter()
        .map(|b| format!("%{b:02X}"))
        .collect::<String>();
    let folders = server.request(
        "GET",
        &format!("working-directories/complete?path={escaped}"),
        Value::Null,
        200,
    );
    assert_eq!(folders["suggestions"].as_array().unwrap().len(), 1);
    assert_eq!(folders["suggestions"][0]["name"], "项目");
    assert!(
        folders["drives"]
            .as_array()
            .unwrap()
            .contains(&json!(&cwd.to_str().unwrap()[..3]))
    );
    let created = server.request(
        "POST",
        "sessions",
        json!({"backend":"codex","cwd":cwd}),
        200,
    );
    let id = created["session"]["id"].as_str().unwrap();
    let path = format!("sessions/{id}");
    server.request("PATCH", &path, json!({"title":"跨进程保存"}), 200);
    let ws = format!("{path}/workspace");
    absolute_files(&server, &ws, &root.0);
    let get =
        |suffix: &str, status| server.request("GET", &format!("{ws}{suffix}"), Value::Null, status);
    assert_eq!(get("", 200)["root"], json!(cwd));
    fs::write(cwd.join("binary"), [0, 255]).unwrap();
    get("/file?path=binary", 415);
    fs::write(cwd.join("large"), vec![0u8; 2 * 1024 * 1024 + 1]).unwrap();
    get("/file?path=large", 413);
    get("/file?path=CON", 400);
    get("/file?path=skip.txt", 401);
    assert_eq!(get("/entries", 200)["entries"][0]["name"], "项目");
    assert_eq!(get("/search?q=skip", 200)["entries"][0]["path"], "skip.txt");
    get("/file?path=../outside", 400);
    get("/file?path=skip.txt%3Astream", 400);
    fs::hard_link(cwd.join("skip.txt"), cwd.join("alias")).unwrap();
    get("/file?path=alias", 400);
    fs::remove_file(cwd.join("alias")).unwrap();
    fs::write(cwd.join("项目/内容.md"), "初稿").unwrap();
    let url = "/file?path=%E9%A1%B9%E7%9B%AE%2F%E5%86%85%E5%AE%B9.md";
    let old = get(url, 200);
    assert_eq!(old["content"], "初稿");
    let update =
        json!({"path":"项目/内容.md","expected_revision":old["revision"],"content":"新稿"});
    server.request("PUT", &format!("{ws}/file"), update.clone(), 200);
    server.request("PUT", &format!("{ws}/file"), update, 409);
    assert_eq!(get(url, 200)["content"], "新稿");

    fs::write(cwd.join("图.png"), "0123456789").unwrap();
    let preview = format!("{ws}/preview?path=%E5%9B%BE.png");
    let download = format!("{ws}/download?path=%E5%9B%BE.png");
    let (head, bytes) =
        server.raw_request("GET", &preview, Value::Null, 206, "Range: bytes=2-5\r\n");
    assert_eq!(bytes, "2345");
    assert!(head.contains("content-range: bytes 2-5/10"));
    assert!(head.contains("content-type: image/png"));
    let (head, bytes) =
        server.raw_request("HEAD", &preview, Value::Null, 206, "Range: bytes=-3\r\n");
    assert!(bytes.is_empty());
    assert!(head.contains("content-length: 3"));
    let (head, _) = server.raw_request("GET", &preview, Value::Null, 416, "Range: bytes=10-\r\n");
    assert!(head.contains("content-range: bytes */10"));
    let (head, bytes) = server.raw_request("GET", &download, Value::Null, 200, "");
    assert!(head.contains("attachment; filename*=UTF-8''%E5%9B%BE.png"));
    assert_eq!(bytes, "0123456789");
    let (head, bytes) = server.raw_request("HEAD", &download, Value::Null, 200, "");
    assert!(head.contains("content-length: 10"));
    assert!(bytes.is_empty());
    get("/download?path=../outside", 400);
    get("/preview?path=skip.txt", 415);
    get("/download?path=skip.txt", 401);
    let create = |path: &str, kind: &str, status| {
        server.request(
            "POST",
            &format!("{ws}/entry"),
            json!({"path":path,"kind":kind}),
            status,
        )
    };
    create("drafts", "directory", 200);
    let added = create("drafts/文档.md", "file", 200);
    assert_eq!(added["file"]["content"], "");
    assert_eq!(
        get("/entries?path=drafts", 200)["entries"][0],
        added["entry"]
    );
    create("drafts/文档.md", "file", 409);
    create("drafts", "directory", 409);
    create("../outside", "file", 400);
    create("bad:stream", "file", 400);
    create("skip.txt", "file", 409);
    assert_eq!(fs::read_to_string(cwd.join("skip.txt")).unwrap(), "ignored");
    let rename = |name: &str, revision: &Value, status| {
        server.request(
            "PATCH",
            &format!("{ws}/entry"),
            json!({"path":"drafts/文档.md","new_name":name,"expected_revision":revision}),
            status,
        )
    };
    let rev = &added["entry"]["revision"];
    rename("../outside", rev, 400);
    rename("new.md", &json!("0".repeat(64)), 409);
    create("drafts/existing", "file", 200);
    rename("existing", rev, 409);
    let moved = rename("new.md", rev, 200);
    assert_eq!(moved["entry"]["path"], "drafts/new.md");
    let delete = |path: &str, rev: &str, recursive: bool, status| {
        server.request(
            "DELETE",
            &format!("{ws}/entry?path={path}&expected_revision={rev}&recursive={recursive}"),
            Value::Null,
            status,
        )
    };
    delete("drafts/new.md", &"0".repeat(64), false, 409);
    delete(
        "drafts/new.md",
        moved["entry"]["revision"].as_str().unwrap(),
        false,
        200,
    );
    create("drafts/nested", "directory", 200);
    create("drafts/nested/file", "file", 200);
    let listing = get("/entries", 200);
    let dir = listing["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "drafts")
        .unwrap();
    let revision = dir["revision"].as_str().unwrap();
    delete("drafts", revision, false, 409);
    assert!(cwd.join("drafts/nested/file").exists());
    delete("drafts", revision, true, 200);
    assert!(!cwd.join("drafts").exists());
    fs::write(cwd.join("a-notes.md"), "partial").unwrap();
    fs::write(cwd.join("项目/notes.md"), "exact").unwrap();
    fs::create_dir(cwd.join("node_modules")).unwrap();
    fs::write(cwd.join("node_modules/notes.md"), "ignored").unwrap();
    let ranked = get("/search?q=%20NOTES.md%20&limit=1", 200);
    assert_eq!(ranked["entries"][0]["path"], "项目/notes.md");
    assert_eq!(ranked["truncated"], true);
    let files = get("/search?q=notes.md", 200);
    assert_eq!(files["entries"].as_array().unwrap().len(), 2);
    assert!(
        get("/search", 200)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["kind"] == "file")
    );
    drop(server);
    let restarted = Server::start(&state);
    let detail = restarted.request("GET", &path, Value::Null, 200);
    assert_eq!(detail["session"]["title"], "跨进程保存");
    assert_eq!(
        restarted.request("GET", &format!("{ws}{url}"), Value::Null, 200)["content"],
        "新稿"
    );
}
