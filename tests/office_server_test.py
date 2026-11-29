"""Authentication, origin checks and real core transport for the browser-only office bridge."""
import importlib.util
import contextlib
import http.client
import io
import json
import os
import signal
from pathlib import Path
import base64
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import Mock, patch
import urllib.error
import urllib.request

SOURCE = Path(__file__).resolve().parents[1] / "crates/henia-core/src"
sys.path.insert(0, str(SOURCE))
spec = importlib.util.spec_from_file_location("office_server", SOURCE / "office_server.py")
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class OfficeServerTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name).resolve()
        self.addCleanup(self.directory.cleanup)
        self.token = module.read_token(self.root, self.root / "token")
        self.runtime = module.Runtime(self.root, self.token, "https://work.example.test")
        self.addCleanup(self.runtime.close)
        self.server = module.Server(("127.0.0.1", 0), self.runtime)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def request(self, operation, token=None, origin="https://work.example.test"):
        headers = {"Content-Type": "application/json", "Origin": origin}
        if token is not None:
            headers["Authorization"] = f"Bearer {token}"
        request = urllib.request.Request(self.url + "/rpc", data=json.dumps(operation).encode(), headers=headers)
        return json.load(urllib.request.urlopen(request, timeout=10))

    def test_rpc_requires_authentication_and_the_configured_origin(self):
        for token, origin in [(None, "https://work.example.test"), ("wrong", "https://work.example.test"), (self.token, "https://attacker.example.test")]:
            connection = http.client.HTTPConnection(*self.server.server_address, timeout=2)
            try:
                # Auth проверяется до RPC body. Не оставлять unread body при close.
                headers = {"Origin": origin, "Content-Length": "0"}
                if token is not None:
                    headers["Authorization"] = "Bearer " + token
                connection.request("POST", "/rpc", headers=headers)
                response = connection.getresponse()
                self.assertEqual(response.status, 403)
                self.assertEqual(json.loads(response.read()), {"error": "Unauthorized"})
            finally:
                connection.close()
        (self.root / "file.txt").write_text("hello")
        self.assertEqual(self.request({"op": "read_file", "path": "file.txt"}, self.token)["result"]["data"], "hello")

    def test_health_discloses_no_token_or_workspace_contents(self):
        value = json.load(urllib.request.urlopen(self.url + "/health"))
        self.assertEqual(value, {"service": "henia-office", "protected": True, "version": 1})
        self.assertNotIn(self.token, json.dumps(value))

    def test_diagnostics_and_info_keep_existing_rpc_authentication(self):
        from types import SimpleNamespace
        with patch.object(module, "core_get", side_effect=AssertionError("unauthorized access")):
            for op in ("diagnostics", "info", "runtime_info"):
                for token, origin in ((None, self.runtime.origin), (self.token, "https://other.example.test")):
                    with self.subTest(op=op, origin=origin):
                        headers = {"Origin": origin, "Authorization": "Bearer " + (token or "")}
                        handler = SimpleNamespace(headers=headers, server=SimpleNamespace(runtime=self.runtime), answer=Mock(), path="/rpc")
                        module.Handler.do_POST(handler)
                        self.assertEqual(handler.answer.call_args.args[0], 403)
                        self.assertTrue(handler.close_connection)
        self.assertEqual(self.request({"op": "info"}, self.token)["result"], {"status": "unavailable"})
        with patch.object(module, "core_get", side_effect=AssertionError("runtime_info must use cache only")):
            self.assertEqual(self.request({"op": "runtime_info"}, self.token)["result"], {"status": "unavailable"})
        self.assertEqual(self.request({"op": "diagnostics"}, self.token)["result"],
                         {"kind": "office", "status": "unavailable", "records": []})

    def test_supervised_server_exits_when_its_core_exits_even_successfully(self):
        from concurrent.futures import ThreadPoolExecutor
        for code in (0, 7):
            with self.subTest(code=code):
                runtime = module.Runtime(self.root, self.token, "https://work.example.test")
                server = module.Server(("127.0.0.1", 0), runtime)
                address = server.server_address
                try:
                    runtime.core = subprocess.Popen([sys.executable, "-c", f"raise SystemExit({code})"], stdout=subprocess.PIPE)
                    self.assertEqual(runtime.core.wait(timeout=5), code)
                    server.monitor_core = True
                    with ThreadPoolExecutor(max_workers=1) as pool:
                        future = pool.submit(server.serve_forever, poll_interval=0.01)
                        try:
                            with self.assertRaisesRegex(RuntimeError, "core exited unexpectedly"):
                                future.result(timeout=5)
                        finally:
                            server.shutdown()
                finally:
                    server.server_close()
                    runtime.close()
                self.assertIsNone(runtime.core)
                with self.assertRaises(OSError):
                    socket.create_connection(address, timeout=1)

    def test_core_monitor_is_disabled_for_rpc_runtime_and_after_normal_stop(self):
        from unittest.mock import Mock
        core = Mock()
        core.poll.return_value = 0
        self.runtime.core = core
        try:
            self.server.service_actions()
            core.poll.assert_not_called()
            core.poll.return_value = None
            self.server.monitor_core = True
            self.server.service_actions()
            self.server.shutdown()
            self.thread.join(timeout=1)
            core.poll.return_value = 0
            self.assertFalse(self.thread.is_alive())
        finally:
            self.runtime.core = None

    def test_cli_propagates_early_core_exit_after_closing_its_listener(self):
        from unittest.mock import patch
        for code in (0, 9):
            with self.subTest(code=code):
                runtime = module.Runtime(self.root, self.token, "https://work.example.test")
                server = module.Server(("127.0.0.1", 0), runtime)
                address = server.server_address
                previous = signal.getsignal(signal.SIGTERM)
                def start_core(request):
                    runtime.core = subprocess.Popen([sys.executable, "-c", f"raise SystemExit({code})"], stdout=subprocess.PIPE)
                    runtime.core.wait(timeout=5)
                args = ["office_server", "--root", str(self.root), "--token-file", str(self.root / "token"), "--origin", runtime.origin, "--core", "test-core", "--data-dir", str(self.root / "data")]
                try:
                    with patch.object(sys, "argv", args), patch.object(module, "Runtime", return_value=runtime), patch.object(module, "Server", return_value=server), patch.object(runtime, "start_core", side_effect=start_core):
                        with self.assertRaisesRegex(RuntimeError, "core exited unexpectedly"):
                            module.main()
                    self.assertIsNone(runtime.core)
                    with self.assertRaises(OSError):
                        socket.create_connection(address, timeout=1)
                finally:
                    signal.signal(signal.SIGTERM, previous)
                    server.server_close()
                    runtime.close()

    def test_interrupted_core_handshake_reaps_the_process_before_reraising(self):
        from unittest.mock import patch
        executable = self.root / ("henia-core.exe" if os.name == "nt" else "henia-core")
        executable.write_bytes(b"test placeholder")
        for owner, method, failure in ((module.queue.Queue, "get", KeyboardInterrupt()), (module.threading.Thread, "start", RuntimeError("No thread available"))):
            with self.subTest(method=method):
                child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
                try:
                    with patch.object(module.subprocess, "Popen", return_value=child), patch.object(owner, method, side_effect=failure):
                        with self.assertRaises(type(failure)):
                            self.runtime.start_core({"executable": str(executable), "data_dir": "data"})
                    self.assertIsNotNone(child.poll(), "Interrupted startup must reap its own process")
                    self.assertTrue(child.stdout.closed)
                finally:
                    if child.poll() is None:
                        child.kill()
                    child.wait(timeout=5)
                    child.stdout.close()

    def test_scoped_office_documents_over_authenticated_rpc(self):
        project = self.root / "projects/mobile"
        (project / "docs").mkdir(parents=True)
        (project / "docs/MOBILE-APP.md").write_text("# Mobile", encoding="utf-8")
        (project / ".env").write_text("private")
        common = {"project": str(project)}
        listed = self.request({**common, "op": "list_files", "path": "."}, self.token)["result"]
        self.assertEqual(listed["scope"], 1)
        self.assertEqual(listed["files"], [{"name": "docs", "is_dir": True}])
        document = self.request({**common, "op": "read_file", "path": "docs/MOBILE-APP.md"}, self.token)["result"]
        self.assertEqual(document, {"scope": 1, "data": "# Mobile"})
        for path in (".env", "../outside", "missing.md"):
            with self.subTest(path=path), self.assertRaises(urllib.error.HTTPError) as error:
                self.request({**common, "op": "read_file", "path": path}, self.token)
            self.assertEqual(error.exception.code, 400)

    def test_token_persists_and_cannot_escape_the_root(self):
        self.assertEqual(module.read_token(self.root, self.root / "token"), self.token)
        with self.assertRaises(ValueError):
            module.read_token(self.root, self.root.parent / "outside-token")
        if os.name != "nt":
            self.assertEqual((self.root / "token").stat().st_mode & 0o777, 0o600)

    def test_files_cannot_escape_the_root_and_core_names_are_checked(self):
        with self.assertRaises(urllib.error.HTTPError) as error:
            self.request({"op": "read_file", "path": "../outside"}, self.token)
        self.assertEqual(error.exception.code, 400)
        (self.root / "other-program").write_text("not a core")
        with self.assertRaises(urllib.error.HTTPError):
            self.request({"op": "start_core", "executable": "other-program", "data_dir": "data"}, self.token)

    def test_websocket_auth_is_not_sent_as_a_public_url_parameter(self):
        self.assertFalse(self.runtime.authenticated({"Origin": self.runtime.origin, "Sec-WebSocket-Protocol": "auth.wrong"}, True))
        self.assertFalse(self.runtime.authenticated({"Sec-WebSocket-Protocol": "auth." + self.token}, True))
        self.assertTrue(self.runtime.authenticated({"Origin": self.runtime.origin, "Sec-WebSocket-Protocol": "henia-office, auth." + self.token}, True))

    def test_owned_tcp_proxy_forwards_trace_and_counts_actual_frame_bytes(self):
        trace = "01234567-89ab-cdef-0123-456789abcdef"
        internal = "I" * 48
        payload = b"\x82\x89MASKnot-json\x00"
        listener = socket.socket()
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        listener.settimeout(2)
        received, failures = [], []
        done, forwarded = threading.Event(), threading.Event()
        def core_fixture():
            try:
                with listener.accept()[0] as peer:
                    peer.settimeout(2)
                    headers = b""
                    while not headers.endswith(b"\r\n\r\n") and len(headers) < 8192:
                        part = peer.recv(1)
                        if not part:
                            raise OSError("fixture early close")
                        headers += part
                    received.append(headers)
                    peer.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
                    data = b""
                    while len(data) < len(payload):
                        part = peer.recv(len(payload) - len(data))
                        if not part:
                            raise OSError("fixture short data")
                        data += part
                    received.append(data)
                    peer.sendall(data)
            except Exception as error:
                failures.append(type(error).__name__)
            finally:
                done.set()
        worker = threading.Thread(target=core_fixture)
        self.runtime.core = Mock()
        self.runtime.core.poll.return_value = None
        self.addCleanup(setattr, self.runtime, "core", None)
        self.runtime.core_address = listener.getsockname()
        self.runtime.core_token = internal
        self.runtime.core_info = {"api": 1, "version": "0.1.28", "diagnostics": True}
        self.runtime.journal = module.ProxyJournal(self.root)
        journal = self.runtime.journal
        original = journal.record
        def record(action, *args, **kwargs):
            original(action, *args, **kwargs)
            if action == "close":
                forwarded.set()
        journal.record = record
        worker.start()
        try:
            with socket.create_connection(self.server.server_address, timeout=2) as client:
                client.sendall((f"GET /core?trace={trace} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nOrigin: {self.runtime.origin}\r\nSec-WebSocket-Protocol: henia-office, auth.{self.token}\r\nSec-WebSocket-Key: fixture\r\n\r\n").encode())
                headers = b""
                while not headers.endswith(b"\r\n\r\n"):
                    part = client.recv(1)
                    self.assertTrue(part)
                    headers += part
                self.assertTrue(headers.startswith(b"HTTP/1.1 101"))
                self.assertNotIn(self.token.encode(), headers)
                self.assertNotIn(internal.encode(), headers)
                client.sendall(payload)
                actual = b""
                while len(actual) < len(payload):
                    part = client.recv(len(payload) - len(actual))
                    self.assertTrue(part)
                    actual += part
                self.assertEqual(actual, payload)
            self.assertTrue(done.wait(2))
            self.assertTrue(forwarded.wait(2))
        finally:
            listener.close()
            worker.join(timeout=3)
            self.assertFalse(worker.is_alive())
            self.assertTrue(journal.close())
        self.assertEqual(failures, [])
        self.assertIn(("trace=" + trace).encode(), received[0])
        self.assertIn(("token=" + internal).encode(), received[0])
        self.assertNotIn(self.token.encode(), received[0])
        records = [json.loads(line) for line in (self.root / "diagnostics/proxy.jsonl").read_text().splitlines()]
        self.assertEqual([(record["action"], record["phase"]) for record in records[:2]],
                         [("request", "begin"), ("auth", "begin")])
        self.assertEqual(records[0]["connection_id"], records[1]["connection_id"])
        self.assertNotEqual(records[0]["connection_id"], trace)
        self.assertTrue(all(record["connection_id"] == trace for record in records[2:]))
        byte_records = [record for record in records if record["action"] == "forward"]
        self.assertEqual(sum(record["tcp_bytes"] for record in byte_records), 2 * len(payload))
        self.assertTrue(all(record["tcp_bytes"] <= module.TCP_WINDOW_BYTES for record in byte_records))
        self.assertTrue(all(record["core_version"] == "0.1.28" for record in byte_records))
        self.assertTrue(all(module.metadata_record(record) for record in records))
        self.assertNotIn(internal, json.dumps(records))
        self.assertNotIn(self.token, json.dumps(records))
        self.assertNotIn("not-json", json.dumps(records))

    def test_owned_tcp_crosses_byte_windows_without_losing_frame_bytes(self):
        with patch.object(module, "TCP_WINDOW_BYTES", 8):
            self.test_owned_tcp_proxy_forwards_trace_and_counts_actual_frame_bytes()

    @unittest.skipUnless(os.environ.get("HENIA_TEST_CORE"), "set HENIA_TEST_CORE to exercise the actual runtime")
    def test_real_core_websocket_round_trip_and_shutdown(self):
        # Use a native executable staged inside this test's root, never the user's data.
        import shutil
        source = Path(os.environ["HENIA_TEST_CORE"])
        executable = self.root / ("henia-core.exe" if os.name == "nt" else "henia-core")
        shutil.copyfile(source, executable)
        import hashlib
        self.assertEqual(hashlib.sha256(source.read_bytes()).digest(), hashlib.sha256(executable.read_bytes()).digest())
        executable.chmod(0o700)
        self.assertTrue(self.request({"op": "start_core", "executable": str(executable), "data_dir": "data"}, self.token)["result"]["running"])
        (self.root / "projects/alpha").mkdir(parents=True)
        status = self.request({"op": "status"}, self.token)["result"]
        self.assertIsInstance(status["engines"], list, "The desktop connection expects an engine list")
        self.assertEqual(status["projects"][0]["path"], str(self.root / "projects/alpha"))
        self.assertTrue(self.request({"op": "set_policy", "policy": {"production_branch": "main", "demo_branch": "demo", "notes": "Bind to 0.0.0.0"}}, self.token)["result"]["saved"])
        rules = (self.root / "data/workspace-rules.txt").read_text(encoding="utf-8")
        self.assertIn("Production branch: main.", rules)
        self.assertIn("Demo branch: demo.", rules)
        self.assertIn("0.0.0.0", rules)
        with self.assertRaises(urllib.error.HTTPError):
            self.request({"op": "set_policy", "policy": {"notes": "x" * 16001}}, self.token)
        self.assertEqual((self.root / "data/workspace-rules.txt").read_text(encoding="utf-8"), rules)
        from concurrent.futures import ThreadPoolExecutor
        with ThreadPoolExecutor(max_workers=4) as pool:
            results = list(pool.map(lambda i: self.request({"op": "set_policy", "policy": {"notes": f"Concurrent policy {i}"}}, self.token), range(4)))
        self.assertTrue(all(result["result"]["saved"] for result in results))
        saved = (self.root / "data/workspace-rules.txt").read_text(encoding="utf-8")
        self.assertIn(saved, [f"Execution environment: remote workspace, not the user's local computer.\nConcurrent policy {i}" for i in range(4)])
        self.assertEqual(list((self.root / "data").glob("workspace-rules.*.tmp")), [])
        with socket.create_connection(self.server.server_address, timeout=10) as client:
            key = base64.b64encode(os.urandom(16)).decode()
            client.sendall((f"GET /core?trace={'a' * 32} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\nOrigin: https://work.example.test\r\nSec-WebSocket-Protocol: henia-office, auth.{self.token}\r\n\r\n").encode())
            headers = b""
            while not headers.endswith(b"\r\n\r\n"):
                chunk = client.recv(1)
                self.assertTrue(chunk)
                headers += chunk
            self.assertTrue(headers.startswith(b"HTTP/1.1 101"))
            self.assertIn(b"Sec-WebSocket-Protocol: henia-office\r\n", headers)
            self.assertNotIn(self.token.encode(), headers)
            def exact(length):
                data = b""
                while len(data) < length:
                    part = client.recv(length - len(data))
                    self.assertTrue(part)
                    data += part
                return data
            def message():
                first, second = exact(2)
                self.assertEqual(first & 0x0f, 1)
                length = second & 0x7f
                if length == 126:
                    length = struct.unpack("!H", exact(2))[0]
                elif length == 127:
                    length = struct.unpack("!Q", exact(8))[0]
                return json.loads(exact(length))
            self.assertEqual(message()["kind"], "hello")
            data = json.dumps({"id": 1, "command": {"type": "ListSessions"}}).encode()
            mask = os.urandom(4)
            client.sendall(bytes([0x81, 0x80 | len(data)]) + mask + bytes(byte ^ mask[i % 4] for i, byte in enumerate(data)))
            response = message()
            self.assertEqual(response["result"]["type"], "Sessions")
            self.assertEqual(response["result"]["sessions"], [])
        child = self.runtime.core
        info = self.request({"op": "runtime_info"}, self.token)["result"]
        self.assertEqual(info["api"], 1)
        self.assertTrue(info["diagnostics"])
        self.assertRegex(info["version"], r"^\d+\.\d+\.\d+$")
        if os.environ.get("HENIA_TEST_CORE_VERSION"):
            self.assertEqual(info["version"], os.environ["HENIA_TEST_CORE_VERSION"])
        deadline = time.monotonic() + 3
        while True:
            exported = self.request({"op": "diagnostics"}, self.token)["result"]
            if any(record.get("area") == "wire" and record.get("action") == "handler" and record.get("phase") == "end"
                   and record.get("connection_id") == "a" * 32 and record.get("request_id") == 1 for record in exported.get("records", [])) or time.monotonic() >= deadline:
                break
            time.sleep(.1)
        self.assertEqual(exported["kind"], "office")
        self.assertEqual(exported["status"], "ready")
        self.assertTrue(exported["records"])
        self.assertTrue(all(module.metadata_record(record) for record in exported["records"]))
        wire = [record for record in exported["records"] if record["area"] == "wire"]
        if os.environ.get("HENIA_TEST_METADATA_ARTIFACT"):
            fields = {"action", "phase", "name", "connection_id", "request_id", "ordinal", "ts_ms", "bytes", "code", "dropped"}
            Path(os.environ["HENIA_TEST_METADATA_ARTIFACT"]).write_text(json.dumps({
                "status": exported["status"], "count": len(exported["records"]),
                "binary_sha256": hashlib.sha256(source.read_bytes()).hexdigest(),
                "binary_mtime_ns": source.stat().st_mtime_ns,
                "wire": [{key: value for key, value in record.items() if key in fields} for record in wire],
            }, indent=2))
        self.assertTrue(any(record["action"] == "receive" and record.get("name") == "ListSessions"
                            and record.get("connection_id") == "a" * 32 and record.get("request_id") == 1 for record in wire))
        self.assertTrue(any(record["action"] == "handler" and record["phase"] == "end"
                            and record.get("connection_id") == "a" * 32 and record.get("request_id") == 1 for record in wire))
        text = json.dumps(exported)
        for forbidden in (self.token, str(self.root), "Concurrent policy", "Authorization", "Bearer"):
            self.assertNotIn(forbidden, text)
        self.runtime.close()
        self.assertIsNotNone(child.poll())


class CoreMetadataTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="henia-proxy-metadata-")
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name).resolve()
        self.runtime = module.Runtime(self.root, "T" * 48, "https://work.example.test")
        self.addCleanup(self.runtime.close)
        self.addCleanup(setattr, self.runtime, "core", None)

    def connection(self, raw=b'{}', status=200, size=None):
        response = Mock(status=status)
        response.getheader.return_value = str(len(raw)) if size is None else size
        response.read.return_value = raw
        connection = Mock(sock=None)
        connection.getresponse.return_value = response
        return connection, response

    def test_runtime_info_is_cached_only_and_preserves_honest_unknown_status(self):
        for cached in ({"api": 1, "version": "0.1.28", "diagnostics": True},
                       {"status": "unsupported"}, {"status": "unavailable"}):
            with self.subTest(cached=cached):
                self.runtime.core_info = dict(cached)
                with patch.object(module, "core_get", side_effect=AssertionError("no network")):
                    result = self.runtime.dispatch({"op": "runtime_info"})
                self.assertEqual(result, cached)
                self.assertIsNot(result, self.runtime.core_info)
                if "status" in cached:
                    self.assertNotIn("version", result)
                    self.assertNotIn("core_version", result)

    def test_semver_segments_follow_strict_parent_contract(self):
        for value in ("0.1.28", "1.2.3-rc.1+build.01", "0.0.0+git.00", "999999.0.1"):
            self.assertTrue(module.version(value), value)
        for value in ("1.2.3-..", "1.2.3-01", "1.2.3+a+b", "1.2.3-", "1.2.3+", "1.2.3-a..b", "01.2.3", "1.2.3-rc-", "1.2.3-alpha.01+build"):
            self.assertFalse(module.version(value), value)

    def test_direct_httplib_bearer_fixed_path_and_no_redirect_or_proxy(self):
        connection, response = self.connection(b'{"api":1}')
        with patch.object(module.http.client, "HTTPConnection", return_value=connection) as constructor, patch("urllib.request.urlopen", side_effect=AssertionError("must not use proxy/redirect opener")):
            self.assertEqual(module.core_get(("127.0.0.1", 1234), "T" * 48, "/runtime-info"), (200, {"api": 1}))
        self.assertEqual(constructor.call_args.args, ("127.0.0.1", 1234))
        connection.request.assert_called_once_with("GET", "/runtime-info", headers={"Authorization": "Bearer " + "T" * 48, "Connection": "close"})
        response.read.assert_called_once_with(module.DIAGNOSTICS_LIMIT + 1)
        connection.close.assert_called()

    def test_nonloopback_target_arbitrary_path_and_header_injection_never_connect(self):
        with patch.object(module.http.client, "HTTPConnection", side_effect=AssertionError("must reject before connect")):
            for address, token, path in ((("localhost", 1234), "T" * 48, "/diagnostics"), (("10.0.0.1", 1234), "T" * 48, "/runtime-info"),
                    (("127.0.0.1", True), "T" * 48, "/diagnostics"), (("127.0.0.1", 1234), "T\r\n" * 20, "/diagnostics"),
                    (("127.0.0.1", 1234), "T" * 48, "/ws?token=private")):
                with self.subTest(address=address, path=path):
                    self.assertEqual(module.core_get(address, token, path), (None, None))

    def test_legacy_auth_redirect_malformed_duplicate_and_oversize_responses(self):
        for raw, status, expected in ((b'{}', 404, (404, None)), (b'{}', 401, (None, None)), (b'{}', 302, (None, None)),
                                     (b'not-json', 200, (None, None)), (b'{"api":1,"api":2}', 200, (None, None)),
                                     (b'x' * (module.DIAGNOSTICS_LIMIT + 1), 200, (None, None))):
            with self.subTest(status=status, length=len(raw)):
                connection, _ = self.connection(raw, status)
                with patch.object(module.http.client, "HTTPConnection", return_value=connection):
                    self.assertEqual(module.core_get(("127.0.0.1", 1234), "T" * 48, "/diagnostics"), expected)
        connection, response = self.connection(size=str(module.DIAGNOSTICS_LIMIT + 1))
        with patch.object(module.http.client, "HTTPConnection", return_value=connection):
            self.assertEqual(module.core_get(("127.0.0.1", 1234), "T" * 48, "/diagnostics"), (None, None))
        response.read.assert_not_called()
        connection, response = self.connection(b"x" * (module.DIAGNOSTICS_LIMIT + 1))
        response.getheader.return_value = None
        with patch.object(module.http.client, "HTTPConnection", return_value=connection):
            self.assertEqual(module.core_get(("127.0.0.1", 1234), "T" * 48, "/diagnostics"), (None, None))
        response.read.assert_called_once_with(module.DIAGNOSTICS_LIMIT + 1)

    def test_slow_drip_headers_obey_one_deadline_and_owned_connection_is_closed(self):
        release, finished = threading.Event(), threading.Event()
        class Slow(module.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass
            def do_GET(self):
                try:
                    self.wfile.write(b"HTTP/1.1 200 OK\r\nX-Slow: ")
                    self.wfile.flush()
                    while not release.wait(.01):
                        self.wfile.write(b"x")
                        self.wfile.flush()
                except OSError:
                    pass
                finally:
                    finished.set()
        server = module.ThreadingHTTPServer(("127.0.0.1", 0), Slow)
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": .01})
        thread.start()
        try:
            start = time.monotonic()
            self.assertEqual(module.core_get(server.server_address, "T" * 48, "/runtime-info", timeout=.15), (None, None))
            self.assertLess(time.monotonic() - start, 1)
            self.assertTrue(finished.wait(1))
        finally:
            release.set()
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)
        self.assertFalse(thread.is_alive())

    def test_slow_body_obeys_same_deadline_without_response_content_logging(self):
        release, finished = threading.Event(), threading.Event()
        class SlowBody(module.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass
            def do_GET(self):
                try:
                    self.send_response(200)
                    self.send_header("Content-Length", "10000")
                    self.end_headers()
                    while not release.wait(.01):
                        self.wfile.write(b"x")
                        self.wfile.flush()
                except OSError:
                    pass
                finally:
                    finished.set()
        server = module.ThreadingHTTPServer(("127.0.0.1", 0), SlowBody)
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": .01})
        thread.start()
        try:
            start = time.monotonic()
            self.assertEqual(module.core_get(server.server_address, "T" * 48, "/diagnostics", timeout=.15), (None, None))
            self.assertLess(time.monotonic() - start, 1)
            self.assertTrue(finished.wait(1))
        finally:
            release.set()
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)
        self.assertFalse(thread.is_alive())

    def test_expired_budget_cannot_return_late_json_success(self):
        connection, _ = self.connection(b'{}')
        def slow_parse(*args, **kwargs):
            time.sleep(.1)
            return {}
        with patch.object(module.http.client, "HTTPConnection", return_value=connection), patch.object(module.json, "loads", slow_parse):
            self.assertEqual(module.core_get(("127.0.0.1", 1234), "T" * 48, "/runtime-info", timeout=.05), (None, None))

    def test_info_after_mock_core_handshake_is_real_or_explicitly_unsupported(self):
        executable = self.root / "henia-core"
        executable.write_bytes(b"fixture never executed")
        for info in ((200, {"api": 1, "version": "0.1.28", "diagnostics": True}), (404, None),
                     (200, {"api": True, "version": "0.1.28", "diagnostics": True}),
                     (200, {"api": 1, "version": "arbitrary private message", "diagnostics": True})):
            with self.subTest(info=info):
                child = Mock()
                child.poll.return_value = None
                child.stdout = io.BytesIO(json.dumps({"port": 1234, "token": "T" * 48}).encode() + b"\n")
                self.runtime.core = None
                with patch.object(module.subprocess, "Popen", return_value=child), patch.object(module, "core_get", return_value=info) as get:
                    self.assertEqual(self.runtime.start_core({"executable": str(executable), "data_dir": "data"}), {"running": True})
                get.assert_called_once_with(("127.0.0.1", 1234), "T" * 48, "/runtime-info")
                expected = info[1] if info[0] == 200 and info[1].get("api") == 1 and type(info[1]["api"]) is int and module.version(info[1]["version"]) else {"status": "unsupported" if info[0] == 404 else "unavailable"}
                self.assertEqual(self.runtime.dispatch({"op": "info"}), expected)
                self.assertFalse(child.send_signal.called)
                self.assertFalse(child.kill.called)
                self.runtime.journal.close()

    def test_diagnostics_fixed_endpoint_and_strict_revalidation(self):
        self.runtime.core = Mock()
        self.runtime.core.poll.return_value = None
        self.runtime.core_address = ("127.0.0.1", 1234)
        self.runtime.core_token = "T" * 48
        self.runtime.core_info = {"api": 1, "version": "0.1.28", "diagnostics": True}
        record = {"schema": 1, "ts_ms": 1, "pid": 123, "ordinal": 1, "core_version": "0.1.28", "area": "wire", "action": "handler", "phase": "end", "connection_id": "a" * 32, "request_id": 7, "elapsed_ms": 5, "code": "ok"}
        valid = {"kind": "office", "status": "ready", "version": "0.1.28", "records": [record]}
        with patch.object(module, "core_get", return_value=(200, valid)) as get:
            self.assertEqual(self.runtime.dispatch({"op": "diagnostics", "path": "/arbitrary-secret"}), valid)
        get.assert_called_once_with(("127.0.0.1", 1234), "T" * 48, "/diagnostics")
        invalid = [dict(valid, secret="private"), dict(valid, version="https://private"), dict(valid, status="unavailable"),
                   dict(valid, records=[dict(record, payload="private prompt")]), dict(valid, records=[dict(record, request_id=True)]),
                   dict(valid, records=[dict(record, connection_id="private-url")]), dict(valid, records=[dict(record, code="raw exception")]),
                   dict(valid, records=[dict(record, ui={"area": "ui", "action": "click", "phase": "state", "label": "private"})])]
        for value in invalid:
            with self.subTest(value=value), patch.object(module, "core_get", return_value=(200, value)):
                self.assertEqual(self.runtime.dispatch({"op": "diagnostics"}), {"kind": "office", "status": "unavailable", "records": []})

    def test_websocket_trace_rejects_unknown_duplicate_empty_and_nonloopback(self):
        from types import SimpleNamespace
        self.runtime.core = Mock()
        self.runtime.core.poll.return_value = None
        self.runtime.core_address = ("10.0.0.1", 1234)
        headers = {"Upgrade": "websocket", "Origin": self.runtime.origin, "Sec-WebSocket-Protocol": "henia-office, auth." + self.runtime.token}
        for query, status in (("?trace=", 400), ("?token=private", 400), ("?trace=" + "a" * 32 + "&trace=" + "a" * 32, 400),
                              ("?trace=not-an-id", 400), ("?trace=" + "a" * 32, 503), ("", 503)):
            handler = SimpleNamespace(path="/core" + query, headers=headers, server=SimpleNamespace(runtime=self.runtime), answer=Mock())
            with patch.object(module.socket, "create_connection", side_effect=AssertionError("nonloopback forbidden")):
                module.Handler.do_GET(handler)
            self.assertEqual(handler.answer.call_args.args[0], status)

    def test_static_schema_matches_core_proxy_ui_and_rejects_arbitrary_lexical_names(self):
        record = {"schema": 1, "ts_ms": 1, "pid": 123, "ordinal": 1, "core_version": "0.1.28",
                  "area": "core", "action": "command", "phase": "begin", "name": "GetSession"}
        self.assertTrue(module.metadata_record(record))
        for name in ("GetSpaceRuntimeUpdate", "CheckSpaceRuntimeUpdate", "SpaceRuntimeUpdateChanged"):
            self.assertTrue(module.metadata_record(dict(record, name=name)))
        for bad in (dict(record, name="PrivatePrompt"), dict(record, ordinal=9007199254740992), dict(record, schema=True)):
            self.assertFalse(module.metadata_record(bad))
        proxy = {key: value for key, value in record.items() if key not in ("name", "core_version")}
        proxy.update(area="proxy", action="forward", tcp_bytes=65536)
        self.assertTrue(module.metadata_record(proxy), "legacy proxy version must stay unknown")
        self.assertFalse(module.metadata_record(dict(proxy, area="core", action="command")))
        startup = dict(record, area="startup", action="database")
        self.assertTrue(module.metadata_record(startup))
        self.assertFalse(module.metadata_record(dict(record, area="ui", action="entry")))
        ui = {"area": "ui", "action": "connect", "phase": "begin", "scope": "office", "connection_id": "a" * 32}
        self.assertFalse(module.metadata_record(dict(record, area="ui", action="entry", ui=ui)))
        ui["connection_id"] = "01234567-89ab-cdef-0123-456789abcdef"
        self.assertTrue(module.metadata_record(dict(record, area="ui", action="entry", ui=ui)))

    def test_office_update_root_metadata_extension_does_not_expand_ui_schema(self):
        record = {"schema": 1, "ts_ms": 1, "pid": 123, "ordinal": 1, "core_version": "0.1.28",
                  "area": "office_update", "action": "deferred", "phase": "state", "op_id": 17}
        for action in ("idle", "checking", "current", "staged", "deferred", "updated", "unsupported", "error"):
            self.assertTrue(module.metadata_record(dict(record, action=action)))
        for code in ("cleanup_required", "release_unavailable", "signature", "network", "config_missing", "legacy_running", "busy", "ambiguous", "download", "compatibility", "readiness", "identity", "cancelled"):
            self.assertTrue(module.metadata_record(dict(record, code=code)))
        self.assertFalse(module.metadata_record(dict(record, action="running")))
        self.assertFalse(module.metadata_record(dict(record, code="raw private error")))
        self.assertFalse(module.metadata_record(dict(record, payload="private prompt")))
        ui = {"area": "office", "action": "stage", "phase": "state", "scope": "office", "space_id": "a" * 32}
        root = dict(record, area="ui", action="entry", ui=ui)
        self.assertTrue(module.metadata_record(root))
        self.assertFalse(module.metadata_record(dict(root, ui=dict(ui, action="checking"))))
        self.assertFalse(module.metadata_record(dict(root, ui=dict(ui, code="cleanup_required"))))
        self.assertFalse(module.metadata_record(dict(root, ui=dict(ui, operation="office_update"))))

    def test_static_schema_equals_whole_current_repository_asset(self):
        asset = SOURCE.parents[2] / "diagnostics/schema.json"
        if not asset.exists():
            explicit = os.environ.get("HENIA_TEST_DIAGNOSTIC_SCHEMA")
            self.assertTrue(explicit, "isolated copy needs explicit current schema fixture")
            asset = Path(explicit)
        self.assertEqual(module.DIAGNOSTIC_SCHEMA, json.loads(asset.read_text(encoding="utf8")))

    def test_forward_byte_windows_cross_actual_256mib_boundary_exactly(self):
        records = []
        def record(action, phase, **values):
            records.append({"action": action, "phase": phase, **values})
        limit = module.DIAGNOSTIC_SCHEMA["record_numbers"]["tcp_bytes"][1]
        self.assertEqual(module.TCP_WINDOW_BYTES, limit)
        pending = module.add_forward_bytes(record, limit - 2, 65536)
        record("forward", "end", tcp_bytes=pending)
        self.assertEqual(records[0]["tcp_bytes"], limit)
        self.assertEqual(pending, 65534)
        self.assertEqual(sum(item["tcp_bytes"] for item in records), limit - 2 + 65536)
        self.assertTrue(all(0 <= item["tcp_bytes"] <= limit for item in records))


class ProxyJournalTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="henia-proxy-journal-")
        self.addCleanup(self.directory.cleanup)
        self.data = Path(self.directory.name).resolve()

    def journal(self):
        journal = module.ProxyJournal(self.data)
        self.addCleanup(journal.close)
        self.assertFalse(journal.failed.is_set())
        return journal

    def lines(self):
        return [json.loads(line) for path in (self.data / "diagnostics").glob("proxy*.jsonl") for line in path.read_text().splitlines()]

    def test_fixed_schema_privacy_version_and_writer_ordinal(self):
        journal = self.journal()
        journal.record("connect", "begin", "a" * 32)
        journal.record("forward", "end", "a" * 32, code="ok", tcp_bytes=42, elapsed_ms=5, core_version="0.1.28")
        journal.record("private message", "state")
        journal.record("close", "state", "https://private.example/token")
        journal.record("close", "state", code="Authorization Bearer private")
        self.assertTrue(journal.close())
        records = self.lines()
        self.assertEqual(len(records), 2)
        self.assertNotIn("core_version", records[0])
        self.assertEqual(records[1]["core_version"], "0.1.28")
        self.assertEqual([record["ordinal"] for record in records], [1, 2])
        text = json.dumps(records)
        for private in ("private", "Bearer", "token", "Authorization", "http", "payload", "stderr"):
            self.assertNotIn(private, text)
        self.assertEqual(records[1]["tcp_bytes"], 42)
        self.assertTrue(all(module.metadata_record(record) for record in records))

    def test_rotation_is_four_bounded_files_with_private_records(self):
        journal = self.journal()
        journal.LIMIT = 700
        for _ in range(60):
            journal.record("forward", "end", "a" * 32, tcp_bytes=123)
        self.assertTrue(journal.close())
        paths = list((self.data / "diagnostics").glob("proxy*.jsonl"))
        self.assertEqual(len(paths), 4)
        self.assertTrue(all(path.stat().st_size <= 700 for path in paths))
        self.assertTrue(all(len(json.dumps(record).encode()) <= 1024 for record in self.lines()))

    def test_tcp_record_guard_uses_shared_byte_limit_not_maxsafe(self):
        journal = self.journal()
        limit = module.DIAGNOSTIC_SCHEMA["record_numbers"]["tcp_bytes"][1]
        journal.record("forward", "end", "a" * 32, tcp_bytes=limit + 1)
        journal.record("forward", "end", "a" * 32, tcp_bytes=limit)
        self.assertTrue(journal.close())
        records = self.lines()
        self.assertEqual(len(records), 1)
        self.assertEqual(records[0]["tcp_bytes"], limit)
        self.assertTrue(module.metadata_record(records[0]))

    def test_slow_disk_does_not_hold_producers_or_core_and_shutdown_is_bounded(self):
        journal = self.journal()
        entered, release = threading.Event(), threading.Event()
        original = journal._line
        def slow(record):
            entered.set()
            release.wait(3)
            original(record)
        journal._line = slow
        try:
            journal.record("connect", "begin")
            self.assertTrue(entered.wait(1))
            start = time.monotonic()
            for _ in range(600):
                journal.record("forward", "end", tcp_bytes=1)
            self.assertLess(time.monotonic() - start, 1)
            self.assertGreater(journal.dropped, 0)
            self.assertFalse(journal.close(.01))
        finally:
            release.set()
            self.assertTrue(journal.close(2))
        self.assertTrue(any(record.get("dropped", 0) > 0 for record in self.lines()))
        self.assertTrue(all(module.metadata_record(record) for record in self.lines()))

    def test_hardlinked_log_is_disabled_without_writing_other_file(self):
        folder = self.data / "diagnostics"
        folder.mkdir(mode=0o700)
        outside = self.data / "unrelated"
        outside.write_bytes(b"preserve")
        outside.chmod(0o600)
        try:
            os.link(outside, folder / "proxy.jsonl")
        except OSError:
            self.skipTest("host does not support fixture hardlink")
        journal = module.ProxyJournal(self.data)
        self.addCleanup(journal.close)
        self.assertTrue(journal.failed.is_set())
        journal.record("connect", "begin")
        self.assertGreater(journal.dropped, 0)
        self.assertEqual(outside.read_bytes(), b"preserve")

    def test_io_and_worker_start_failure_are_nonfatal_and_close_is_safe(self):
        for owner, name in ((module.os, "open"), (module.threading.Thread, "start")):
            with self.subTest(name=name), patch.object(owner, name, side_effect=OSError("fixture-private-path")):
                journal = module.ProxyJournal(self.data)
            self.assertTrue(journal.failed.is_set())
            journal.record("connect", "begin")
            self.assertEqual(journal.dropped, 1)
            self.assertTrue(journal.close())

    @unittest.skipUnless(os.name == "posix", "POSIX modes/owner/symlink guards require Linux")
    def test_symlink_directory_log_and_unsafe_modes_are_rejected(self):
        folder = self.data / "diagnostics"
        other = self.data / "other"
        other.mkdir(mode=0o700)
        folder.symlink_to(other, target_is_directory=True)
        journal = module.ProxyJournal(self.data)
        self.assertTrue(journal.failed.is_set())
        journal.close()
        folder.unlink()
        folder.mkdir(mode=0o700)
        unrelated = self.data / "untouched"
        unrelated.write_bytes(b"preserve")
        (folder / "proxy.2.jsonl").symlink_to(unrelated)
        journal = module.ProxyJournal(self.data)
        self.assertTrue(journal.failed.is_set())
        journal.close()
        self.assertEqual(unrelated.read_bytes(), b"preserve")
        (folder / "proxy.2.jsonl").unlink()
        folder.chmod(0o755)
        journal = module.ProxyJournal(self.data)
        self.assertTrue(journal.failed.is_set())
        journal.close()


if __name__ == "__main__":
    unittest.main()
