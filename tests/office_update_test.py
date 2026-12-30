"""Только локальные fixtures; не исполняет CLI, core или Office server."""
import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import tarfile
import threading
import unittest
from unittest.mock import patch

import office_service_test as fixtures

service = fixtures.service
spec = importlib.util.spec_from_file_location("office_update", fixtures.SOURCE.with_name("office_update.py"))
update = importlib.util.module_from_spec(spec)
spec.loader.exec_module(update)


class Host(fixtures.FakeHost):
    def __init__(self):
        super().__init__()
        self.mutex = threading.RLock()
        self.status = "absent"
        self.lock_names = []
        self.after_probe = None

    @contextlib.contextmanager
    def lock(self, fd):
        with self.mutex:
            self.lock_names.append(fd)
            try:
                yield
            finally:
                self.lock_names.pop()

    def update_processes(self, cfg):
        status = self.status
        if self.after_probe:
            self.after_probe()
        return status


class UpdateTests(unittest.TestCase):
    write_config = fixtures.ServiceTests.write_config
    pid = fixtures.ServiceTests.pid

    def setUp(self):
        fixtures.ServiceTests.setUp(self)
        self.host = Host()
        self.archive = self.base / "asset.tar.gz"
        self.descriptor = self.base / "trusted-input.json"
        self.new = {name: ("candidate " + name).encode() for name in update.FILES.values()}
        self.old = self.tuple()
        self.key_metadata = (self.base / "connection-key").stat()
        (self.base / "data" / "henia.db").write_bytes(b"do not open or copy database")
        (self.base / "rules").mkdir()
        (self.base / "rules" / "rule.txt").write_bytes(b"preserve")
        self.bundle()

    def tuple(self):
        return {name: (self.base / name).read_bytes() for name in (*update.FILES.values(), "service.json")}

    def bundle(self, entries=None, mutate=None):
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode="w:gz", format=tarfile.USTAR_FORMAT) as archive:
            for name, raw, kind in entries or [(name, raw, tarfile.REGTYPE) for name, raw in self.new.items()]:
                member = tarfile.TarInfo(name)
                member.size = len(raw)
                member.type = kind
                if kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
                    member.linkname = "connection-key"
                archive.addfile(member, io.BytesIO(raw))
        raw = stream.getvalue()
        self.archive.write_bytes(raw)
        self.archive.chmod(0o600)
        self.trust = {"schema": 1, "manifest_sha256": "1" * 64,
            "asset_sha256": update.sha(raw), "asset_size": len(raw),
            "files": {name: {"sha256": update.sha(raw), "size": len(raw)} for name, raw in self.new.items()},
            "compatibility": {"allowed_old_core_sha256": [self.cfg["sha256"]["core"]], "schema_policy": "unchanged"}}
        if mutate:
            mutate(self.trust)
        self.save_trust()

    def save_trust(self):
        self.descriptor.write_bytes(update.encoded(self.trust))
        self.descriptor.chmod(0o600)

    def incomplete(self, schema=2, extra=None):
        identity = update.uuid.uuid4().hex
        target = self.base / (update.PREFIX + identity)
        target.mkdir(mode=0o700)
        if schema is not None:
            update.create(target / "owner.json", update.encoded({"schema": schema, "id": identity}))
        if extra:
            for name, raw in extra.items():
                update.create(target / name, raw)
        return identity, target

    def pending(self, identity):
        path = self.base / update.PENDING
        path.write_bytes(update.encoded({"schema": 1, "stage_id": identity,
            "manifest_sha256": self.trust["manifest_sha256"], "target_version": "0.1.29"}))
        path.chmod(0o600)
        return path

    def staged(self):
        result = update.stage(self.base, self.archive, self.descriptor, service, self.host)
        self.assertEqual(result["state"], "staged", result)
        return result["stage_id"]

    def activate(self, identity):
        return update.activate(self.base, identity, fixtures.ORIGIN, service, self.host)

    def recover(self):
        return update.recover(self.base, fixtures.ORIGIN, 41871, service, self.host)

    def preserved(self):
        self.assertEqual((self.base / "connection-key").stat(), self.key_metadata)
        self.assertEqual((self.base / "data" / "henia.db").read_bytes(), b"do not open or copy database")
        self.assertEqual((self.base / "rules" / "rule.txt").read_bytes(), b"preserve")
        self.assertEqual(self.host.spawns, [])

    @unittest.skipUnless(hasattr(os, "fork"), "needs fork")
    def test_activation_interrupted_anywhere_is_finished_by_the_next_attempt(self):
        real = update.create
        for stop_at in ("old-henia-core", "backup.json", update.JOURNAL, "replace-"):
            with self.subTest(stop_at=stop_at):
                self.setUp()
                identity = self.staged()

                def interrupted(path, raw, *args, **kwargs):
                    real(path, raw, *args, **kwargs)
                    if path.name.startswith(stop_at):
                        os._exit(9)

                child = os.fork()
                if child == 0:
                    update.create = interrupted
                    self.activate(identity)
                    os._exit(0)
                self.assertEqual(os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]), 9)
                self.assertIn(self.recover()["state"], ("clean", "recovered"))
                self.assertEqual(self.tuple(), self.old)
                self.assertEqual(self.activate(identity)["state"], "activated")
                self.assertEqual({name: (self.base / name).read_bytes() for name in self.new}, self.new)
                target = self.base / (update.PREFIX + identity)
                self.assertFalse(list(target.glob("replace-*")))
                self.assertEqual((target / "old-henia-core").read_bytes(), self.old["henia-core"])

    def test_stage_does_not_hold_lifecycle_locks_or_modify_install(self):
        original = service.private_file
        @contextlib.contextmanager
        def private_file(path, *args, **kwargs):
            self.assertNotEqual(path.name, "service.lock", "stage must take only update.lock")
            with original(path, *args, **kwargs) as fd:
                yield fd
        with patch.object(service, "private_file", private_file):
            identity = self.staged()
        self.assertEqual(self.tuple(), self.old)
        self.assertFalse((self.base / "service.lock").exists())
        self.assertEqual(set((self.base / (update.PREFIX + identity)).iterdir()),
            {self.base / (update.PREFIX + identity) / name for name in (*update.FILES.values(), "owner.json", "trusted.json", update.COMPLETE)})
        self.preserved()

    def test_new_stage_requires_schema2_completion_but_accepts_legacy_schema1(self):
        identity = self.staged()
        target = self.base / (update.PREFIX + identity)
        self.assertEqual((target / "owner.json").read_bytes(), update.encoded({"schema": 2, "id": identity}))
        self.assertEqual(update.stage_path(self.base, identity, service, self.host), target)
        (target / update.COMPLETE).unlink()
        with self.assertRaises(update.UpdateError):
            update.stage_path(self.base, identity, service, self.host)
        (target / "owner.json").write_bytes(update.encoded({"schema": 1, "id": identity}))
        self.assertEqual(update.stage_path(self.base, identity, service, self.host), target)

    def test_reclaims_persisted_schema2_partial_snapshots_without_finally(self):
        roots = [self.incomplete(extra=extra)[1] for extra in
                 ({}, {"trusted.json": b"{"}, {"henia-core": b"partial"}, {update.COMPLETE_TEMP: b"{"})]
        self.staged()
        self.assertTrue(all(not path.exists() for path in roots))
        self.assertEqual(update.storage_usage(self.base, service, self.host)[0], 1)
        self.preserved()

    def test_legacy_unmarked_truncated_owner_roots_count_cap_never_reclaimed(self):
        _, legacy = self.incomplete(schema=1)
        _, unmarked = self.incomplete(schema=None)
        _, truncated = self.incomplete(schema=None, extra={"owner.json": b"{"})
        self.staged()
        before = {path: path.stat().st_ino for path in (legacy, unmarked, truncated)}
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "stage_capacity")
        self.assertEqual({path: path.stat().st_ino for path in before}, before)
        self.assertEqual(update.storage_usage(self.base, service, self.host)[0], 4)

    def test_pending_reference_and_malformed_pointer_disable_unsafe_reclaim(self):
        identity, root = self.incomplete(extra={"henia-core": b"partial"})
        pointer = self.pending(identity)
        raw = pointer.read_bytes()
        self.staged()
        self.assertTrue(root.is_dir())
        self.assertEqual(pointer.read_bytes(), raw)
        for malformed in (b"{", b"{}", raw.replace(b'"schema":1', b'"schema":1,"schema":1'), raw.replace(b'"schema":1', b'"schema":true')):
            with self.subTest(malformed=malformed):
                pointer.write_bytes(malformed)
                before = set(self.base.glob(update.PREFIX + "*"))
                self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["state"], "error")
                self.assertEqual(set(self.base.glob(update.PREFIX + "*")), before)
                self.assertTrue(root.is_dir())

    def test_journal_backup_unknown_leaf_and_malformed_completion_never_gc(self):
        identity, root = self.incomplete(extra={"backup.json": b"preserve"})
        before = {path.name: path.read_bytes() for path in root.iterdir()}
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["state"], "error")
        self.assertEqual({path.name: path.read_bytes() for path in root.iterdir()}, before)
        (root / "backup.json").unlink()  # Только synthetic fixture cleanup.
        update.create(root / update.COMPLETE, b"{malformed-complete")
        self.staged()
        self.assertEqual((root / update.COMPLETE).read_bytes(), b"{malformed-complete")
        journal = self.base / update.JOURNAL
        update.create(journal, update.encoded({"schema": 1, "stage_id": identity}))
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "update_recovery_required")
        self.assertTrue(root.is_dir())

    def test_publication_gap_completed_stage_survives_without_pending(self):
        first = self.staged()
        root = self.base / (update.PREFIX + first)
        before = {path.name: path.read_bytes() for path in root.iterdir()}
        self.assertFalse((self.base / update.PENDING).exists())
        self.staged()
        self.assertEqual({path.name: path.read_bytes() for path in root.iterdir()}, before)

    def test_error_after_completion_publication_keeps_completed_stage(self):
        original = update.sync_dir
        def sync(path):
            if (path / update.COMPLETE).exists():
                raise OSError("fixture failure after complete rename")
            return original(path)
        with patch.object(update, "sync_dir", sync):
            self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["state"], "error")
        roots = list(self.base.glob(update.PREFIX + "*"))
        self.assertEqual(len(roots), 1)
        self.assertTrue((roots[0] / update.COMPLETE).exists())
        self.staged()
        self.assertTrue(roots[0].is_dir())

    def test_different_canonical_lock_inode_prevents_reclaim_before_mutation(self):
        _, root = self.incomplete(extra={"henia-core": b"preserve"})
        other = self.base / "other-lock"
        update.create(other, b"")
        original = service.regular
        def regular(path, *args, **kwargs):
            if path == self.base / "update.lock":
                return original(other, *args, **kwargs)
            return original(path, *args, **kwargs)
        @contextlib.contextmanager
        def lock(fd):
            with patch.object(service, "regular", regular):
                yield
        with patch.object(self.host, "lock", lock):
            self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host),
                             {"state": "error", "error": "update_lock_changed"})
        self.assertEqual((root / "henia-core").read_bytes(), b"preserve")

    def test_busy_exclusive_lock_never_runs_reclaim(self):
        _, root = self.incomplete(extra={"henia-core": b"active writer"})
        @contextlib.contextmanager
        def busy(fd):
            raise service.ServiceError("lock_busy")
            yield
        with patch.object(self.host, "lock", busy):
            self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "lock_busy")
        self.assertEqual((root / "henia-core").read_bytes(), b"active writer")

    def test_reclaim_root_inode_change_is_not_followed(self):
        identity, root = self.incomplete(extra={"henia-core": b"preserve"})
        saved = self.base / "saved-incomplete"
        original = update._cleanup_unfinished
        def cleanup(base, stage_id, owned, *args):
            if stage_id == identity:
                root.rename(saved)
                root.mkdir(mode=0o700)
                update.create(root / "owner.json", update.encoded({"schema": 2, "id": identity}))
            return original(base, stage_id, owned, *args)
        with patch.object(update, "_cleanup_unfinished", cleanup):
            self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "update_cleanup_required")
        self.assertEqual((saved / "henia-core").read_bytes(), b"preserve")
        self.assertTrue((root / "owner.json").exists())

    def test_simulated_crash_matrix_each_write_is_reclaimable_before_completion(self):
        original = update.create
        for failed in ("owner.json", "trusted.json", *update.FILES.values(), update.COMPLETE_TEMP):
            with self.subTest(failed=failed):
                def create(path, *args, **kwargs):
                    original(path, *args, **kwargs)
                    if path.name == failed:
                        raise OSError("simulated process lost after persisted write")
                with patch.object(update, "create", create), patch.object(update, "_cleanup_unfinished", return_value=False):
                    self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["state"], "error")
                with update.update_lock(self.base, service, self.host) as fd:
                    update._reclaim_incomplete(self.base, fd, service, self.host)
                self.assertEqual(list(self.base.glob(update.PREFIX + "*")), [])
        self.preserved()

    def test_completion_rename_fault_before_and_after_publication(self):
        original = os.replace
        for after in (False, True):
            with self.subTest(after=after):
                before = set(self.base.glob(update.PREFIX + "*"))
                def replace(source, target):
                    if Path(target).name == update.COMPLETE:
                        if after:
                            original(source, target)
                        raise OSError("fixture completion rename fault")
                    return original(source, target)
                with patch.object(update.os, "replace", replace):
                    self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["state"], "error")
                added = set(self.base.glob(update.PREFIX + "*")) - before
                self.assertEqual(len(added), 1 if after else 0)
                self.assertTrue(all((path / update.COMPLETE).exists() for path in added))

    def test_reclaim_unlink_faults_keep_owner_until_payload_is_gone(self):
        original = Path.unlink
        for failed in range(1, 5):
            with self.subTest(failed=failed):
                _, root = self.incomplete(extra={"trusted.json": b"{", "henia-core": b"partial", update.COMPLETE_TEMP: b"{"})
                calls = 0
                def unlink(path, *args, **kwargs):
                    nonlocal calls
                    result = original(path, *args, **kwargs)
                    if path.parent == root:
                        calls += 1
                        if calls == failed:
                            raise OSError("fixture persisted unlink then process lost")
                    return result
                with patch.object(Path, "unlink", unlink):
                    self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["state"], "error")
                remaining = list(root.iterdir())
                if any(path.name != "owner.json" for path in remaining):
                    self.assertTrue((root / "owner.json").exists())
                with update.update_lock(self.base, service, self.host) as fd:
                    update._reclaim_incomplete(self.base, fd, service, self.host)
                if root.exists():
                    self.assertEqual(list(root.iterdir()), [])  # Unmarked empty root сохраняется.

    def test_each_staging_fsync_failure_never_changes_install_or_locks_service(self):
        original = os.fsync
        with patch.object(update.os, "fsync", wraps=original) as counted:
            self.staged()
            total = counted.call_count
        for failure in range(1, total + 1):
            with self.subTest(failure=failure):
                count = 0
                def fsync(fd):
                    nonlocal count
                    count += 1
                    if count == failure:
                        raise OSError("injected staging fsync")
                    return original(fd)
                with patch.object(update.os, "fsync", fsync):
                    before = {path.name for path in self.base.glob(update.PREFIX + "*")}
                    self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["state"], "error")
                    added = {path.name for path in self.base.glob(update.PREFIX + "*")} - before
                    self.assertTrue(all((self.base / name / update.COMPLETE).exists() for name in added))
                self.assertEqual(self.tuple(), self.old)
                self.assertFalse((self.base / "service.lock").exists())
                self.preserved()

    def test_truncated_gzip_is_bounded_error_not_uncaught_eof(self):
        raw = self.archive.read_bytes()[:-10]
        self.archive.write_bytes(raw)
        self.trust["asset_sha256"], self.trust["asset_size"] = update.sha(raw), len(raw)
        self.save_trust()
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host),
                         {"state": "error", "error": "update_io"})
        self.assertEqual(self.tuple(), self.old)

    def test_repeated_invalid_archive_leaves_no_unreferenced_stages(self):
        ordinary = [(name, raw, tarfile.REGTYPE) for name, raw in self.new.items()]
        self.bundle(ordinary + ordinary[:1])
        for _ in range(12):
            self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "invalid_archive")
            self.assertEqual(list(self.base.glob(update.PREFIX + "*")), [])
        self.assertEqual(self.tuple(), self.old)
        self.preserved()

    def test_repeated_partial_payload_failure_cleans_only_own_unfinished_stage(self):
        original = update.create
        def create(path, *args, **kwargs):
            original(path, *args, **kwargs)
            if path.name == "office_bridge.py":
                raise OSError("injected completed write failure")
        for _ in range(12):
            with patch.object(update, "create", create):
                self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host),
                                 {"state": "error", "error": "update_io"})
            self.assertEqual(list(self.base.glob(update.PREFIX + "*")), [])
        self.assertEqual(self.tuple(), self.old)
        self.preserved()

    def test_successful_stages_have_count_and_byte_admission_caps_without_gc(self):
        with patch.object(update, "MAX_STAGES", 2):
            ids = [self.staged(), self.staged()]
            retained = {(identity, path.name): path.stat().st_ino for identity in ids for path in (self.base / (update.PREFIX + identity)).iterdir()}
            self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "stage_capacity")
            self.assertEqual(len(list(self.base.glob(update.PREFIX + "*"))), 2)
            self.assertTrue(all((self.base / (update.PREFIX + identity)).is_dir() for identity in ids))
            self.assertEqual({(identity, path.name): path.stat().st_ino for identity in ids for path in (self.base / (update.PREFIX + identity)).iterdir()}, retained)
        _, used = update.storage_usage(self.base, service, self.host)
        with patch.object(update, "MAX_STORAGE_BYTES", used):
            self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "stage_capacity")
        self.assertEqual(update.storage_usage(self.base, service, self.host), (2, used))
        self.assertEqual(self.tuple(), self.old)

    def test_backup_and_rollback_temp_budget_reserved_before_any_journal(self):
        identity = self.staged()
        _, used = update.storage_usage(self.base, service, self.host)
        with patch.object(update, "MAX_STORAGE_BYTES", used + 1):
            self.assertEqual(self.activate(identity)["error"], "stage_capacity")
        target = self.base / (update.PREFIX + identity)
        self.assertFalse(list(target.glob("old-*")))
        self.assertFalse((self.base / update.JOURNAL).exists())
        self.assertEqual(self.tuple(), self.old)

    def test_completed_backups_are_retained_but_cannot_accumulate_past_cap(self):
        identities = []
        for _ in range(update.MAX_STAGES):
            identity = self.staged()
            identities.append(identity)
            self.assertEqual(self.activate(identity)["state"], "activated")
            self.assertEqual(update.rollback(self.base, identity, fixtures.ORIGIN, service, self.host)["state"], "rolled_back")
        count, used = update.storage_usage(self.base, service, self.host)
        self.assertEqual(count, update.MAX_STAGES)
        self.assertLessEqual(used, update.MAX_STORAGE_BYTES)
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "stage_capacity")
        self.assertTrue(all((self.base / (update.PREFIX + identity) / "backup.json").is_file() for identity in identities))
        self.assertEqual(self.tuple(), self.old)
        self.preserved()

    def test_explicit_rollback_reserves_temp_before_creating_journal(self):
        identity = self.staged()
        self.assertEqual(self.activate(identity)["state"], "activated")
        current = self.tuple()
        _, used = update.storage_usage(self.base, service, self.host)
        with patch.object(update, "MAX_STORAGE_BYTES", used):
            self.assertEqual(update.rollback(self.base, identity, fixtures.ORIGIN, service, self.host)["error"], "stage_capacity")
        self.assertFalse((self.base / update.JOURNAL).exists())
        self.assertEqual(self.tuple(), current)
        self.preserved()

    def test_failure_never_removes_journal_referenced_stage_or_backup(self):
        original = update.create
        for protected in ("journal", "backup"):
            with self.subTest(protected=protected):
                roots = []
                def create(path, *args, **kwargs):
                    original(path, *args, **kwargs)
                    if path.name == "trusted.json":
                        roots.append(path.parent)
                        if protected == "journal":
                            identity = path.parent.name[len(update.PREFIX):]
                            original(self.base / update.JOURNAL, update.encoded({"schema": 1, "stage_id": identity}))
                        else:
                            original(path.parent / "backup.json", b"do not delete")
                        raise OSError("injected protected metadata")
                with patch.object(update, "create", create):
                    self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "update_cleanup_required")
                self.assertTrue(roots[0].is_dir())
                self.assertTrue((roots[0] / "trusted.json").is_file())
                if protected == "journal":
                    journal = self.base / update.JOURNAL
                    before = journal.read_bytes()
                    self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "update_recovery_required")
                    self.assertEqual(journal.read_bytes(), before)
                    journal.unlink()  # Только synthetic fixture marker, не production cleanup.
                else:
                    self.assertEqual((roots[0] / "backup.json").read_bytes(), b"do not delete")

    def test_uuid_collision_does_not_claim_or_cleanup_an_existing_stage(self):
        from types import SimpleNamespace
        identity = self.staged()
        target = self.base / (update.PREFIX + identity)
        before = {path.name: path.read_bytes() for path in target.iterdir()}
        with patch.object(update.uuid, "uuid4", return_value=SimpleNamespace(hex=identity)):
            self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "update_io")
        self.assertEqual({path.name: path.read_bytes() for path in target.iterdir()}, before)

    @unittest.skipUnless(os.name == "posix", "POSIX no-follow cleanup proof requires Linux")
    def test_cleanup_refuses_changed_root_or_symlink_without_touching_target(self):
        identity = "a" * 32
        target = self.base / (update.PREFIX + identity)
        target.mkdir(mode=0o700)
        owned = target.lstat()
        saved = self.base / "saved-own-stage"
        target.rename(saved)
        target.mkdir(mode=0o700)
        self.assertFalse(update._cleanup_unfinished(self.base, identity, owned, service, self.host))
        target.rmdir()
        target.symlink_to(self.base / "data", target_is_directory=True)
        self.assertFalse(update._cleanup_unfinished(self.base, identity, owned, service, self.host))
        self.preserved()
        target.unlink()

    def test_replace_failures_leave_no_accumulating_transient_files(self):
        self.interrupted(self.staged())
        journal = json.loads((self.base / update.JOURNAL).read_bytes())
        target = self.base / (update.PREFIX + journal["stage_id"])
        before = {path.name for path in target.iterdir()}
        for _ in range(12):
            with patch.object(update.os, "replace", side_effect=OSError("injected replacement failure")):
                self.assertEqual(self.recover()["state"], "error")
            self.assertEqual({path.name for path in target.iterdir()}, before)
            self.assertFalse(list(target.glob("replace-*")))
        self.assertEqual(self.recover(), {"state": "recovered"})
        self.assertEqual(self.tuple(), self.old)
        self.preserved()

    def test_cold_activation_changes_only_full_tuple_and_never_spawns(self):
        self.assertEqual(self.activate(self.staged())["state"], "activated")
        for name, raw in self.new.items():
            self.assertEqual((self.base / name).read_bytes(), raw)
        cfg = service.load_config(self.base, fixtures.ORIGIN, 41871, self.host)
        self.assertEqual({k: v for k, v in cfg.items() if k != "sha256"},
                         {k: v for k, v in self.cfg.items() if k != "sha256"})
        self.assertFalse((self.base / update.JOURNAL).exists())
        self.preserved()

    def test_alive_legacy_always_deferred_even_if_idle_and_port_free(self):
        identity = self.staged()
        self.pid()
        self.host.pids.add(43210)
        self.assertEqual(self.activate(identity), {"state": "deferred_legacy"})
        self.assertEqual(self.tuple(), self.old)
        self.assertFalse((self.base / update.JOURNAL).exists())
        self.preserved()

    def test_explicit_cold_rollback_restores_only_matching_candidate_tuple(self):
        identity = self.staged()
        self.assertEqual(self.activate(identity)["state"], "activated")
        self.assertEqual(update.rollback(self.base, identity, fixtures.ORIGIN, service, self.host), {"state": "rolled_back"})
        self.assertEqual(self.tuple(), self.old)
        self.preserved()

    def test_rollback_defers_live_candidate_and_rejects_foreign_tuple(self):
        identity = self.staged()
        self.assertEqual(self.activate(identity)["state"], "activated")
        self.host.status = "alive"
        with patch.object(update.os, "replace", side_effect=AssertionError("cannot replace live candidate")):
            self.assertEqual(update.rollback(self.base, identity, fixtures.ORIGIN, service, self.host), {"state": "deferred_legacy"})
        self.host.status = "absent"
        cfg = json.loads((self.base / "service.json").read_bytes())
        cfg["bind"] = "127.0.0.1"
        (self.base / "service.json").write_bytes(update.encoded(cfg))
        self.assertEqual(update.rollback(self.base, identity, fixtures.ORIGIN, service, self.host)["error"], "rollback_tuple_mismatch")
        self.assertFalse((self.base / update.JOURNAL).exists())
        self.preserved()

    def test_orphan_core_and_ambiguous_or_foreign_listener_never_activate(self):
        identity = self.staged()
        for status, used, expected in (("alive", False, "deferred_legacy"), ("ambiguous", False, "ambiguous"), ("absent", True, "ambiguous")):
            with self.subTest(status=status, used=used):
                self.host.status, self.host.used = status, used
                self.assertEqual(self.activate(identity), {"state": expected})
                self.assertEqual(self.tuple(), self.old)

    def test_final_cold_recheck_prevents_late_arrival(self):
        identity = self.staged()
        self.host.after_probe = lambda: setattr(self.host, "status", "alive")
        self.assertEqual(self.activate(identity), {"state": "deferred_legacy"})
        self.assertEqual(self.tuple(), self.old)
        self.assertFalse((self.base / update.JOURNAL).exists())

    def test_compatibility_must_attest_old_core_and_unchanged_schema(self):
        self.trust["compatibility"]["allowed_old_core_sha256"] = ["2" * 64]
        self.save_trust()
        self.assertEqual(self.activate(self.staged()), {"state": "error", "error": "incompatible_old_core"})
        self.trust["compatibility"]["schema_policy"] = "migrate"
        self.save_trust()
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "incompatible_schema_policy")
        self.assertEqual(self.tuple(), self.old)

    def test_public_verified_flag_is_not_a_trust_contract(self):
        self.trust["verified"] = True
        self.save_trust()
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "invalid_trusted_descriptor")

    def test_asset_size_sha_and_member_sha_are_checked(self):
        for field, value, error in (("asset_sha256", "0" * 64, "asset_mismatch"), ("asset_size", 1, "asset_mismatch")):
            with self.subTest(field=field):
                self.bundle()
                self.trust[field] = value
                self.save_trust()
                self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], error)
        self.bundle(mutate=lambda trust: trust["files"]["henia-core"].update(sha256="0" * 64))
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "member_mismatch")

    def test_exact_three_regular_members_no_traversal_duplicates_or_links(self):
        ordinary = [(name, raw, tarfile.REGTYPE) for name, raw in self.new.items()]
        for entries in (ordinary[:2], ordinary + ordinary[:1], ordinary + [("../outside", b"x", tarfile.REGTYPE)],
                        ordinary + [("sub/file", b"x", tarfile.REGTYPE)], [("henia-core", b"x", tarfile.SYMTYPE)],
                        [("henia-core", b"x", tarfile.LNKTYPE)], [("henia-core", b"", tarfile.DIRTYPE)]):
            with self.subTest(entries=[item[0] for item in entries]):
                self.bundle(entries)
                self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["state"], "error")
                self.assertEqual(self.tuple(), self.old)

    def test_stage_traversal_and_tampered_marker_or_candidate_rejected(self):
        identity = self.staged()
        self.assertEqual(self.activate("../outside")["error"], "invalid_stage")
        path = self.base / (update.PREFIX + identity)
        (path / "owner.json").write_bytes(b"{}")
        self.assertEqual(self.activate(identity)["error"], "invalid_stage")
        (path / "owner.json").write_bytes(update.encoded({"schema": 1, "id": identity}))
        (path / "henia-core").write_bytes(b"tampered")
        self.assertEqual(self.activate(identity)["error"], "member_mismatch")
        self.assertEqual(self.tuple(), self.old)

    def test_reject_hardlinked_archive(self):
        linked = self.base / "other-archive"
        try:
            os.link(self.archive, linked)
        except OSError:
            self.skipTest("host cannot create fixture hardlink")
        # POSIX regular(private=True) отклоняет nlink раньше update.read.
        # Windows FakeHost пропускает POSIX guard и доходит до read fallback.
        expected = "unsafe_private_file" if os.name == "posix" else "unsafe_update_file"
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], expected)

    def interrupted(self, identity):
        original = os.replace
        count = 0
        def replace(source, target):
            nonlocal count
            count += 1
            if count == 2:
                raise OSError("injected fixture failure")
            return original(source, target)
        with patch.object(update.os, "replace", replace):
            self.assertEqual(self.activate(identity)["state"], "error")
        self.assertTrue((self.base / update.JOURNAL).exists())

    def test_recovery_restores_full_old_tuple_before_config_load(self):
        self.interrupted(self.staged())
        with self.assertRaises(service.ServiceError):
            service.load_config(self.base, fixtures.ORIGIN, 41871, self.host)
        self.assertEqual(self.recover(), {"state": "recovered"})
        self.assertEqual(self.tuple(), self.old)
        self.preserved()

    def test_bootstrap_recovers_before_read_and_does_not_spawn_when_recovered_service_present(self):
        self.interrupted(self.staged())
        self.host.ready_after_spawn = True
        # Только fake host spawn, никогда не запускает бинарник.
        result = service.bootstrap(self.base, fixtures.ORIGIN, host=self.host, update=update)
        self.assertEqual(result["state"], "started")
        self.assertEqual(self.tuple(), self.old)
        self.assertEqual(self.host.spawns[0]["sha256"], self.cfg["sha256"])

    def test_recovery_defers_live_service_without_any_rename(self):
        self.interrupted(self.staged())
        mixed = self.tuple()
        self.host.status = "alive"
        self.assertEqual(self.recover(), {"state": "deferred_legacy"})
        self.assertEqual(self.tuple(), mixed)
        self.assertEqual(service.bootstrap(self.base, fixtures.ORIGIN, host=self.host, update=update),
                         {"state": "error", "error": "update_recovery_required"})
        self.assertFalse(self.host.spawns)

    def test_corrupt_backup_or_journal_blocks_recovery_and_bootstrap(self):
        identity = self.staged()
        self.interrupted(identity)
        (self.base / (update.PREFIX + identity) / "old-henia-core").write_bytes(b"bad")
        self.assertEqual(self.recover()["error"], "backup_mismatch")
        (self.base / update.JOURNAL).write_bytes(b"{}")
        self.assertEqual(self.recover()["error"], "invalid_journal")
        self.assertFalse(self.host.spawns)

    def test_two_concurrent_activations_do_not_mix_tuples(self):
        ids = [self.staged(), self.staged()]
        barrier = threading.Barrier(2)
        results = []
        def run(identity):
            barrier.wait(timeout=2)
            results.append(self.activate(identity))
        threads = [threading.Thread(target=run, args=(identity,)) for identity in ids]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(timeout=5)
            self.assertFalse(thread.is_alive())
        self.assertEqual(sorted(item["state"] for item in results), ["activated", "error"])
        self.assertEqual(next(item["error"] for item in results if item["state"] == "error"), "incompatible_old_core")
        service.load_config(self.base, fixtures.ORIGIN, 41871, self.host)
        self.preserved()

    def test_each_module_and_descriptor_replace_failure_is_recoverable(self):
        for failure in range(1, 5):
            with self.subTest(failure=failure):
                identity = self.staged()
                original, count = os.replace, 0
                def replace(source, target):
                    nonlocal count
                    count += 1
                    if count == failure:
                        raise OSError("injected replace")
                    return original(source, target)
                with patch.object(update.os, "replace", replace):
                    self.assertEqual(self.activate(identity)["state"], "error")
                self.assertEqual(self.recover(), {"state": "recovered"})
                self.assertEqual(self.tuple(), self.old)
                self.preserved()

    @patch.object(update, "MAX_STAGES", 128)
    def test_each_activation_fsync_failure_never_leaves_unrecoverable_mixed_tuple(self):
        identity = self.staged()
        original = os.fsync
        with patch.object(update.os, "fsync", wraps=original) as counted:
            self.assertEqual(self.activate(identity)["state"], "activated")
            total = counted.call_count
        # Каждый отдельный fsync: новый свежий stage и старый tuple.
        for failure in range(1, total + 1):
            with self.subTest(failure=failure):
                for name, raw in self.old.items():
                    (self.base / name).write_bytes(raw)
                    (self.base / name).chmod(0o600)
                identity = self.staged()
                count = 0
                def fsync(fd):
                    nonlocal count
                    count += 1
                    if count == failure:
                        raise OSError("injected fsync")
                    return original(fd)
                with patch.object(update.os, "fsync", fsync):
                    self.assertEqual(self.activate(identity)["state"], "error")
                result = self.recover()
                self.assertIn(result["state"], ("clean", "recovered"))
                actual = self.tuple()
                self.assertTrue(actual == self.old or all(actual[name] == raw for name, raw in self.new.items()))
                service.load_config(self.base, fixtures.ORIGIN, 41871, self.host)
                self.preserved()

    def test_recovery_can_itself_be_interrupted_at_each_replace(self):
        original = os.replace
        for failure in range(1, 5):
            with self.subTest(failure=failure):
                self.interrupted(self.staged())
                count = 0
                def replace(source, target):
                    nonlocal count
                    count += 1
                    if count == failure:
                        raise OSError("injected recovery replace")
                    return original(source, target)
                with patch.object(update.os, "replace", replace):
                    self.assertEqual(self.recover()["state"], "error")
                self.assertEqual(self.recover(), {"state": "recovered"})
                self.assertEqual(self.tuple(), self.old)
                self.preserved()

    @patch.object(update, "MAX_STAGES", 128)
    def test_recovery_can_itself_be_interrupted_at_each_fsync(self):
        self.interrupted(self.staged())
        original = os.fsync
        with patch.object(update.os, "fsync", wraps=original) as counted:
            self.assertEqual(self.recover()["state"], "recovered")
            total = counted.call_count
        for failure in range(1, total + 1):
            with self.subTest(failure=failure):
                self.interrupted(self.staged())
                count = 0
                def fsync(fd):
                    nonlocal count
                    count += 1
                    if count == failure:
                        raise OSError("injected recovery fsync")
                    return original(fd)
                with patch.object(update.os, "fsync", fsync):
                    self.assertEqual(self.recover()["state"], "error")
                self.assertIn(self.recover()["state"], ("clean", "recovered"))
                self.assertEqual(self.tuple(), self.old)
                self.preserved()

    def test_strict_size_bounds_and_no_secret_or_database_reads(self):
        self.trust["asset_size"] = update.LIMIT + 1
        self.save_trust()
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "invalid_trusted_descriptor")
        self.bundle()
        identity = self.staged()
        original_open = os.open
        original_builtin = open
        forbidden = {str(self.base / "connection-key"), str(self.base / "data" / "henia.db")}
        def checked_open(path, *args, **kwargs):
            self.assertNotIn(str(path), forbidden)
            return original_open(path, *args, **kwargs)
        def checked_builtin(path, *args, **kwargs):
            self.assertNotIn(str(path), forbidden)
            return original_builtin(path, *args, **kwargs)
        with patch("os.open", checked_open), patch("builtins.open", checked_builtin):
            self.assertEqual(self.activate(identity)["state"], "activated")
        self.preserved()

    @unittest.skipUnless(os.name == "posix", "fixture symlink assertions require POSIX")
    def test_symlink_descriptor_archive_stage_and_journal_are_rejected(self):
        identity = self.staged()
        for name in ("trusted-input.json", "asset.tar.gz", update.PREFIX + identity, update.JOURNAL):
            with self.subTest(name=name):
                target = self.base / name
                original = self.base / ("saved-" + name)
                exists = target.exists()
                if exists:
                    target.rename(original)
                target.symlink_to(original)
                try:
                    if name == "trusted-input.json" or name == "asset.tar.gz":
                        result = update.stage(self.base, self.archive, self.descriptor, service, self.host)
                    elif name == update.JOURNAL:
                        result = self.recover()
                    else:
                        result = self.activate(identity)
                    self.assertEqual(result["state"], "error")
                finally:
                    target.unlink()
                    if exists:
                        original.rename(target)

    @unittest.skipUnless(os.name == "posix", "real flock contention requires POSIX")
    def test_real_flock_blocks_other_lifecycle_owner(self):
        identity = self.staged()
        self.host.lock = service.Host().lock
        with service.private_file(self.base / "update.lock", self.host, os.O_RDWR, create=True) as fd:
            with self.host.lock(fd):
                self.assertEqual(self.activate(identity), {"state": "error", "error": "lock_busy"})
        self.assertEqual(self.tuple(), self.old)

    def test_lock_order_is_update_then_service_and_released_after_failure(self):
        identity = self.staged()
        descriptors, held = {}, []
        original = service.private_file
        @contextlib.contextmanager
        def private_file(path, *args, **kwargs):
            with original(path, *args, **kwargs) as fd:
                descriptors[fd] = path.name
                yield fd
        @contextlib.contextmanager
        def lock(fd):
            held.append(descriptors[fd])
            self.assertEqual(held, ["update.lock"] if len(held) == 1 else ["update.lock", "service.lock"])
            try:
                yield
            finally:
                held.pop()
        with patch.object(service, "private_file", private_file), patch.object(self.host, "lock", lock):
            self.host.used = True
            self.assertEqual(self.activate(identity), {"state": "ambiguous"})
        self.assertEqual(held, [])

    @unittest.skipUnless(os.name == "posix", "POSIX owner/mode assertions require Linux")
    def test_descriptor_and_stage_private_modes(self):
        self.host.check_owner = service.Host().check_owner
        self.descriptor.chmod(0o644)
        self.assertEqual(update.stage(self.base, self.archive, self.descriptor, service, self.host)["error"], "unsafe_private_file")
        self.descriptor.chmod(0o600)
        identity = self.staged()
        (self.base / (update.PREFIX + identity)).chmod(0o755)
        self.assertEqual(self.activate(identity)["error"], "unsafe_stage")


if __name__ == "__main__":
    unittest.main()
