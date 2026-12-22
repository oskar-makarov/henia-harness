"""Только synthetic fixtures и streaming adapter, без live Office и запуска core."""
import sqlite3
import contextlib
import importlib.util
import io
import json
import os
import threading
import time
import hashlib
from pathlib import Path
import unittest
from unittest.mock import patch

import office_update_test as fixtures

spec = importlib.util.spec_from_file_location("space_update_job", Path(fixtures.update.__file__).with_name("space_update.py"))
job = importlib.util.module_from_spec(spec)
spec.loader.exec_module(job)
exec(Path(fixtures.update.__file__).with_name("space_restart.py").read_text(encoding="utf8"), job.__dict__)


class Response(io.BytesIO):
    status = 200


class Opener:
    def __init__(self, raw, version="0.1.29"):
        self.raw = raw
        self.version = version
        self.calls = 0

    def open(self, request, timeout):
        self.calls += 1
        if timeout != 5 or request.full_url != "https://updates.henia.site/v1/files/" + self.version + "/office-runtime-linux-x86_64.tar.gz":
            raise AssertionError("unexpected download target")
        if any(name.lower() == "authorization" for name in request.headers):
            raise AssertionError("unexpected download credential")
        return Response(self.raw)


class StageJobTests(unittest.TestCase):
    write_config = fixtures.UpdateTests.write_config
    pid = fixtures.UpdateTests.pid
    tuple = fixtures.UpdateTests.tuple
    bundle = fixtures.UpdateTests.bundle
    save_trust = fixtures.UpdateTests.save_trust
    preserved = fixtures.UpdateTests.preserved

    def setUp(self):
        if os.name == "nt":
            # Frozen updater является POSIX module. Эмулировать binary open,
            # иначе CRT переводит gzip LF/CTRL-Z, в отличие от Linux.
            original_open = os.open
            binary = patch.object(os, "open", side_effect=lambda path, flags, *a, **kw:
                                  original_open(path, flags | os.O_BINARY, *a, **kw))
            binary.start()
            self.addCleanup(binary.stop)
        fixtures.UpdateTests.setUp(self)
        self.identity = "f" * 32
        self.url = "https://updates.henia.site/v1/files/0.1.29/office-runtime-linux-x86_64.tar.gz"
        self.opener = Opener(self.archive.read_bytes())

    def run_job(self, **changes):
        args = dict(base=self.base, service=fixtures.service, update=fixtures.update, trust=self.trust,
                    target_version="0.1.29", identity=self.identity, origin=fixtures.fixtures.ORIGIN,
                    asset_url=self.url, opener=self.opener, host=self.host)
        args.update(changes)
        with patch.object(job, "process_start", side_effect=lambda pid: "42" if pid == os.getpid() else None):
            return job.stage_job(**args)

    def assert_clean(self):
        self.assertFalse(list(self.base.glob(job.DOWNLOAD_PREFIX + "*")))
        self.assertEqual(self.tuple(), self.old)
        self.preserved()

    def test_streams_stages_and_publishes_verified_pointer_without_activation(self):
        result = self.run_job()
        self.assertEqual(result["state"], "staged", result)
        pointer = json.loads((self.base / job.PENDING).read_bytes())
        self.assertEqual(pointer, {"schema": 1, "stage_id": result["stage_id"], "manifest_sha256": self.trust["manifest_sha256"], "target_version": "0.1.29"})
        self.assertEqual(self.opener.calls, 1)
        self.assert_clean()
        reused = self.run_job()
        self.assertEqual({key: value for key, value in reused.items() if key != "diagnostic"},
                         {key: value for key, value in result.items() if key != "diagnostic"})
        self.assertEqual(result["diagnostic"], {"stage": "publish", "process_id": os.getpid(), "http_status": 200, "code": "ok"})
        self.assertEqual(reused["diagnostic"], {"stage": "pending", "process_id": os.getpid(), "code": "ok"})
        self.assertEqual(self.opener.calls, 1)

    def test_rejects_partial_oversized_or_wrong_hash_download_and_cleans_own_files(self):
        for raw in [self.opener.raw[:-1], self.opener.raw + b"extra", bytes(len(self.opener.raw))]:
            with self.subTest(length=len(raw)):
                result = self.run_job(opener=Opener(raw))
                self.assertEqual(result["state"], "error")
                self.assertFalse((self.base / job.PENDING).exists())
                self.assert_clean()

    def test_download_deadline_and_io_failure_leave_no_partial_artifacts(self):
        ticks = iter([0, 111])
        self.assertEqual(self.run_job(clock=lambda: next(ticks))["state"], "error")
        self.assert_clean()
        with patch.object(self.opener, "open", side_effect=OSError("private transport detail")):
            result = self.run_job()
        self.assertEqual(result, {"state": "error", "error": "update_stage_failed",
                                  "diagnostic": {"stage": "download_open", "process_id": os.getpid(), "code": "os_error"}})
        self.assertNotIn("private transport detail", json.dumps(result))
        self.assert_clean()

    def test_foreign_origin_and_invalid_identity_never_download(self):
        self.assertEqual(self.run_job(asset_url="https://foreign.example/asset")["state"], "error")
        self.assertEqual(self.run_job(identity="../other")["state"], "error")
        self.assertEqual(self.opener.calls, 0)
        self.assert_clean()

    def test_existing_newer_pointer_cannot_be_downgraded(self):
        pointer = {"schema": 1, "stage_id": "a" * 32, "manifest_sha256": "b" * 64, "target_version": "0.1.30"}
        fixtures.update.create(self.base / job.PENDING, fixtures.update.encoded(pointer))
        self.assertEqual(self.run_job()["state"], "error")
        self.assertEqual(json.loads((self.base / job.PENDING).read_bytes()), pointer)
        self.assertEqual(self.opener.calls, 0)

    def test_reclaims_proven_dead_download(self):
        dead = self.base / (job.DOWNLOAD_PREFIX + "a" * 32)
        dead.mkdir(mode=0o700)
        fixtures.update.create(dead / "owner.json", fixtures.update.encoded({"schema": 1, "id": "a" * 32, "pid": 999999, "start": "42"}))
        fixtures.update.create(dead / "asset.tar.gz", b"partial")
        self.assertEqual(self.run_job()["state"], "staged")
        self.assertFalse(dead.exists())
        self.assert_clean()

    def test_preserves_live_downloads_and_refuses_unknown_process_identity(self):
        for identity in ["a" * 32,"b" * 32]:
            path=self.base/(job.DOWNLOAD_PREFIX+identity);path.mkdir(mode=0o700)
            fixtures.update.create(path/"owner.json",fixtures.update.encoded({"schema":1,"id":identity,"pid":os.getpid(),"start":"42"}))
        self.assertEqual(self.run_job()["state"],"error")
        self.assertEqual(len(list(self.base.glob(job.DOWNLOAD_PREFIX+"*"))),2)
        self.assertEqual(self.opener.calls,0)
        for path in self.base.glob(job.DOWNLOAD_PREFIX+"*"):
            (path/"owner.json").unlink();path.rmdir()
        path=self.base/(job.DOWNLOAD_PREFIX+"c"*32);path.mkdir(mode=0o700)
        fixtures.update.create(path/"owner.json",fixtures.update.encoded({"schema":1,"id":"c"*32,"pid":999999,"start":"42"}))
        self.host.pids.add(999999)
        self.assertEqual(self.run_job()["state"],"error")
        self.assertTrue(path.exists());self.assertEqual(self.opener.calls,0)

    def test_concurrent_pending_publication_cannot_replace_newer_target(self):
        first=self.run_job();trust1=self.trust.copy()
        (self.base/job.PENDING).unlink()
        self.trust={**self.trust,"manifest_sha256":"2"*64};self.save_trust()
        second=fixtures.update.stage(self.base,self.archive,self.descriptor,fixtures.service,self.host)
        self.assertEqual(second["state"],"staged",second)
        barrier=threading.Barrier(2);failures=[]
        def publish(stage,trust,version):
            try:
                barrier.wait(timeout=2)
                job.publish_pending(self.base,{"schema":1,"stage_id":stage,"manifest_sha256":trust["manifest_sha256"],"target_version":version},trust,fixtures.service,fixtures.update,self.host)
            except ValueError as error:
                failures.append(str(error))
        threads=[threading.Thread(target=publish,args=(first["stage_id"],trust1,"0.1.29")),
                 threading.Thread(target=publish,args=(second["stage_id"],self.trust,"0.1.30"))]
        for thread in threads:thread.start()
        for thread in threads:thread.join(timeout=3)
        self.assertTrue(all(not thread.is_alive() for thread in threads))
        self.assertTrue(all(error=="pending_downgrade" for error in failures))
        self.assertEqual(json.loads((self.base/job.PENDING).read_bytes())["target_version"],"0.1.30")
        self.assert_clean()

    def bootstrap(self,rpc):
        return job.bootstrap_update(self.base,fixtures.service,fixtures.update,self.trust,"0.1.29",fixtures.fixtures.ORIGIN,self.host,rpc)

    def data_preserved(self):
        actual=(self.base/"connection-key").stat()
        for field in ("st_dev","st_ino","st_mode","st_nlink","st_size","st_mtime_ns"):
            self.assertEqual(getattr(actual,field),getattr(self.key_metadata,field))
        self.assertEqual((self.base/"data"/"henia.db").read_bytes(),b"do not open or copy database")
        self.assertEqual((self.base/"rules"/"rule.txt").read_bytes(),b"preserve")

    def prepare_release(self, version):
        self.cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
        self.new = {name: (version + " fixture " + name).encode() for name in fixtures.update.FILES.values()}
        self.bundle()
        self.trust["manifest_sha256"] = hashlib.sha256(version.encode()).hexdigest()
        self.save_trust()
        return self.trust

    def stage_release(self, version):
        self.prepare_release(version)
        result = self.run_job(target_version=version,
            asset_url="https://updates.henia.site/v1/files/" + version + "/office-runtime-linux-x86_64.tar.gz",
            opener=Opener(self.archive.read_bytes(), version))
        self.assertEqual(result["state"], "staged", result)
        return result["stage_id"]

    def ready_rpc(self, version):
        return lambda cfg, token, op, deadline: ({"api": 1, "version": version, "diagnostics": True}
                                               if op == "runtime_info" else {"running": True})

    def commit_release(self, version):
        (self.base / "connection-key").write_bytes(b"A" * 64)
        self.key_metadata = (self.base / "connection-key").stat()
        identity = self.stage_release(version)
        result = fixtures.update.activate(self.base, identity, fixtures.fixtures.ORIGIN, fixtures.service, self.host)
        self.assertEqual(result["state"], "activated", result)
        self.assertTrue(job.finish_pending(self.base, fixtures.service, fixtures.update, self.trust, version,
            fixtures.fixtures.ORIGIN, self.host, self.ready_rpc(version), identity))
        return identity

    def test_more_than_four_sequential_committed_upgrades_keep_current_and_previous(self):
        ids = []
        for minor in range(29, 37):
            version = "0.1." + str(minor)
            ids.append(self.commit_release(version))
            roots = {path.name[len(fixtures.update.PREFIX):] for path in self.base.glob(fixtures.update.PREFIX + "*") if path.is_dir()}
            self.assertEqual(roots, set(ids[-2:]))
            self.assertFalse((self.base / job.PENDING).exists())
            self.assertLessEqual(fixtures.update.storage_usage(self.base, fixtures.service, self.host)[1], fixtures.update.MAX_STORAGE_BYTES)
        self.data_preserved()

    def test_committed_receipt_fsynced_before_pending_unlink_and_reused_after_crash(self):
        (self.base / "connection-key").write_bytes(b"A" * 64)
        identity = self.stage_release("0.1.29")
        self.assertEqual(fixtures.update.activate(self.base, identity, fixtures.fixtures.ORIGIN, fixtures.service, self.host)["state"], "activated")
        root = self.base / (fixtures.update.PREFIX + identity)
        path = root / job.COMMITTED
        synced = []
        original_sync, original_unlink = fixtures.update.sync_dir, Path.unlink
        def sync(directory):
            if directory == root:
                self.assertTrue(path.exists())
                synced.append(True)
            return original_sync(directory)
        def unlink(target, *args, **kwargs):
            if target == self.base / job.PENDING:
                self.assertTrue(synced, "receipt directory must be fsynced first")
                raise OSError("synthetic crash before pending unlink")
            return original_unlink(target, *args, **kwargs)
        with patch.object(fixtures.update, "sync_dir", sync), patch.object(Path, "unlink", unlink):
            self.assertFalse(job.finish_pending(self.base, fixtures.service, fixtures.update, self.trust, "0.1.29",
                fixtures.fixtures.ORIGIN, self.host, self.ready_rpc("0.1.29"), identity))
        value = json.loads(path.read_bytes())
        self.assertEqual(set(value), {"schema", "stage_id", "manifest_sha256", "target_version", "tuple_sha256"})
        self.assertEqual(value["tuple_sha256"], job.tuple_digest(fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host), fixtures.update))
        inode = path.stat().st_ino
        self.assertTrue((self.base / job.PENDING).exists())
        self.assertTrue(job.finish_pending(self.base, fixtures.service, fixtures.update, self.trust, "0.1.29",
            fixtures.fixtures.ORIGIN, self.host, self.ready_rpc("0.1.29"), identity))
        self.assertEqual(path.stat().st_ino, inode)
        self.assertFalse((self.base / job.PENDING).exists())
        self.assertNotIn(str(self.base), json.dumps(value))
        self.assertNotIn("A" * 64, json.dumps(value))

    def test_candidate_backup_temp_budget_can_drop_previous_but_never_current(self):
        old = self.commit_release("0.1.29")
        current = self.commit_release("0.1.30")
        self.prepare_release("0.1.31")
        cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
        used = fixtures.update.storage_usage(self.base, fixtures.service, self.host)[1]
        reserve = job.candidate_reserve(self.base, cfg, self.trust, "0.1.31", fixtures.service, fixtures.update, self.host)
        root = self.base / (fixtures.update.PREFIX + old)
        previous_bytes = sum(path.stat().st_size for path in root.iterdir())
        cap = used + reserve - previous_bytes // 2
        self.assertGreaterEqual(cap, used)
        with patch.object(fixtures.update, "MAX_STORAGE_BYTES", cap):
            result = self.run_job(target_version="0.1.31", asset_url="https://updates.henia.site/v1/files/0.1.31/office-runtime-linux-x86_64.tar.gz",
                                  opener=Opener(self.archive.read_bytes(), "0.1.31"))
            self.assertEqual(result["state"], "staged", result)
            self.assertFalse(root.exists())
            self.assertTrue((self.base / (fixtures.update.PREFIX + current)).exists())
            self.assertEqual(fixtures.update.activate(self.base, result["stage_id"], fixtures.fixtures.ORIGIN, fixtures.service, self.host)["state"], "activated")
            self.assertTrue(job.finish_pending(self.base, fixtures.service, fixtures.update, self.trust, "0.1.31",
                fixtures.fixtures.ORIGIN, self.host, self.ready_rpc("0.1.31"), result["stage_id"]))

    def test_paused_publisher_candidate_is_preserved_and_missing_stage_never_published(self):
        self.commit_release("0.1.29")
        self.commit_release("0.1.30")
        self.prepare_release("0.1.31")
        staged = fixtures.update.stage(self.base, self.archive, self.descriptor, fixtures.service, self.host)
        self.assertEqual(staged["state"], "staged")
        pointer = {"schema": 1, "stage_id": staged["stage_id"], "manifest_sha256": self.trust["manifest_sha256"], "target_version": "0.1.31"}
        waiting, resume = threading.Event(), threading.Event()
        failures = []
        def publish():
            waiting.set()
            if not resume.wait(3):
                failures.append("fixture timeout")
                return
            try:
                job.publish_pending(self.base, pointer, self.trust, fixtures.service, fixtures.update, self.host)
            except Exception as error:
                failures.append(type(error).__name__)
        thread = threading.Thread(target=publish)
        thread.start()
        try:
            self.assertTrue(waiting.wait(1))
            cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
            with job.update_lock(self.base, fixtures.service, self.host) as fd:
                job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
            self.assertTrue((self.base / (fixtures.update.PREFIX + staged["stage_id"])).is_dir())
        finally:
            resume.set()
            thread.join(4)
        self.assertFalse(thread.is_alive())
        self.assertEqual(failures, [])
        self.assertEqual(json.loads((self.base / job.PENDING).read_bytes()), pointer)
        missing = dict(pointer, stage_id="0" * 32)
        with self.assertRaisesRegex(ValueError, "pending_stage_missing"):
            job.publish_pending(self.base, missing, self.trust, fixtures.service, fixtures.update, self.host)
        self.assertEqual(json.loads((self.base / job.PENDING).read_bytes()), pointer)

    def test_retention_preserves_unknown_schema1_and_journal_references(self):
        self.commit_release("0.1.29")
        current = self.commit_release("0.1.30")
        root = self.base / (fixtures.update.PREFIX + "0" * 32)
        root.mkdir(mode=0o700)
        fixtures.update.create(root / "owner.json", fixtures.update.encoded({"schema": 1, "id": "0" * 32}))
        cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
        with job.update_lock(self.base, fixtures.service, self.host) as fd:
            job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
        self.assertTrue(root.is_dir())
        fixtures.update.create(self.base / fixtures.update.JOURNAL, fixtures.update.encoded({"schema": 1, "stage_id": current}))
        with job.update_lock(self.base, fixtures.service, self.host) as fd, self.assertRaises(ValueError):
            job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
        self.assertTrue((self.base / (fixtures.update.PREFIX + current) / "backup.json").exists())

    def test_receipt_release_order_matches_existing_producer_contract(self):
        self.assertLess(job.release("1.0.2"), job.release("1.0.10"))
        for bad in ("1.0.0-rc.1", "1.0.0+one", "1.0.0-01", "1.0.0-..", "01.0.0"):
            self.assertIsNone(job.release(bad))

    def test_late_same_release_publisher_does_not_block_future_retention(self):
        previous = self.commit_release("0.1.29")
        first = self.stage_release("0.1.30")
        second = fixtures.update.stage(self.base, self.archive, self.descriptor, fixtures.service, self.host)
        self.assertEqual(second["state"], "staged", second)
        self.assertEqual(fixtures.update.activate(self.base, first, fixtures.fixtures.ORIGIN, fixtures.service, self.host)["state"], "activated")
        self.assertTrue(job.finish_pending(self.base, fixtures.service, fixtures.update, self.trust, "0.1.30",
            fixtures.fixtures.ORIGIN, self.host, self.ready_rpc("0.1.30"), first))
        pointer = {"schema": 1, "stage_id": second["stage_id"], "manifest_sha256": self.trust["manifest_sha256"], "target_version": "0.1.30"}
        job.publish_pending(self.base, pointer, self.trust, fixtures.service, fixtures.update, self.host)
        self.assertEqual(job.activate_pending(self.base, fixtures.service, fixtures.update, self.trust, "0.1.30",
            fixtures.fixtures.ORIGIN, self.host), {"state": "activated", "stage_id": second["stage_id"]})
        self.assertTrue(job.finish_pending(self.base, fixtures.service, fixtures.update, self.trust, "0.1.30",
            fixtures.fixtures.ORIGIN, self.host, self.ready_rpc("0.1.30"), second["stage_id"]))
        cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
        with job.update_lock(self.base, fixtures.service, self.host) as fd:
            job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
        roots = {path.name[len(fixtures.update.PREFIX):] for path in self.base.glob(fixtures.update.PREFIX + "*") if path.is_dir()}
        self.assertEqual(roots, {previous, min(first, second["stage_id"])})
        self.commit_release("0.1.31")

    def duplicate_receipt(self, version, change=None):
        if change == "tuple":
            self.prepare_release("0.1.99")
        elif change == "manifest":
            self.trust = {**self.trust, "manifest_sha256": "d" * 64}
            self.save_trust()
        result = fixtures.update.stage(self.base, self.archive, self.descriptor, fixtures.service, self.host)
        self.assertEqual(result["state"], "staged", result)
        cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
        candidate = dict(cfg, sha256={key: self.trust["files"][name]["sha256"] for key, name in fixtures.update.FILES.items()})
        pointer = {"schema": 1, "stage_id": result["stage_id"], "manifest_sha256": self.trust["manifest_sha256"], "target_version": version}
        fixtures.update.create(self.base / (fixtures.update.PREFIX + result["stage_id"]) / job.COMMITTED,
                               fixtures.update.encoded(job.receipt(pointer, candidate, fixtures.update)))
        return pointer, cfg

    def test_equivalent_current_prefers_protected_pending_over_lexical_id(self):
        first = self.commit_release("0.1.30")
        pointer, cfg = self.duplicate_receipt("0.1.30")
        identities = {first, pointer["stage_id"]}
        selected = max(first, pointer["stage_id"])
        pointer["stage_id"] = selected
        job.publish_pending(self.base, pointer, self.trust, fixtures.service, fixtures.update, self.host)
        with job.update_lock(self.base, fixtures.service, self.host) as fd:
            removed = job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
        self.assertEqual(removed, identities - {selected})
        self.assertTrue((self.base / (fixtures.update.PREFIX + selected)).exists())
        self.assertEqual(json.loads((self.base / job.PENDING).read_bytes()), pointer)

    def test_same_version_different_manifest_or_tuple_is_preserved_as_ambiguous(self):
        first = self.commit_release("0.1.30")
        pointer, cfg = self.duplicate_receipt("0.1.30", "manifest")
        with job.update_lock(self.base, fixtures.service, self.host) as fd, self.assertRaisesRegex(ValueError, "stage_capacity"):
            job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
        self.assertTrue((self.base / (fixtures.update.PREFIX + first)).exists())
        self.assertTrue((self.base / (fixtures.update.PREFIX + pointer["stage_id"])).exists())

    def test_same_version_different_tuple_is_preserved_as_ambiguous(self):
        first = self.commit_release("0.1.30")
        pointer, cfg = self.duplicate_receipt("0.1.30", "tuple")
        with job.update_lock(self.base, fixtures.service, self.host) as fd, self.assertRaisesRegex(ValueError, "stage_capacity"):
            job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
        self.assertTrue((self.base / (fixtures.update.PREFIX + first)).exists())
        self.assertTrue((self.base / (fixtures.update.PREFIX + pointer["stage_id"])).exists())

    def test_latest_previous_uses_semver_not_creation_order_or_backup_path_reference(self):
        versions = ("0.1.29", "0.1.31", "0.1.30", "0.1.32")
        with patch.object(job, "retain_committed_locked", return_value=set()):
            identities = [self.commit_release(version) for version in versions]
        cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
        with job.update_lock(self.base, fixtures.service, self.host) as fd:
            job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
        kept = {path.name[len(fixtures.update.PREFIX):] for path in self.base.glob(fixtures.update.PREFIX + "*") if path.is_dir()}
        self.assertEqual(kept, {identities[1], identities[3]})
        current = self.base / (fixtures.update.PREFIX + identities[3])
        old = fixtures.update.backup_tuple(current, fixtures.service, self.host)
        self.assertEqual(old["henia-core"], b"0.1.30 fixture henia-core")

    def test_unknown_committed_receipt_preserves_roots_and_surfaces_cap(self):
        old = self.commit_release("0.1.29")
        current = self.commit_release("0.1.30")
        root = self.base / (fixtures.update.PREFIX + old)
        path = root / job.COMMITTED
        value = json.loads(path.read_bytes())
        path.write_bytes(fixtures.update.encoded({**value, "unknown": True}))
        cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
        with job.update_lock(self.base, fixtures.service, self.host) as fd, self.assertRaisesRegex(ValueError, "stage_capacity"):
            job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
        self.assertTrue(path.exists())
        self.assertTrue((self.base / (fixtures.update.PREFIX + current) / "backup.json").exists())

    def test_pending_previous_cannot_be_dropped_even_when_reserve_does_not_fit(self):
        previous = self.commit_release("0.1.29")
        current = self.commit_release("0.1.30")
        previous_trust = fixtures.update.trusted_descriptor(self.base / (fixtures.update.PREFIX + previous) / "trusted.json", fixtures.service, self.host)
        pointer = {"schema": 1, "stage_id": previous, "manifest_sha256": previous_trust["manifest_sha256"], "target_version": "0.1.29"}
        job.publish_pending(self.base, pointer, previous_trust, fixtures.service, fixtures.update, self.host)
        self.prepare_release("0.1.31")
        cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
        used = fixtures.update.storage_usage(self.base, fixtures.service, self.host)[1]
        reserve = job.candidate_reserve(self.base, cfg, self.trust, "0.1.31", fixtures.service, fixtures.update, self.host)
        with patch.object(fixtures.update, "MAX_STORAGE_BYTES", used + reserve - 1):
            with job.update_lock(self.base, fixtures.service, self.host) as fd, self.assertRaisesRegex(ValueError, "stage_capacity"):
                job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd, self.trust, "0.1.31")
        self.assertTrue((self.base / (fixtures.update.PREFIX + previous)).is_dir())
        self.assertTrue((self.base / (fixtures.update.PREFIX + current)).is_dir())
        self.assertEqual(json.loads((self.base / job.PENDING).read_bytes()), pointer)

    def test_changed_current_tuple_aborts_gc_before_deleting_old_committed(self):
        with patch.object(job, "retain_committed_locked", return_value=set()):
            ids = [self.commit_release("0.1." + str(version)) for version in (29, 30, 31)]
        cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
        changed = dict(cfg, bind="127.0.0.1")
        (self.base / "service.json").write_bytes(fixtures.update.encoded(changed))
        with job.update_lock(self.base, fixtures.service, self.host) as fd, self.assertRaisesRegex(ValueError, "stage_capacity"):
            job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
        self.assertTrue(all((self.base / (fixtures.update.PREFIX + identity)).exists() for identity in ids))

    def age(self, identity):
        past = time.time() - job.UNACTIVATED_GRACE_SECONDS - 60
        os.utime(self.base / (fixtures.update.PREFIX + identity) / fixtures.update.COMPLETE, (past, past))

    def sweep(self):
        cfg = fixtures.service.load_config(self.base, fixtures.fixtures.ORIGIN, 41871, self.host)
        with job.update_lock(self.base, fixtures.service, self.host) as fd:
            job.retain_committed_locked(self.base, cfg, fixtures.service, fixtures.update, self.host, fd)
        return {path.name[len(fixtures.update.PREFIX):] for path in self.base.glob(fixtures.update.PREFIX + "*") if path.is_dir()}

    def test_stages_never_activated_are_removed_but_pending_fresh_and_committed_stay(self):
        current = self.commit_release("0.1.29")
        abandoned = self.stage_release("0.1.30")
        waiting = self.stage_release("0.1.31")
        self.age(abandoned)
        self.age(waiting)
        self.assertEqual(self.sweep(), {current, waiting})
        self.assertEqual(json.loads((self.base / job.PENDING).read_bytes())["stage_id"], waiting)
        fresh = self.stage_release("0.1.32")
        self.assertEqual(self.sweep(), {current, waiting, fresh} - {waiting})
        self.data_preserved()

    def test_abandoned_stages_no_longer_fill_the_stage_limit(self):
        current = self.commit_release("0.1.29")
        for minor in range(30, 38):
            identity = self.stage_release("0.1." + str(minor))
            self.age(identity)
        self.assertEqual(self.sweep(), {current, identity})

    def stopper(self, processes, survives=()):
        """processes: pid -> ("server" | "core" | "foreign"). The server takes its core with it unless it survives."""
        proc = self.base / "proc"
        alive, signalled = set(processes), []
        for pid, kind in processes.items():
            (proc / str(pid)).mkdir(parents=True)
            path = str(self.base / "office_server.py") if kind == "server" else "/somewhere/else/office_server.py"
            (proc / str(pid) / "cmdline").write_bytes(b"python3\0-B\0" + os.fsencode(path) + b"\0" if kind != "core" else b"henia-core\0serve\0")

        def readlink(path):
            pid = int(Path(path).parent.name)
            return str(self.base / "henia-core") if processes[pid] == "core" and pid in alive else "/usr/bin/python3"

        def kill(pid, number):
            signalled.append(pid)
            alive.discard(pid)
            if processes[pid] == "server":
                alive.difference_update(p for p, kind in processes.items() if kind == "core" and p not in survives)

        def stop(version="0.1.30", only_idle=False):
            with patch.object(self.host, "alive", side_effect=lambda pid: pid in alive), \
                 patch.object(job.os, "readlink", side_effect=readlink):
                return job.stop_running(self.base, fixtures.service, fixtures.update, self.trust, version,
                                        fixtures.fixtures.ORIGIN, self.host, only_idle, proc=proc, kill=kill, wait=1)
        return stop, signalled

    def test_restart_stops_only_the_module_of_this_folder_and_only_with_a_prepared_update(self):
        identity = self.stage_release("0.1.30")
        stop, signalled = self.stopper({4321: "server", 4322: "core", 77: "foreign"})
        self.assertIsNone(stop("0.1.31"))
        self.assertEqual(signalled, [])
        self.assertIsNone(stop())
        self.assertEqual(signalled, [4321])
        self.assertTrue((self.base / (fixtures.update.PREFIX + identity)).is_dir())

    def test_restart_stops_a_core_that_outlived_its_server(self):
        self.stage_release("0.1.30")
        stop, signalled = self.stopper({4321: "server", 4322: "core"}, survives={4322})
        self.assertIsNone(stop())
        self.assertEqual(signalled, [4321, 4322])

    def test_automatic_restart_waits_for_running_turns(self):
        self.stage_release("0.1.30")
        stop, signalled = self.stopper({4321: "server"})
        # The fixture database cannot be read: doubt counts as work.
        self.assertEqual(stop(only_idle=True), "module_busy")
        self.assertEqual(signalled, [])

    def test_sessions_busy_reads_only_states(self):
        folder = self.base / "states"
        folder.mkdir()
        self.assertFalse(job.sessions_busy({"data_dir": str(folder)}))
        with contextlib.closing(sqlite3.connect(folder / "henia.db")) as db:
            db.execute("CREATE TABLE sessions (id TEXT, info TEXT)")
            db.execute("INSERT INTO sessions VALUES ('a', ?)", (json.dumps({"state": "done"}),))
            db.commit()
            self.assertFalse(job.sessions_busy({"data_dir": str(folder)}))
            for state, busy in (("running", True), ("idle", False), ("waiting_for_user", True)):
                db.execute("UPDATE sessions SET info = ?", (json.dumps({"state": state}),))
                db.commit()
                self.assertEqual(job.sessions_busy({"data_dir": str(folder)}), busy, state)

    def test_cold_bootstrap_reports_updated_only_after_tuple_version_and_running_proof(self):
        (self.base/"connection-key").write_bytes(b"A"*64)
        self.key_metadata=(self.base/"connection-key").stat()
        self.assertEqual(self.run_job()["state"],"staged")
        operations=[]
        def rpc(cfg,token,operation,deadline):
            self.assertEqual(token,"A"*64);operations.append(operation)
            return {"api":1,"version":"0.1.29","diagnostics":True} if operation=="runtime_info" else {"running":True}
        result=self.bootstrap(rpc)
        self.assertEqual(result["update_version"],"0.1.29",result)
        self.assertEqual(operations,["runtime_info","status"])
        self.assertFalse((self.base/job.PENDING).exists())
        for name,raw in self.new.items():self.assertEqual((self.base/name).read_bytes(),raw)
        self.data_preserved()

    def test_live_legacy_keeps_tuple_and_does_not_spawn_or_probe_candidate(self):
        self.assertEqual(self.run_job()["state"],"staged")
        self.pid();self.host.pids.add(43210);self.host.status="alive";self.host.ready=True;self.host.used=True
        result=self.bootstrap(lambda *args:self.fail("candidate readiness called for live legacy"))
        self.assertEqual(result["state"],"running",result)
        self.assertEqual(self.host.spawns,[]);self.assert_clean()
        self.assertTrue((self.base/job.PENDING).exists())

    def test_alive_unready_candidate_is_never_rolled_back_or_stopped(self):
        self.assertEqual(self.run_job()["state"],"staged")
        self.host.ready_after_spawn=False
        result=self.bootstrap(lambda *args:self.fail("unready candidate must not be committed"))
        self.assertEqual(result["state"],"starting",result)
        self.assertEqual(len(self.host.spawns),1)
        for name,raw in self.new.items():self.assertEqual((self.base/name).read_bytes(),raw)
        self.assertTrue((self.base/job.PENDING).exists());self.data_preserved()

    def test_failed_start_with_proven_cold_gate_rolls_back_and_rejects_same_package(self):
        self.assertEqual(self.run_job()["state"],"staged")
        original=self.host.spawn;calls=[]
        def spawn(cfg,log):
            calls.append(cfg["sha256"]["core"])
            if len(calls)==1:raise OSError("synthetic candidate failure")
            return original(cfg,log)
        with patch.object(self.host,"spawn",side_effect=spawn):
            result=self.bootstrap(lambda *args:self.fail("failed candidate must not be committed"))
        self.assertEqual(result["state"],"started",result)
        self.assertEqual(len(calls),2)
        self.assertEqual(self.tuple(),self.old)
        self.assertFalse((self.base/job.PENDING).exists())
        self.assertTrue((self.base/job.REJECTED).exists());self.data_preserved()
        calls_before=self.opener.calls
        self.assertEqual(self.run_job(),{"state":"error","error":"candidate_rejected",
                                        "diagnostic":{"stage":"cfg","process_id":os.getpid(),"code":"candidate_rejected"}})
        self.assertEqual(self.opener.calls,calls_before)

    def test_foreign_digest_or_newer_pending_never_activates(self):
        self.assertEqual(self.run_job()["state"],"staged")
        original=(self.base/job.PENDING).read_bytes()
        for change in [{"manifest_sha256":"3"*64},{"target_version":"0.1.30"}]:
            value={**json.loads(original),**change}
            (self.base/job.PENDING).write_bytes(fixtures.update.encoded(value))
            result=job.activate_pending(self.base,fixtures.service,fixtures.update,self.trust,"0.1.29",fixtures.fixtures.ORIGIN,self.host)
            self.assertEqual(result["state"],"unsupported",result)
            self.assertEqual(self.tuple(),self.old);self.assertEqual(self.host.spawns,[])

    def test_legacy_or_malformed_info_never_commits_an_alive_candidate(self):
        (self.base/"connection-key").write_bytes(b"A"*64);self.key_metadata=(self.base/"connection-key").stat()
        self.assertEqual(self.run_job()["state"],"staged")
        for value in [{"status":"unsupported"},{"api":True,"version":"0.1.29","diagnostics":True},{"api":1,"version":"0.1.28","diagnostics":True}]:
            result=self.bootstrap(lambda *args:value)
            self.assertNotIn("update_version",result);self.assertTrue((self.base/job.PENDING).exists())
        self.assertEqual(len(self.host.spawns),1);self.data_preserved()

    def test_timeout_after_start_preserves_candidate_and_pending(self):
        (self.base/"connection-key").write_bytes(b"A"*64);self.key_metadata=(self.base/"connection-key").stat()
        self.assertEqual(self.run_job()["state"],"staged")
        def timeout(*args):raise TimeoutError("synthetic delayed response")
        result=self.bootstrap(timeout)
        self.assertNotIn("update_version",result);self.assertTrue((self.base/job.PENDING).exists())
        for name,raw in self.new.items():self.assertEqual((self.base/name).read_bytes(),raw)
        self.assertEqual(len(self.host.spawns),1);self.data_preserved()

    def test_new_pending_operation_during_readiness_is_not_cleared(self):
        (self.base/"connection-key").write_bytes(b"A"*64);self.key_metadata=(self.base/"connection-key").stat()
        self.assertEqual(self.run_job()["state"],"staged")
        second=fixtures.update.stage(self.base,self.archive,self.descriptor,fixtures.service,self.host)
        self.assertEqual(second["state"],"staged",second)
        def rpc(cfg,token,operation,deadline):
            if operation=="runtime_info":
                job.publish_pending(self.base,{"schema":1,"stage_id":second["stage_id"],"manifest_sha256":self.trust["manifest_sha256"],"target_version":"0.1.29"},self.trust,fixtures.service,fixtures.update,self.host)
                return {"api":1,"version":"0.1.29","diagnostics":True}
            return {"running":True}
        result=self.bootstrap(rpc)
        self.assertNotIn("update_version",result)
        self.assertEqual(json.loads((self.base/job.PENDING).read_bytes())["stage_id"],second["stage_id"])
        self.data_preserved()


if __name__ == "__main__":
    unittest.main()
