"""Rust preview workspace transport through a real authenticated process."""
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import unittest
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

SERVER = os.environ.get("AGENTSDOCK_NATIVE_SERVER_BINARY")
CODEX = os.environ.get("AGENTSDOCK_NATIVE_CODEX_BINARY")


@unittest.skipUnless(SERVER and CODEX, "native server and Codex executable not configured")
class NativeWorkspaceHttpTests(unittest.TestCase):
    def test_workspace_listing_text_save_and_confinement(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            workspace = root / "project"
            workspace.mkdir()
            (workspace / "folder").mkdir()
            original = workspace / "folder" / "notes.txt"
            original.write_text("draft\n")
            (root / "outside.txt").write_text("outside\n")
            (workspace / "outside-link").symlink_to(root, target_is_directory=True)
            (workspace / "file-link").symlink_to(root / "outside.txt")
            (root / "state").mkdir(mode=0o700)
            codex_home = root / "codex"
            codex_home.mkdir(mode=0o700)
            env = {**os.environ, "AGENTSDOCK_AGENT_TOKEN": "isolated-workspace",
                   "AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND": "1", "AGENTSDOCK_NATIVE_DESKTOP_PREVIEW": "1"}
            args = [SERVER, "serve", "--state-dir", str(root / "state"),
                    "--codex-bin", CODEX, "--codex-home", str(codex_home)]
            with subprocess.Popen(args, env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
                try:
                    self.assertTrue(select.select([process.stdout], [], [], 10)[0])
                    origin = "http://" + json.loads(process.stdout.readline())["address"]

                    def call(path, body=None, method=None, authorized=True):
                        headers = {"Content-Type": "application/json"}
                        if authorized:
                            headers["X-AgentsDock-Token"] = "isolated-workspace"
                        request = Request(origin + path, headers=headers, method=method,
                                          data=json.dumps(body).encode() if body is not None else None)
                        with urlopen(request, timeout=5) as response:
                            return json.load(response)

                    def rejected(status, path, **options):
                        with self.assertRaises(HTTPError) as error:
                            call(path, **options)
                        self.assertEqual(error.exception.code, status)

                    self.assertTrue(call("/api/health")["capabilities"]["workspace_files"]["relative_paths_only"])
                    created = call("/api/sessions", {"backend": "codex", "cwd": str(workspace)})["session"]
                    base = "/api/sessions/" + created["id"]
                    files = base + "/workspace"
                    self.assertEqual(call(files)["root"], str(workspace))
                    rejected(401, files + "/entries", authorized=False)
                    entries = call(files + "/entries?limit=1")
                    self.assertEqual([(e["name"], e["kind"]) for e in entries["entries"]], [("folder", "directory")])
                    self.assertTrue(entries["has_more"])
                    search = call(files + "/search?q=notes")
                    self.assertEqual([e["path"] for e in search["entries"]], ["folder/notes.txt"])
                    (workspace / "a-notes.txt").write_text("partial")
                    (workspace / "node_modules").mkdir()
                    (workspace / "node_modules" / "notes.txt").write_text("ignored")
                    ranked = call(files + "/search?q=%20NOTES.txt%20&limit=1")
                    self.assertEqual(ranked["entries"][0]["path"], "folder/notes.txt")
                    self.assertTrue(ranked["truncated"])
                    self.assertEqual(len(call(files + "/search?q=notes.txt")["entries"]), 2)
                    self.assertTrue(all(e["kind"] == "file" for e in call(files + "/search")["entries"]))
                    call(files + "/entry", {"path": "drafts", "kind": "directory"})
                    item = {"path": "drafts/文档.md", "kind": "file"}
                    created = call(files + "/entry", item)
                    self.assertEqual(created["entry"], call(files + "/entries?path=drafts")["entries"][0])
                    self.assertEqual(created["file"]["content"], "")
                    rejected(409, files + "/entry", body=item)
                    rejected(400, files + "/entry", body={**item, "path": "../outside.txt"})
                    rename = {"path": item["path"], "new_name": "new.md",
                              "expected_revision": created["entry"]["revision"]}
                    rejected(400, files + "/entry", body={**rename, "new_name": "../outside.txt"}, method="PATCH")
                    rejected(409, files + "/entry", body={**rename, "expected_revision": "0"*64}, method="PATCH")
                    call(files + "/entry", {"path": "drafts/existing", "kind": "file"})
                    rejected(409, files + "/entry", body={**rename, "new_name": "existing"}, method="PATCH")
                    moved = call(files + "/entry", rename, method="PATCH")
                    self.assertEqual(moved["entry"]["path"], "drafts/new.md")
                    def delete_path(entry, recursive=False):
                        return files + "/entry?" + urlencode({"path": entry["path"],
                            "expected_revision": entry["revision"], "recursive": str(recursive).lower()})
                    rejected(409, delete_path({**moved["entry"], "revision": "0"*64}), method="DELETE")
                    self.assertTrue(call(delete_path(moved["entry"]), method="DELETE")["removed"])
                    (workspace / "drafts" / "nested").mkdir()
                    (workspace / "drafts" / "nested" / "outside").symlink_to(root / "outside.txt")
                    drafts = next(e for e in call(files + "/entries")["entries"] if e["name"] == "drafts")
                    rejected(409, delete_path(drafts), method="DELETE")
                    self.assertTrue(call(delete_path(drafts, True), method="DELETE")["removed"])
                    self.assertFalse((workspace / "drafts").exists())
                    self.assertEqual((root / "outside.txt").read_text(), "outside\n")
                    media = workspace / "图.png"
                    media.write_bytes(b"0123456789")
                    headers = {"X-AgentsDock-Token": "isolated-workspace"}
                    preview = origin + files + "/preview?" + urlencode({"path": media.name})
                    download = origin + files + "/download?" + urlencode({"path": media.name})
                    partial = Request(preview, headers={**headers, "Range": "bytes=2-5"})
                    with urlopen(partial, timeout=5) as response:
                        self.assertEqual(response.status, 206)
                        self.assertEqual(response.headers["Content-Range"], "bytes 2-5/10")
                        self.assertEqual(response.read(), b"2345")
                    with urlopen(Request(download, headers=headers), timeout=5) as response:
                        self.assertEqual(response.read(), media.read_bytes())
                        self.assertIn("%E5%9B%BE.png", response.headers["Content-Disposition"])
                    with urlopen(Request(preview, method="HEAD", headers=headers), timeout=5) as response:
                        self.assertEqual(response.read(), b"")
                        self.assertEqual(response.headers["Content-Length"], "10")
                    rejected(400, files + "/download?path=../outside.txt")
                    rejected(403, files + "/download?path=file-link")
                    rejected(415, files + "/preview?path=folder/notes.txt")
                    path = files + "/file?" + urlencode({"path": "folder/notes.txt"})
                    current = call(path)
                    self.assertEqual(current["content"], "draft\n")
                    body = {"path": "folder/notes.txt", "content": "修改后的文本\n", "expected_revision": current["revision"]}
                    written = call(files + "/file", body, method="PUT")
                    self.assertEqual(call(path), written)
                    self.assertEqual(original.read_text(), body["content"])
                    rejected(409, files + "/file", body={**body, "content": "stale"}, method="PUT")
                    for escaping, status in (("../outside.txt", 400), (str(root / "outside.txt"), 400),
                                             ("file-link", 403), ("outside-link/outside.txt", 400)):
                        rejected(status, files + "/file?" + urlencode({"path": escaping}))
                    self.assertEqual((root / "outside.txt").read_text(), "outside\n")
                    call(base, {"archived": True}, method="PATCH")
                    rejected(409, files + "/entry", body=rename, method="PATCH")
                    rejected(409, delete_path(drafts), method="DELETE")
                    self.assertFalse(call(path)["writable"])
                    rejected(409, files + "/file", body={**body, "expected_revision": written["revision"]}, method="PUT")
                finally:
                    process.terminate()
                    _, stderr = process.communicate(timeout=15)
                    self.assertEqual(process.returncode, 0, stderr)


if __name__ == "__main__":
    unittest.main()
