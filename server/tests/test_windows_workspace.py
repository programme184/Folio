"""Exercise Win32 filesystem semantics with real handles, drives and junctions."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import agent_server as server


@unittest.skipUnless(os.name == "nt", "requires Windows")
class WindowsWorkspaceTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.root = self.base / "project"
        self.root.mkdir()
        self.enterContext(patch.dict(server.STORE.sessions, {"win": {"id": "win", "cwd": str(self.root)}}))

    def entries(self, path=""):
        return server.list_workspace_entries_sync("win", path, 0, 30)["entries"]

    def test_mutations_and_revision(self):
        server.create_workspace_entry_sync("win", "中文", "directory")
        server.create_workspace_entry_sync("win", "中文/foo.txt", "file")
        old = server.read_workspace_file_sync("win", "中文\\foo.txt")
        server.write_workspace_file_sync("win", "中文/foo.txt", "hello", old["revision"])
        with self.assertRaises(server.HTTPException) as conflict:
            server.write_workspace_file_sync("win", "中文/foo.txt", "bad", old["revision"])
        self.assertEqual(conflict.exception.status_code, 409)
        server.rename_workspace_entry_sync("win", "中文/foo.txt", "bar.txt", self.entries("中文")[0]["revision"])
        self.assertTrue(server.search_workspace_files_sync("win", "bar", 10)["entries"])
        absolute = (self.root / "中文/bar.txt").as_posix()
        self.assertEqual(server.read_absolute_file_sync("win", absolute)["content"], "hello")
        server.remove_workspace_entry_sync("win", "中文", self.entries()[0]["revision"], True)
        self.assertEqual(self.entries(), [])

    def test_no_traversal_device_or_stream(self):
        for path in ("..\\outside", "test:stream", "C:test", "NUL.txt", "trailing.", "\\\\server\\share"):
            with self.subTest(path=path), self.assertRaises(server.HTTPException) as error:
                server.create_workspace_entry_sync("win", path, "file")
            self.assertEqual(error.exception.status_code, 400)
        self.assertEqual(self.entries(), [])

    def test_junction_is_not_traversed(self):
        (self.base / "outside").write_bytes(b"private")
        # Only use fixed, relative arguments with the cmd builtin.
        subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", "link", ".."], cwd=self.root, check=True)
        self.assertEqual(self.entries(), [])
        with self.assertRaises(server.HTTPException) as blocked:
            server.read_workspace_file_sync("win", "link/outside")
        self.assertEqual(blocked.exception.status_code, 403)
        with self.assertRaises(server.HTTPException):
            server.create_workspace_entry_sync("win", "link/new", "file")
        self.assertFalse((self.base / "new").exists())

    def test_provider_private_storage(self):
        store = server.codex_provider.ProviderStore(self.base / "provider")
        self.assertIsNone(store._read("missing.json"))
        store._atomic("sample.json", {"sample": True})
        self.assertEqual(store._read("sample.json"), {"sample": True})
        os.link(store.root / "sample.json", self.base / "alias")
        with self.assertRaises(ValueError):
            store._read("sample.json")
