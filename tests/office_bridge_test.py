"""Запуск: python3 -B -m unittest discover -s tests -p office_bridge_test.py -v."""

import importlib.util
import json
import os
from pathlib import Path
import queue
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock


HELPER = Path(__file__).resolve().parents[1] / "crates/henia-core/src/office_bridge.py"
spec = importlib.util.spec_from_file_location("office_bridge", HELPER)
bridge = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bridge)


class BridgeTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.events = []
        self.api = bridge.Bridge(self.root, self.events.append)
        self.addCleanup(self.api.close)

    def command(self, code, **kwargs):
        return self.api.dispatch({"op": "run_command", "argv": [sys.executable, "-c", code],
                                  **kwargs})

    def test_files_and_cwd(self):
        self.assertEqual(self.api.dispatch({"op": "write_file", "path": "a.txt",
                                           "data": "тест"}), {"written": 8})
        self.assertEqual(self.api.dispatch({"op": "read_file", "path": "a.txt"}),
                         {"data": "тест"})
        files = self.api.dispatch({"op": "list_files"})["files"]
        self.assertEqual(files, [{"name": "a.txt", "is_dir": False}])
        (self.root / "sub").mkdir()
        result = self.command("import os; print(os.getcwd())", cwd="sub")
        self.assertEqual(Path(result["stdout"].strip()), self.root / "sub")

    def test_boundary(self):
        for op in ("read_file", "write_file", "list_files"):
            with self.subTest(op=op), self.assertRaises(ValueError):
                self.api.dispatch({"op": op, "path": "../escape", "data": "x"})
        for cwd in ("..", str(self.root.parent), "missing"):
            with self.subTest(cwd=cwd), self.assertRaises(ValueError):
                self.command("pass", cwd=cwd)

    def test_scoped_documents(self):
        project = self.root / "project"
        (project / "docs").mkdir(parents=True)
        (project / "docs/MOBILE-APP.md").write_text("# Mobile", encoding="utf-8")
        (project / ".env").write_text("private")
        (project / ".git").mkdir()
        for name in ("credentials.json", "secrets.yaml", "id_ecdsa.pub", "store.kdbx"):
            (project / name).write_text("private")
        request = {"project": str(project)}
        listing = self.api.dispatch({**request, "op": "list_files", "path": "."})
        self.assertEqual(listing, {"scope": 1, "truncated": False,
                                  "files": [{"name": "docs", "is_dir": True}]})
        self.assertEqual(self.api.dispatch({**request, "op": "read_file", "path": "docs/MOBILE-APP.md"}),
                         {"scope": 1, "data": "# Mobile"})
        for path in ("../other.md", ".env", ".git/config", "docs/../../escape", "keys.pem", "credentials.json", "secrets.yaml", "id_ecdsa.pub", "store.kdbx", str(project / "docs/MOBILE-APP.md")):
            with self.subTest(path=path), self.assertRaises(ValueError):
                self.api.dispatch({**request, "op": "read_file", "path": path})

    def test_scoped_symlinks_cannot_reach_private_or_other_projects(self):
        project = self.root / "project"
        project.mkdir()
        (self.root / "other.md").write_text("outside project")
        (project / ".env").write_text("private")
        try:
            (project / "outside.md").symlink_to(self.root / "other.md")
            (project / "public.md").symlink_to(project / ".env")
        except OSError:
            self.skipTest("symlink creation unavailable")
        for path in ("outside.md", "public.md"):
            with self.subTest(path=path), self.assertRaises(ValueError):
                self.api.dispatch({"op": "read_file", "project": str(project), "path": path})
        self.assertEqual(self.api.dispatch({"op": "list_files", "project": str(project)})["files"], [])

    def test_scoped_project_root_cannot_be_replaced_by_a_symlink(self):
        project = self.root / "project"
        other = self.root / "other"
        other.mkdir()
        (other / "report.md").write_text("other project")
        try:
            project.symlink_to(other, target_is_directory=True)
        except OSError:
            self.skipTest("symlink creation unavailable")
        for op in ("list_files", "read_file"):
            with self.subTest(op=op), self.assertRaises(ValueError):
                self.api.dispatch({"op": op, "project": str(project), "path": "report.md" if op == "read_file" else "."})

    def test_symlink_boundary(self):
        with tempfile.TemporaryDirectory() as outside:
            (Path(outside) / "secret").write_text("untouched")
            try:
                (self.root / "link").symlink_to(outside, target_is_directory=True)
            except OSError:
                self.skipTest("symlink creation unavailable")
            for op in ("read_file", "write_file"):
                with self.subTest(op=op), self.assertRaises(ValueError):
                    self.api.dispatch({"op": op, "path": "link/secret", "data": "bad"})
            with self.assertRaises(ValueError):
                self.command("pass", cwd="link")
            self.assertEqual(self.api.dispatch({"op": "list_files"})["files"], [])
            self.assertEqual((Path(outside) / "secret").read_text(), "untouched")

    def test_file_and_directory_limits(self):
        (self.root / "big").write_bytes(b"x" * (bridge.MAX_FILE + 1))
        with self.assertRaises(ValueError):
            self.api.dispatch({"op": "read_file", "path": "big"})
        with self.assertRaises(ValueError):
            self.api.dispatch({"op": "write_file", "path": "big",
                               "data": "x" * (bridge.MAX_FILE + 1)})
        with mock.patch.object(bridge, "MAX_FILES", 1):
            (self.root / "second").touch()
            self.assertTrue(self.api.dispatch({"op": "list_files"})["truncated"])

    def test_command_pipes_exit_and_no_shell(self):
        result = self.api.command([sys.executable, "-c",
                                   "import sys; print(sys.argv[1]); "
                                   "print('err', file=sys.stderr); sys.exit(7)",
                                   "$(echo secret); & | > literal"])
        self.assertEqual(result["code"], 7)
        self.assertEqual(result["stdout"].strip(), "$(echo secret); & | > literal")
        self.assertEqual(result["stderr"].strip(), "err")

    def test_command_stdin_eof(self):
        result = self.command("import sys; print(repr(sys.stdin.read()))", timeout=2)
        self.assertEqual(result["stdout"].strip(), "''")
        self.assertFalse(result["timed_out"])

    def test_output_cap_and_timeout(self):
        with mock.patch.object(bridge, "MAX_OUTPUT", 8192):
            result = self.command("import os; os.write(1,b'x'*200000); "
                                  "os.write(2,b'y'*200000)")
        self.assertTrue(result["truncated"])
        self.assertEqual(len(result["stdout"]) + len(result["stderr"]), 8192)
        result = self.command("import time; time.sleep(30)", timeout=0.1)
        self.assertTrue(result["timed_out"])
        self.assertNotEqual(result["code"], 0)
        for value in (0, -1, 31, float("nan"), True):
            with self.assertRaises(ValueError):
                self.command("pass", timeout=value)

    def test_environment_inherited_without_environment_dump(self):
        with mock.patch.dict(os.environ, {"OFFICE_BRIDGE_TEST": "present"}):
            result = self.command("import os; print(os.environ['OFFICE_BRIDGE_TEST'])")
        self.assertEqual(result["stdout"].strip(), "present")

    def test_discover_sanitizes_versions(self):
        with mock.patch.object(bridge.shutil, "which", return_value=sys.executable), \
                mock.patch.object(self.api, "command", return_value={
                    "code": 0, "stdout": "claude 2.1.325\nAUTH=secret", "stderr": "secret"}):
            result = self.api.discover()
        self.assertNotIn("secret", json.dumps(result))
        self.assertTrue(all(cli["version"] == "2.1.325" for cli in result["cli"]))
        self.assertEqual(next(cli for cli in result["cli"] if cli["name"] == "codex")
                         ["kind"], "native")

    def test_discover_searches_local_bin(self):
        with mock.patch.object(bridge.shutil, "which", return_value=None) as which:
            self.assertEqual(self.api.discover()["cli"], [])
        self.assertIn(str(Path.home() / ".local/bin"), which.call_args.kwargs["path"])

    def test_invalid_argv_and_operations(self):
        for argv in ("echo hi", [], [1], ["a\0"], [""]):
            with self.assertRaises(ValueError):
                self.api.command(argv)
        with self.assertRaises(ValueError):
            self.api.dispatch({"op": "unknown"})

    def test_input_queue_and_process_count_are_bounded(self):
        child = bridge.Child.__new__(bridge.Child)
        child.proc = mock.Mock()
        child.proc.poll.return_value = None
        child.done = threading.Event()
        child.pending = queue.Queue(maxsize=1)
        child.write("first")
        with self.assertRaisesRegex(ValueError, "queue is full"):
            child.write("second")
        with mock.patch.object(bridge, "MAX_PROCESSES", 0), self.assertRaises(ValueError):
            self.api.dispatch({"op": "process_start", "id": "p",
                               "argv": [sys.executable, "-c", "pass"]})

    @unittest.skipUnless(os.name == "posix", "POSIX FIFO")
    def test_special_files_are_rejected(self):
        os.mkfifo(self.root / "fifo")
        for op in ("read_file", "write_file"):
            with self.subTest(op=op), self.assertRaises(ValueError):
                self.api.dispatch({"op": op, "path": "fifo", "data": "x"})


class TransportTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.proc = subprocess.Popen([sys.executable, "-B", str(HELPER), str(self.root)],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE)
        self.addCleanup(self.cleanup)
        self.records = queue.Queue()
        self.saved = []

        def read():
            for line in self.proc.stdout:
                self.records.put(line)
        self.reader = threading.Thread(target=read, daemon=True)
        self.reader.start()

    def cleanup(self):
        if self.proc.poll() is None:
            self.proc.stdin.close()
            try:
                self.proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3)
        self.reader.join(timeout=2)
        for pipe in (self.proc.stdin, self.proc.stdout, self.proc.stderr):
            pipe.close()

    def send(self, request, marker=False):
        data = (bridge.MARKER if marker else "") + json.dumps(request) + "\n"
        self.proc.stdin.write(data.encode())
        self.proc.stdin.flush()

    def take(self, predicate, timeout=8):
        deadline = time.monotonic() + timeout
        while True:
            for i, record in enumerate(self.saved):
                if predicate(record):
                    return self.saved.pop(i)
            line = self.records.get(timeout=max(0.01, deadline - time.monotonic()))
            self.assertTrue(line.startswith(bridge.MARKER.encode()), line[:100])
            record = json.loads(line[len(bridge.MARKER):])
            if predicate(record):
                return record
            self.saved.append(record)

    def request(self, op, **fields):
        self.send({"request_id": 1, "op": op, **fields})
        return self.take(lambda r: r.get("request_id") == 1)

    def test_streaming_write_exit_and_marker(self):
        self.send({"request_id": 1, "op": "process_start", "id": "p",
                   "argv": [sys.executable, "-u", "-c",
                            "import sys; print(sys.stdin.readline().strip()); "
                            "print('err',file=sys.stderr); sys.exit(3)"]}, marker=True)
        self.assertIn("result", self.take(lambda r: r.get("request_id") == 1))
        self.assertIn("result", self.request("process_write", id="p", data="hello\n"))
        event = self.take(lambda r: r.get("event") == "process_exit")
        self.assertEqual(event["code"], 3)
        self.assertEqual(event["id"], "p")
        for stream, expected in (("stdout", "hello"), ("stderr", "err")):
            event = self.take(lambda r: r.get("stream") == stream)
            self.assertIn(expected, event["data"])

    def test_stop_duplicate_and_oversized_write(self):
        argv = [sys.executable, "-c", "import time; time.sleep(30)"]
        self.assertIn("result", self.request("process_start", id="p", argv=argv))
        self.assertIn("error", self.request("process_start", id="p", argv=argv))
        self.assertIn("error", self.request("process_write", id="p",
                                             data="x" * (bridge.MAX_WRITE + 1)))
        self.assertIn("result", self.request("process_stop", id="p"))
        self.take(lambda r: r.get("event") == "process_exit")

    def test_bad_and_oversized_requests_recover(self):
        for line in (b"{bad json}\n", b"[]\n", b"x" * (bridge.MAX_REQUEST + 20) + b"\n"):
            self.proc.stdin.write(line)
            self.proc.stdin.flush()
            self.assertIn("error", self.take(lambda r: "error" in r))
        self.assertIn("result", self.request("list_files"))

    def test_eof_stops_child(self):
        self.request("process_start", id="p", argv=[sys.executable, "-c",
                                                    "import time; time.sleep(30)"])
        self.proc.stdin.close()
        self.proc.wait(timeout=8)
        self.take(lambda r: r.get("event") == "process_exit")
        self.assertEqual(self.proc.returncode, 0)

    @unittest.skipUnless(os.name == "posix", "POSIX process groups and signals")
    def test_signal_kills_ignoring_descendant(self):
        descendant = ("import signal,time,pathlib; "
                      "signal.signal(signal.SIGTERM,signal.SIG_IGN); "
                      "print('ready',flush=True); time.sleep(1.5); "
                      "pathlib.Path('escaped').touch(); time.sleep(30)")
        code = ("import subprocess,sys,time; "
                "subprocess.Popen([sys.executable,'-c'," + repr(descendant) + "]); "
                "time.sleep(30)")
        self.request("process_start", id="p", argv=[sys.executable, "-u", "-c", code])
        self.take(lambda r: r.get("event") == "process_output")
        self.proc.send_signal(signal.SIGTERM)
        self.proc.wait(timeout=8)
        self.take(lambda r: r.get("event") == "process_exit")
        self.assertEqual(self.proc.returncode, 128 + signal.SIGTERM)
        time.sleep(1.6)
        self.assertFalse((self.root / "escaped").exists())

    @unittest.skipUnless(os.name == "posix", "POSIX process groups")
    def test_parent_exit_cleans_remaining_group(self):
        descendant = ("import time,pathlib; time.sleep(1.5); "
                      "pathlib.Path('escaped').touch(); time.sleep(30)")
        code = ("import subprocess,sys; "
                "subprocess.Popen([sys.executable,'-c'," + repr(descendant) + "])")
        self.request("process_start", id="p", argv=[sys.executable, "-c", code])
        self.assertEqual(self.take(lambda r: r.get("event") == "process_exit")["code"], 0)
        time.sleep(1.6)
        self.assertFalse((self.root / "escaped").exists())

    @unittest.skipUnless(os.name == "posix", "POSIX PTY")
    def test_tty_raw_noecho_and_restore(self):
        import pty
        import select
        import termios
        master, slave = pty.openpty()
        saved = termios.tcgetattr(slave)
        child = subprocess.Popen([sys.executable, "-B", str(HELPER), str(self.root)],
                                 stdin=slave, stdout=slave, stderr=subprocess.PIPE)
        try:
            deadline = time.monotonic() + 5
            while termios.tcgetattr(slave)[3] & termios.ECHO:
                if time.monotonic() > deadline:
                    self.fail("PTY did not enter noecho mode")
                time.sleep(0.01)
            self.assertFalse(termios.tcgetattr(slave)[3] & termios.ICANON)
            os.write(master, b'{"request_id":2,"op":"list_files"}\n')
            self.assertTrue(select.select([master], [], [], 5)[0])
            self.assertTrue(os.read(master, 8192).startswith(bridge.MARKER.encode()))
            child.send_signal(signal.SIGTERM)
            child.wait(timeout=8)
            self.assertEqual(termios.tcgetattr(slave), saved)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=3)
            child.stderr.close()
            os.close(master)
            os.close(slave)


class EditorTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.project = self.root / "project"
        self.project.mkdir()
        self.api = bridge.Bridge(self.root, lambda event: None)
        self.addCleanup(self.api.close)

    def call(self, op, path=".", **kwargs):
        return self.api.dispatch({"op": op, "project": str(self.project), "path": path, **kwargs})

    def test_env_round_trip_keeps_style_and_checks_hash(self):
        (self.project / ".env").write_bytes(b"\xef\xbb\xbfA=1\r\nB=2\r\n")
        os.chmod(self.project / ".env", 0o640)
        read = self.call("editor_read", ".env")
        self.assertEqual((read["scope"], read["data"], read["eol"], read["bom"]), (2, "A=1\nB=2\n", "crlf", True))
        done = self.call("editor_write", ".env", data="A=1\nB=3\nC=4\n", expected_hash=read["hash"])
        self.assertEqual((self.project / ".env").read_bytes(), b"\xef\xbb\xbfA=1\r\nB=3\r\nC=4\r\n")
        self.assertEqual(done["hash"], self.call("editor_read", ".env")["hash"])
        if os.name == "posix":
            self.assertEqual((self.project / ".env").stat().st_mode & 0o777, 0o640)
        self.assertEqual([p.name for p in self.project.iterdir()], [".env"])

    def test_stale_hash_is_refused_and_file_kept(self):
        (self.project / ".env").write_text("A=1\n")
        read = self.call("editor_read", ".env")
        (self.project / ".env").write_text("A=changed elsewhere\n")
        with self.assertRaisesRegex(ValueError, "read it again"):
            self.call("editor_write", ".env", data="A=2\n", expected_hash=read["hash"])
        self.assertEqual((self.project / ".env").read_text(), "A=changed elsewhere\n")
        for bad in (None, "", "0" * 64):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.call("editor_write", ".env", data="x", expected_hash=bad)

    def test_hash_race_only_one_writer_wins(self):
        (self.project / "f.txt").write_text("0")
        first = self.call("editor_read", "f.txt")["hash"]
        results = []
        def write(value):
            try:
                self.call("editor_write", "f.txt", data=value, expected_hash=first)
                results.append("ok")
            except ValueError:
                results.append("stale")
        threads = [threading.Thread(target=write, args=(str(i),)) for i in range(1, 9)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        self.assertEqual(sorted(results), ["ok"] + ["stale"] * 7)

    def test_create_files_and_folders(self):
        self.call("editor_write", "new/deep/.env.production", data="K=v\n", create=True)
        target = self.project / "new/deep/.env.production"
        self.assertEqual(target.read_bytes(), b"K=v\n")
        if os.name == "posix":
            self.assertEqual(target.stat().st_mode & 0o777, 0o600)
        self.call("editor_write", "prod.env", data="K=v\n", create=True)
        if os.name == "posix":
            self.assertEqual((self.project / "prod.env").stat().st_mode & 0o777, 0o600)
        with self.assertRaisesRegex(ValueError, "already exists"):
            self.call("editor_write", "new/deep/.env.production", data="x", create=True)
        with self.assertRaises(ValueError):
            self.call("editor_write", "missing.txt", data="x")
        self.assertEqual(self.call("editor_mkdir", "a/b/c"), {"scope": 2, "created": True})
        self.assertTrue((self.project / "a/b/c").is_dir())
        self.assertEqual(self.call("editor_mkdir", "a/b/c")["created"], False)
        listing = self.call("editor_list", ".")["files"]
        self.assertEqual([e["name"] for e in listing], ["a", "new", "prod.env"])
        self.assertIn(".env.production", [e["name"] for e in self.call("editor_list", "new/deep")["files"]])

    def test_protected_and_escaping_paths(self):
        (self.project / ".git").mkdir()
        (self.project / ".git/config").write_text("x")
        (self.root / "outside.txt").write_text("outside")
        for path in ("../outside.txt", "a/../../outside.txt", "/etc/passwd", str(self.root / "outside.txt"),
                     ".git/config", ".git", ".ssh/authorized_keys", "x/.ssh/id", "server.pem", "my.KEY",
                     "id_rsa", "id_ed25519.pub", "vault.kdbx", "putty.ppk", "credentials.json", "Secrets.yaml",
                     "a\\b", "bad\0name"):
            for op in ("editor_read", "editor_write", "editor_mkdir"):
                with self.subTest(path=path, op=op), self.assertRaises(ValueError):
                    self.call(op, path, data="x", create=True)
        with self.assertRaises(ValueError):
            self.api.dispatch({"op": "editor_read", "project": str(self.root), "path": "outside.txt/../x"})
        with self.assertRaises(ValueError):
            self.api.dispatch({"op": "editor_read", "project": "../", "path": "outside.txt"})
        self.assertFalse((self.project / ".git/config").read_text() != "x")

    def test_list_hides_protected_names_and_temp_files(self):
        for name in (".git", ".ssh"):
            (self.project / name).mkdir()
        for name in ("a.pem", "id_rsa", "secrets.json", ".henia-0.tmp", ".env", "ok.txt"):
            (self.project / name).write_text("x")
        names = [e["name"] for e in self.call("editor_list", ".")["files"]]
        self.assertEqual(names, [".env", "ok.txt"])

    def test_links_are_refused(self):
        (self.root / "outside.txt").write_text("outside")
        (self.project / "real").mkdir()
        try:
            (self.project / "link.txt").symlink_to(self.root / "outside.txt")
            (self.project / "linkdir").symlink_to(self.root, target_is_directory=True)
            (self.project / "dangling").symlink_to(self.root / "nothing")
        except OSError:
            self.skipTest("symlink creation unavailable")
        for path in ("link.txt", "linkdir/outside.txt", "linkdir/new.txt", "dangling"):
            for op in ("editor_read", "editor_write"):
                with self.subTest(path=path, op=op), self.assertRaises(ValueError):
                    self.call(op, path, data="x", create=True, expected_hash="0" * 64)
        self.assertEqual((self.root / "outside.txt").read_text(), "outside")
        self.assertFalse((self.root / "new.txt").exists())
        self.assertEqual([e["name"] for e in self.call("editor_list", ".")["files"]], ["real"])
        (self.project / "real").rmdir()
        (self.project / "real").symlink_to(self.root, target_is_directory=True)
        with self.assertRaises(ValueError):
            self.api.dispatch({"op": "editor_read", "project": str(self.project / "real"), "path": "outside.txt"})

    @unittest.skipUnless(os.name == "nt", "directory junctions exist only on Windows")
    def test_junctions_are_refused(self):
        import _winapi
        outside = self.root / "outside"
        outside.mkdir()
        (outside / "secret.txt").write_text("outside")
        _winapi.CreateJunction(str(outside), str(self.project / "jdir"))
        (self.project / "real.txt").write_text("ok")
        for path in ("jdir/secret.txt", "jdir/new.txt"):
            for op in ("editor_read", "editor_write"):
                with self.subTest(path=path, op=op), self.assertRaises(ValueError):
                    self.call(op, path, data="x", create=True, expected_hash="0" * 64)
        self.assertFalse((outside / "new.txt").exists())
        self.assertEqual((outside / "secret.txt").read_text(), "outside")
        self.assertEqual([e["name"] for e in self.call("editor_list", ".")["files"]], ["real.txt"])
        with self.assertRaises(ValueError):
            self.api.dispatch({"op": "editor_read", "project": str(self.project / "jdir"), "path": "secret.txt"})

    def test_limits_binary_and_encoding(self):
        big = "x" * (bridge.EDITOR_LIMIT + 1)
        with self.assertRaisesRegex(ValueError, "too large"):
            self.call("editor_write", "big.txt", data=big, create=True)
        (self.project / "big.txt").write_bytes(b"x" * (bridge.EDITOR_LIMIT + 1))
        with self.assertRaisesRegex(ValueError, "too large"):
            self.call("editor_read", "big.txt")
        (self.project / "bin").write_bytes(b"a\0b")
        (self.project / "latin").write_bytes(b"\xff\xfe")
        (self.project / "mixed").write_bytes(b"a\r\nb\n")
        for name in ("bin", "latin"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.call("editor_read", name)
        mixed = self.call("editor_read", "mixed")
        self.assertEqual(mixed["eol"], "mixed")
        with self.assertRaisesRegex(ValueError, "mixed"):
            self.call("editor_write", "mixed", data="x", expected_hash=mixed["hash"])
        with self.assertRaises(ValueError):
            self.call("editor_write", "n.txt", data="a\0b", create=True)
        self.assertFalse((self.project / "n.txt").exists())

    def test_old_scopes_still_hide_env(self):
        (self.project / ".env").write_text("K=v")
        with self.assertRaises(ValueError):
            self.api.dispatch({"op": "read_file", "project": str(self.project), "path": ".env"})
        self.assertEqual(self.api.dispatch({"op": "list_files", "project": str(self.project)})["files"], [])

    def test_errors_do_not_echo_file_contents(self):
        (self.project / ".env").write_text("TOKEN=supersecret\n")
        try:
            self.call("editor_write", ".env", data="TOKEN=newsecret", expected_hash="0" * 64)
        except ValueError as error:
            self.assertNotIn("secret", str(error))


if __name__ == "__main__":
    unittest.main()
