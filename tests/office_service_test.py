import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

SOURCE = Path(__file__).resolve().parents[1] / "crates/henia-core/src/space_service.py"
spec = importlib.util.spec_from_file_location("space_service", SOURCE)
service = importlib.util.module_from_spec(spec)
spec.loader.exec_module(service)
ORIGIN = "https://work.example.test"


class Child:
    pid = 43210
    exit_code = None
    reaped = False

    def poll(self):
        return self.exit_code

    def wait(self):
        self.reaped = True
        return self.exit_code


class FakeHost(service.Host):
    """Lifecycle simulation; does not claim Windows enforces POSIX mode/owner/flock."""
    def __init__(self):
        self.mutex = threading.Lock()
        self.now = 0
        self.pids = set()
        self.used = False
        self.ready = False
        self.ready_after_spawn = True
        self.spawns = []
        self.child = Child()
        self.spawn_error = False
        self.after_lock = None

    def check_owner(self, info, private=False, executable=False):
        if os.name == "posix":
            super().check_owner(info, private, executable)

    def check_directory(self, path, owned=False, ancestor=False):
        if os.name == "posix":
            super().check_directory(path, owned, ancestor)

    @contextlib.contextmanager
    def lock(self, fd):
        with self.mutex:
            if self.after_lock:
                self.after_lock()
            yield

    def clock(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds

    def alive(self, pid):
        return pid in self.pids

    def port_used(self, cfg):
        return self.used

    def healthy(self, cfg, timeout):
        return self.ready

    def spawn(self, cfg, log):
        if self.spawn_error:
            raise OSError("private error details must not escape")
        self.spawns.append(dict(cfg))
        self.pids.add(self.child.pid)
        self.used = True
        self.ready = self.ready_after_spawn
        return self.child


class ServiceTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="henia-office-service-test-")
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name).resolve()
        self.host = FakeHost()
        for name in ("office_server.py", "office_bridge.py", "henia-core", "python", "connection-key"):
            path = self.base / name
            path.write_bytes(b"fixture, never executed; token contents must never be read")
            path.chmod(0o700 if name == "python" else 0o600)
        (self.base / "data").mkdir()
        self.cfg = {"schema": 1, "root": str(self.base), "python": str(self.base / "python"),
            "server": str(self.base / "office_server.py"), "bridge": str(self.base / "office_bridge.py"),
            "core": str(self.base / "henia-core"), "data_dir": str(self.base / "data"),
            "token_file": str(self.base / "connection-key"), "origin": ORIGIN,
            "bind": "0.0.0.0", "port": 41871,
            "sha256": {k: hashlib.sha256((self.base / name).read_bytes()).hexdigest()
                       for k, name in (("server", "office_server.py"), ("bridge", "office_bridge.py"), ("core", "henia-core"))}}
        self.write_config()

    def write_config(self):
        path = self.base / "service.json"
        path.write_text(json.dumps(self.cfg), encoding="utf8")
        path.chmod(0o600)

    def pid(self, value=43210):
        path = self.base / "service.pid"
        path.write_text(str(value))
        path.chmod(0o600)

    def ensure(self, **kwargs):
        return service.bootstrap(self.base, ORIGIN, host=self.host, **kwargs)

    def test_missing_descriptor_does_not_install_or_spawn(self):
        (self.base / "service.json").unlink()
        before = set(self.base.iterdir())
        self.assertEqual(self.ensure(), {"state": "error", "error": "config_missing"})
        self.assertEqual(set(self.base.iterdir()), before)
        self.assertFalse(self.host.spawns)

    def test_update_journal_without_trusted_helper_blocks_before_config_read(self):
        (self.base / ".office-update-journal.json").write_bytes(b"fixture journal")
        with patch.object(service, "load_config", side_effect=AssertionError("must recover before config")):
            self.assertEqual(self.ensure(), {"state": "error", "error": "update_recovery_unavailable"})
        self.assertFalse(self.host.spawns)

    def test_journal_created_before_service_lock_prevents_mixed_tuple_start(self):
        self.host.after_lock = lambda: (self.base / ".office-update-journal.json").write_bytes(b"fixture journal")
        self.assertEqual(self.ensure(), {"state": "error", "error": "update_recovery_required"})
        self.assertFalse(self.host.spawns)

    def test_another_private_key_path_is_not_the_pairing_key(self):
        alternate = self.base / "alternate-key"
        alternate.write_bytes(b"fixture alternate key")
        alternate.chmod(0o600)
        self.cfg["token_file"] = str(alternate)
        self.write_config()
        self.assertEqual(self.ensure(), {"state": "error", "error": "installed_path_mismatch"})
        self.assertFalse(self.host.spawns)

    def test_missing_key_or_data_never_invokes_server_or_creates_them(self):
        for name, error in (("connection-key", "service_io"), ("data", "invalid_directory")):
            with self.subTest(name=name):
                path = self.base / name
                if path.is_dir():
                    path.rmdir()
                else:
                    path.unlink()
                self.assertEqual(self.ensure(), {"state": "error", "error": error})
                self.assertFalse(path.exists())
                self.assertFalse(self.host.spawns)
                self.assertFalse((self.base / "service.lock").exists())
                if name == "connection-key":
                    path.write_bytes(b"fixture")
                    path.chmod(0o600)

    def test_invalid_schema_origin_port_hash_and_canonical_path(self):
        cases = [("schema", 2, "invalid_config"), ("schema", True, "invalid_config"),
                 ("origin", "https://foreign.invalid", "origin_mismatch"),
                 ("port", 41872, "port_mismatch"), ("bind", "localhost", "invalid_bind"),
                 ("core", str(self.base / "data" / ".." / "henia-core"), "invalid_path"),
                 ("sha256", {"core": "x"}, "invalid_hash")]
        original = dict(self.cfg)
        for key, value, error in cases:
            with self.subTest(key=key, value=value):
                self.cfg = {**original, key: value}
                self.write_config()
                self.assertEqual(self.ensure(), {"state": "error", "error": error})
                self.assertFalse(self.host.spawns)

    def test_root_must_contain_base_and_data_and_token_cannot_escape(self):
        with tempfile.TemporaryDirectory(prefix="henia-office-service-test-") as outside:
            outside = Path(outside).resolve()
            original = dict(self.cfg)
            cases = [("root", str(self.base / "data"), "path_outside_root"),
                     ("data_dir", str(outside), "path_outside_root"),
                     ("data_dir", str(self.base), "path_outside_root"),
                     ("token_file", str(outside / "connection-key"), "token_outside_base")]
            for key, value, error in cases:
                with self.subTest(key=key, value=value):
                    self.cfg = {**original, key: value}
                    self.write_config()
                    self.assertEqual(self.ensure()["error"], error)
                    self.assertFalse(self.host.spawns)
                    self.assertFalse((self.base / "service.lock").exists())

    def test_installed_files_must_have_exact_names_and_base(self):
        original = dict(self.cfg)
        for name in ("server", "bridge", "core"):
            with self.subTest(name=name):
                self.cfg = {**original, name: str(self.base / "python")}
                self.write_config()
                self.assertEqual(self.ensure()["error"], "installed_path_mismatch")
                self.assertFalse(self.host.spawns)
        with tempfile.TemporaryDirectory(prefix="henia-office-service-test-") as outside:
            self.cfg = {**original, "server": str(Path(outside).resolve() / "office_server.py")}
            self.write_config()
            self.assertEqual(self.ensure()["error"], "installed_path_mismatch")

    def test_root_data_and_cache_ancestors_are_checked(self):
        checked = []
        def directory(path, owned=False, ancestor=False):
            checked.append((path, owned, ancestor))
            if path == self.base / "data":
                raise service.ServiceError("unsafe_owner")
        with patch.object(self.host, "check_directory", side_effect=directory):
            self.assertEqual(self.ensure()["error"], "unsafe_owner")
        self.assertIn((self.base, True, False), checked)
        self.assertIn((self.base.parent, False, True), checked)
        self.assertIn((self.base / "data", True, False), checked)
        self.assertFalse(self.host.spawns)

    def test_malformed_descriptor_and_wrong_file_type(self):
        (self.base / "service.json").write_text("not json")
        self.assertEqual(self.ensure()["error"], "invalid_config")
        self.write_config()
        self.cfg["data_dir"] = self.cfg["core"]
        self.write_config()
        self.assertEqual(self.ensure()["error"], "invalid_directory")

    def test_hash_mismatch_and_under_lock_recheck(self):
        (self.base / "henia-core").write_bytes(b"changed")
        self.assertEqual(self.ensure()["error"], "hash_mismatch")
        self.assertFalse((self.base / "service.lock").exists())

    def test_hash_changed_after_initial_validation_does_not_spawn(self):
        self.host.after_lock = lambda: (self.base / "henia-core").write_bytes(b"changed under lock")
        self.assertEqual(self.ensure()["error"], "hash_mismatch")
        self.assertFalse(self.host.spawns)

    def test_descriptor_changed_under_lock_does_not_spawn(self):
        def change():
            self.cfg["bind"] = "127.0.0.1"
            self.write_config()
        self.host.after_lock = change
        self.assertEqual(self.ensure()["error"], "config_changed")
        self.assertFalse(self.host.spawns)

    def test_final_hash_recheck_after_port_probe(self):
        def port_probe(cfg):
            (self.base / "henia-core").write_bytes(b"changed during port check")
            return False
        self.host.port_used = port_probe
        self.assertEqual(self.ensure()["error"], "hash_mismatch")
        self.assertFalse(self.host.spawns)

    def test_token_is_metadata_only_and_existing_healthy_service_is_untouched(self):
        self.pid()
        self.host.pids.add(43210)
        self.host.used = self.host.ready = True
        real_open = os.open
        real_builtin_open = open
        token = self.cfg["token_file"]
        def guarded_open(path, *args, **kwargs):
            self.assertNotEqual(str(path), token)
            return real_open(path, *args, **kwargs)
        def guarded_builtin(path, *args, **kwargs):
            self.assertNotEqual(str(path), token)
            return real_builtin_open(path, *args, **kwargs)
        with patch.object(service.os, "open", side_effect=guarded_open), patch("builtins.open", side_effect=guarded_builtin):
            self.assertEqual(self.ensure(), {"state": "running"})
        self.assertFalse(self.host.spawns)

    def test_foreign_listener_and_live_unready_pid_never_spawn(self):
        self.host.used = True
        self.host.ready = True
        self.assertEqual(self.ensure()["error"], "listener_ambiguous")
        self.pid()
        self.host.pids.add(43210)
        self.host.ready = False
        self.assertEqual(self.ensure()["error"], "listener_ambiguous")
        self.host.used = False
        self.assertEqual(self.ensure(), {"state": "starting"})
        self.assertFalse(self.host.spawns)

    def test_absent_service_starts_once_and_saves_pid(self):
        self.assertEqual(self.ensure(), {"state": "started"})
        self.assertEqual((self.base / "service.pid").read_text(), "43210\n")
        self.assertEqual(self.ensure(), {"state": "running"})
        self.assertEqual(len(self.host.spawns), 1)

    def test_concurrent_attempts_admit_only_one_spawn(self):
        barrier = threading.Barrier(3)
        results = []
        def attempt():
            barrier.wait(timeout=2)
            results.append(self.ensure())
        threads = [threading.Thread(target=attempt) for _ in range(2)]
        for thread in threads:
            thread.start()
        try:
            barrier.wait(timeout=2)
        finally:
            for thread in threads:
                thread.join(timeout=3)
        self.assertTrue(all(not t.is_alive() for t in threads))
        self.assertCountEqual(results, [{"state": "started"}, {"state": "running"}])
        self.assertEqual(len(self.host.spawns), 1)

    def test_spawn_failure_is_bounded_and_releases_lock(self):
        self.host.spawn_error = True
        self.assertEqual(self.ensure(), {"state": "error", "error": "spawn_failed"})
        self.host.spawn_error = False
        self.assertEqual(self.ensure(), {"state": "started"})

    def test_exited_child_is_reaped(self):
        self.host.child.exit_code = 2
        self.assertEqual(self.ensure(), {"state": "error", "error": "start_failed"})
        self.assertTrue(self.host.child.reaped)

    def test_readiness_timeout_preserves_pid_and_never_kills_or_duplicates(self):
        self.host.ready_after_spawn = False
        self.assertEqual(self.ensure(timeout=100), {"state": "starting"})
        self.assertLessEqual(self.host.now, 8)
        self.host.used = False
        self.assertEqual(self.ensure(), {"state": "starting"})
        self.assertEqual(len(self.host.spawns), 1)
        self.assertFalse(self.host.child.reaped)

    def test_invalid_pid_does_not_spawn(self):
        for value in ("not-a-pid", "99999999999999999999999999", "1"):
            self.pid(value)
            self.assertEqual(self.ensure()["error"], "invalid_pid")
        self.assertFalse(self.host.spawns)

    def test_health_requires_exact_service_protection_version_and_origin(self):
        body = {"service": "henia-office", "protected": True, "version": 1}
        response = type("Response", (), {"status": 200, "headers": {"Access-Control-Allow-Origin": ORIGIN},
            "read": lambda self, n: json.dumps(body).encode(),
            "__enter__": lambda self: self, "__exit__": lambda *args: None})()
        with patch.object(service.urllib.request, "build_opener") as opener:
            opener.return_value.open.return_value = response
            self.assertTrue(service.Host().healthy(self.cfg, 0.1))
            for key, wrong in (("service", "foreign"), ("protected", False), ("version", True), ("version", 2)):
                original = body[key]
                body[key] = wrong
                self.assertFalse(service.Host().healthy(self.cfg, 0.1))
                body[key] = original
            response.headers = {"Access-Control-Allow-Origin": "https://foreign.invalid"}
            self.assertFalse(service.Host().healthy(self.cfg, 0.1))
        self.assertIsNone(service.NoRedirect().redirect_request(None, None, 302, "", {}, "https://foreign.invalid"))

    @unittest.skipUnless(os.name == "posix", "POSIX owner/mode checks require Linux; Windows adapter is lifecycle-only")
    def test_private_modes_and_python_permissions(self):
        for name in ("service.json", "service.lock", "runtime.log", "service.pid", "connection-key"):
            path = self.base / name
            if not path.exists():
                path.write_bytes(b"")
            path.chmod(0o644)
            self.assertEqual(self.ensure()["error"], "unsafe_private_file", name)
            path.chmod(0o600)
        (self.base / "python").chmod(0o722)
        self.assertEqual(self.ensure()["error"], "unsafe_owner")

    @unittest.skipUnless(os.name == "posix", "POSIX directory modes require Linux")
    def test_writable_root_data_and_cache_ancestor_are_rejected_without_chmod(self):
        for directory in (self.base, self.base / "data"):
            previous = directory.stat().st_mode & 0o7777
            try:
                directory.chmod(0o777)
                self.assertEqual(self.ensure()["error"], "unsafe_owner")
                self.assertEqual(directory.stat().st_mode & 0o7777, 0o777)
            finally:
                directory.chmod(previous)
        cache = self.base / "unsafe-cache"
        nested = cache / "install"
        nested.mkdir(parents=True)
        cache.chmod(0o777)
        try:
            self.assertEqual(service.bootstrap(nested, ORIGIN, host=self.host)["error"], "unsafe_owner")
        finally:
            cache.chmod(0o700)

    @unittest.skipUnless(os.name == "posix", "POSIX private-key link count requires Linux")
    def test_hardlinked_key_is_rejected_without_reading_it(self):
        os.link(self.base / "connection-key", self.base / "key-alias")
        self.assertEqual(self.ensure()["error"], "unsafe_private_file")
        self.assertFalse(self.host.spawns)

    @unittest.skipUnless(os.name == "posix", "POSIX ownership assertions require Linux")
    def test_foreign_owner_rejected(self):
        info = (self.base / "service.json").stat()
        foreign = type("Metadata", (), {"st_uid": os.getuid() + 1000, "st_mode": info.st_mode, "st_nlink": 1})()
        with self.assertRaisesRegex(service.ServiceError, "unsafe_private_file"):
            service.Host().check_owner(foreign, private=True)

    def test_symlink_component_and_service_files_rejected(self):
        target = self.base / "target"
        target.write_bytes(b"fixture")
        link = self.base / "link"
        try:
            link.symlink_to(target)
        except OSError:
            self.skipTest("Host does not permit creating symlinks; no POSIX claim")
        self.cfg["token_file"] = str(link)
        self.write_config()
        self.assertEqual(self.ensure()["error"], "symlink_path")
        self.cfg["token_file"] = str(self.base / "connection-key")
        self.write_config()
        for name in ("service.lock", "runtime.log", "service.pid"):
            path = self.base / name
            path.symlink_to(target)
            self.assertEqual(self.ensure()["error"], "symlink_path", name)
            path.unlink()
        alias = self.base / "alias"
        alias.symlink_to(self.base / "data", target_is_directory=True)
        self.cfg["data_dir"] = str(alias)
        self.write_config()
        self.assertEqual(self.ensure()["error"], "symlink_path")
        self.cfg["data_dir"] = str(self.base / "data")
        self.write_config()
        descriptor = self.base / "service.json"
        descriptor.rename(self.base / "descriptor-original")
        descriptor.symlink_to(self.base / "descriptor-original")
        self.assertEqual(self.ensure()["error"], "symlink_path")
        descriptor.unlink()
        (self.base / "descriptor-original").rename(descriptor)
        self.assertEqual(service.bootstrap(alias, ORIGIN, host=self.host)["error"], "symlink_path")

    def test_spawn_argv_and_detachment_use_only_described_files(self):
        with patch.object(service.subprocess, "Popen") as popen:
            service.Host().spawn(self.cfg, 99)
        args, kwargs = popen.call_args
        self.assertEqual(args[0], [self.cfg["python"], "-B", self.cfg["server"], "--root", self.cfg["root"],
            "--token-file", self.cfg["token_file"], "--origin", ORIGIN, "--bind", "0.0.0.0", "--port", "41871",
            "--core", self.cfg["core"], "--data-dir", self.cfg["data_dir"]])
        self.assertTrue(kwargs["start_new_session"])
        self.assertTrue(kwargs["close_fds"])
        self.assertEqual(kwargs["stdin"], subprocess.DEVNULL)
        self.assertEqual(kwargs["stdout"], 99)
        self.assertEqual(kwargs["stderr"], subprocess.STDOUT)

    def test_cli_outputs_one_bounded_json_without_paths_or_exception(self):
        with patch.object(service, "bootstrap", return_value={"state": "error", "error": "config_missing"}) as bootstrap, contextlib.redirect_stdout(io.StringIO()) as out:
            with patch.object(service.sys, "argv", ["-c", ORIGIN]):
                service.main()
        bootstrap.assert_called_once_with(Path.home() / ".cache" / "henia-office", ORIGIN)
        self.assertEqual(out.getvalue().splitlines(), ['{"state":"error","error":"config_missing"}'])
        with contextlib.redirect_stdout(io.StringIO()) as out:
            service.main(["unexpected-private-path", "extra"])
        self.assertEqual(out.getvalue().strip(), '{"state":"error","error":"invalid_arguments"}')

    @unittest.skipUnless(os.name == "posix" and os.environ.get("HENIA_TEST_OFFICE_SERVICE_POSIX") == "1",
                         "Real POSIX flock requires separately reviewed Linux fixture execution")
    def test_posix_flock_contention_is_bounded(self):
        import fcntl
        path = self.base / "service.lock"
        with service.private_file(path, service.Host(), os.O_RDWR, create=True) as first:
            fcntl.flock(first, fcntl.LOCK_EX | fcntl.LOCK_NB)
            with service.private_file(path, service.Host(), os.O_RDWR) as second:
                with self.assertRaisesRegex(service.ServiceError, "lock_busy"):
                    with service.Host().lock(second):
                        self.fail("Acquired already owned lock")

    @unittest.skipUnless(os.name == "posix" and os.environ.get("HENIA_TEST_OFFICE_SERVICE_POSIX") == "1",
                         "Real POSIX detach requires separately reviewed Linux fixture execution")
    def test_posix_detached_fixture_has_own_session_and_is_reaped(self):
        self.cfg["python"] = str(Path(sys.executable).resolve())
        (self.base / "office_server.py").write_text("import time\ntime.sleep(30)\n")
        with open(self.base / "fixture.log", "ab") as log:
            child = service.Host().spawn(self.cfg, log)
        try:
            self.assertEqual(os.getsid(child.pid), child.pid)
            self.assertIsNone(child.poll())
        finally:
            if child.poll() is None:
                os.kill(child.pid, signal.SIGTERM)
            child.wait(timeout=3)

    @unittest.skipUnless(sys.platform == "linux", "Reads the real /proc")
    def test_protected_and_ending_processes_do_not_block_the_replacement(self):
        """An office runs as an ordinary user next to processes whose exe it may not read."""
        core = self.base / "fixture" / "henia-core"
        core.parent.mkdir()
        core.write_bytes(Path("/bin/sleep").read_bytes())
        core.chmod(0o700)
        host, uid = service.Host(), 65534 if os.getuid() == 0 else os.getuid()
        cfg = dict(self.cfg, core=str(core))
        drop = {"user": uid, "group": uid, "extra_groups": []} if os.getuid() == 0 else {}
        children = []

        def child(program):
            process = subprocess.Popen(["/usr/bin/python3", "-c", program], stdout=subprocess.PIPE, **drop)
            children.append(process)
            process.stdout.readline()
            return process
        real = os.readlink

        def hidden(path, *args, **kwargs):
            # Root may read what the ordinary user of an office may not.
            if str(path) == "/proc/%d/exe" % children[0].pid:
                raise PermissionError(13, "Permission denied")
            return real(path, *args, **kwargs)
        running = None
        try:
            child("import ctypes,time;ctypes.CDLL(None).prctl(4,0,0,0,0);print(1,flush=True);time.sleep(60)")
            with patch.object(service.Host, "validate_port_reservation", return_value=True), \
                    patch.object(os, "getuid", return_value=uid), patch.object(os, "readlink", side_effect=hidden):
                self.assertEqual(host.scan_update_processes(cfg, None), "absent")
                heavy = "b=bytearray(300<<20);b[::4096]=b'x'*len(b[::4096]);print(1,flush=True);import time;time.sleep(60)"
                for process in [child(heavy), child(heavy)]:
                    process.kill()
                self.assertEqual(host.scan_update_processes(cfg, None), "absent")
            # The core itself is still recognised by its name and command line.
            running = subprocess.Popen([str(core), "60"])
            self.assertFalse(host.foreign(Path("/proc/%d" % running.pid), core))
        finally:
            for process in children + [running] * (running is not None):
                process.kill()
                process.wait()
                if process.stdout:
                    process.stdout.close()


if __name__ == "__main__":
    unittest.main()
