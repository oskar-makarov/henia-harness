"""Локальная транзакция Office. Доверие к manifest устанавливает Rust/minisign.

private_descriptor создаёт только доверенный caller после проверки RAW manifest.
Здесь нет сетевого API, verified-флага, запуска процессов или чтения pairing key.
service передаётся как модуль space_service; host заменяется только в тестах.
"""
import contextlib
import gzip
import hashlib
import json
import os
from pathlib import Path
import stat
import tarfile
import uuid


FILES = {"server": "office_server.py", "bridge": "office_bridge.py", "core": "henia-core"}
PREFIX = ".office-update-"
JOURNAL = ".office-update-journal.json"
PENDING = ".office-update-pending.json"
COMPLETE = "complete.json"
COMPLETE_TEMP = "complete.tmp"
LIMIT = 128 * 1024 * 1024
MAX_STAGES = 4
MAX_STORAGE_BYTES = 512 * 1024 * 1024
MAX_STAGE_FILES = 16


class UpdateError(Exception):
    pass


def fail(code):
    raise UpdateError(code)


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def digest(value):
    return isinstance(value, str) and len(value) == 64 and all(c in "0123456789abcdef" for c in value)


def encoded(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode("utf8")


def read(path, service, host, limit=LIMIT, private=True):
    info = service.regular(path, host, private=private)
    if info.st_nlink != 1 or info.st_size > limit:
        fail("unsafe_update_file")
    fd = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
    try:
        actual = os.fstat(fd)
        if (actual.st_dev, actual.st_ino) != (info.st_dev, info.st_ino):
            fail("update_file_changed")
        result = bytearray()
        while len(result) <= limit:
            chunk = os.read(fd, min(1024 * 1024, limit + 1 - len(result)))
            if not chunk:
                break
            result.extend(chunk)
        def identity(info):
            # Windows Python 3.13 stat/fstat по-разному трактуют deprecated ctime.
            changed = info.st_ctime_ns if os.name == "posix" else None
            return (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, changed, info.st_mode, info.st_nlink)
        if len(result) > limit or identity(os.fstat(fd)) != identity(actual) or identity(path.lstat()) != identity(actual):
            fail("update_file_changed")
        return bytes(result)
    finally:
        os.close(fd)


def sync_dir(path):
    if os.name == "posix":
        fd = os.open(path, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0))
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


def create(path, raw, mode=0o600, created=None):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0), mode)
    try:
        if created is not None:
            created(os.fstat(fd))
        view = memoryview(raw)
        while view:
            count = os.write(fd, view)
            if count <= 0:
                fail("update_write_failed")
            view = view[count:]
        os.fsync(fd)
    finally:
        os.close(fd)


def trusted_descriptor(path, service, host):
    cfg = json.loads(read(path, service, host, 16384))
    if (not isinstance(cfg, dict) or set(cfg) != {"schema", "manifest_sha256", "asset_sha256", "asset_size", "files", "compatibility"}
            or type(cfg["schema"]) is not int or cfg["schema"] != 1
            or not digest(cfg["manifest_sha256"]) or not digest(cfg["asset_sha256"])
            or type(cfg["asset_size"]) is not int or not 1 <= cfg["asset_size"] <= LIMIT
            or not isinstance(cfg["files"], dict) or set(cfg["files"]) != set(FILES.values())):
        fail("invalid_trusted_descriptor")
    for item in cfg["files"].values():
        if (not isinstance(item, dict) or set(item) != {"sha256", "size"} or not digest(item["sha256"])
                or type(item["size"]) is not int or not 1 <= item["size"] <= LIMIT):
            fail("invalid_trusted_descriptor")
    if sum(item["size"] for item in cfg["files"].values()) > LIMIT:
        fail("invalid_trusted_descriptor")
    compat = cfg["compatibility"]
    if (not isinstance(compat, dict) or set(compat) != {"allowed_old_core_sha256", "schema_policy"}
            or compat["schema_policy"] != "unchanged"
            or not isinstance(compat["allowed_old_core_sha256"], list)
            or not 1 <= len(compat["allowed_old_core_sha256"]) <= 32
            or not all(digest(item) for item in compat["allowed_old_core_sha256"])
            or len(set(compat["allowed_old_core_sha256"])) != len(compat["allowed_old_core_sha256"])):
        fail("incompatible_schema_policy")
    return cfg


def stage_path(base, identity, service, host):
    if not isinstance(identity, str) or len(identity) != 32 or any(c not in "0123456789abcdef" for c in identity):
        fail("invalid_stage")
    path = base / (PREFIX + identity)
    service.directories(path, host, owned=True)
    if os.name == "posix" and stat.S_IMODE(path.stat().st_mode) != 0o700:
        fail("unsafe_stage")
    marker = read(path / "owner.json", service, host, 256)
    if marker == encoded({"schema": 2, "id": identity}):
        trust = trusted_descriptor(path / "trusted.json", service, host)
        expected = encoded({"schema": 1, "id": identity, "manifest_sha256": trust["manifest_sha256"]})
        if not present(path / COMPLETE):
            fail("invalid_stage")
        if read(path / COMPLETE, service, host, 256) != expected:
            fail("invalid_stage")
    elif marker != encoded({"schema": 1, "id": identity}):
        fail("invalid_stage")
    return path


@contextlib.contextmanager
def update_lock(base, service, host):
    service.directories(base, host, owned=True)
    with service.private_file(base / "update.lock", host, os.O_RDWR, create=True) as update_fd:
        with host.lock(update_fd):
            check_update_lock(base, update_fd, service, host)
            yield update_fd


def check_update_lock(base, fd, service, host):
    info = service.regular(base / "update.lock", host, private=True)
    actual = os.fstat(fd)
    if (info.st_dev, info.st_ino) != (actual.st_dev, actual.st_ino):
        fail("update_lock_changed")


@contextlib.contextmanager
def locks(base, service, host):
    with update_lock(base, service, host):
        with service.private_file(base / "service.lock", host, os.O_RDWR, create=True) as service_fd:
            with host.lock(service_fd):
                yield


def stage_identity(value):
    return isinstance(value, str) and len(value) == 32 and all(c in "0123456789abcdef" for c in value)


def same_inode(path, info, service):
    service.path_checked(str(path))
    actual = path.lstat()
    return (actual.st_dev, actual.st_ino) == (info.st_dev, info.st_ino)


def storage_usage(base, service, host):
    """Admission cap без GC: completed stages и любые backups не удаляются."""
    count = total = 0
    for path in base.iterdir():
        if not path.name.startswith(PREFIX) or not stage_identity(path.name[len(PREFIX):]):
            continue
        service.directories(path, host, owned=True)
        count += 1
        if count > MAX_STAGES:
            fail("stage_capacity")
        for index, child in enumerate(path.iterdir()):
            if index >= MAX_STAGE_FILES:
                fail("stage_capacity")
            info = service.regular(child, host)
            if info.st_nlink != 1:
                fail("unsafe_update_file")
            total += info.st_size
        if total > MAX_STORAGE_BYTES:
            fail("stage_capacity")
    return count, total


def present(path):
    try:
        path.lstat()
        return True
    except FileNotFoundError:
        return False


def journal_present(base):
    return present(base / JOURNAL)


def pending_stage(base, service, host):
    path = base / PENDING
    if not present(path):
        return None
    def distinct(pairs):
        result = {}
        for key, item in pairs:
            if key in result:
                fail("invalid_pending_update")
            result[key] = item
        return result
    value = json.loads(read(path, service, host, 1024), object_pairs_hook=distinct)
    if (not isinstance(value, dict) or set(value) != {"schema", "stage_id", "manifest_sha256", "target_version"}
            or type(value["schema"]) is not int or value["schema"] != 1
            or not stage_identity(value["stage_id"]) or not digest(value["manifest_sha256"])
            or not isinstance(value["target_version"], str)):
        fail("invalid_pending_update")
    parts = value["target_version"].split(".")
    if len(parts) != 3 or any(not 1 <= len(p) <= 6 or not p.isascii() or not p.isdecimal()
                             or len(p) > 1 and p.startswith("0") for p in parts):
        fail("invalid_pending_update")
    return value["stage_id"]


def _reclaim_incomplete(base, update_fd, service, host):
    protected = pending_stage(base, service, host)
    targets = []
    for target in base.iterdir():
        identity = target.name[len(PREFIX):] if target.name.startswith(PREFIX) else ""
        if not stage_identity(identity):
            continue
        targets.append((identity, target))
        if len(targets) > MAX_STAGES:
            fail("stage_capacity")
    for identity, target in targets:
        service.directories(target, host, owned=True)
        if identity == protected or present(target / COMPLETE):
            continue
        marker = target / "owner.json"
        if not present(marker):
            continue
        if read(marker, service, host, 256) != encoded({"schema": 2, "id": identity}):
            continue  # schema1/unmarked/truncated owner не доказывает incomplete.
        if not _cleanup_unfinished(base, identity, target.lstat(), service, host, update_fd):
            fail("update_cleanup_required")


def _cleanup_unfinished(base, identity, owned, service, host, update_fd=None):
    """Только root inode, созданный этим stage вызовом; ни одного backup/GC."""
    try:
        if update_fd is None or not stage_identity(identity):
            return False
        check_update_lock(base, update_fd, service, host)
        target = base / (PREFIX + identity)
        if target.parent != base or not same_inode(target, owned, service):
            return False
        service.directories(target, host, owned=True)
        if os.name == "posix" and stat.S_IMODE(target.lstat().st_mode) != 0o700:
            return False
        if (journal_present(base) or pending_stage(base, service, host) == identity
                or present(target / COMPLETE)):
            return False
        allowed = {"owner.json", "trusted.json", COMPLETE_TEMP, *FILES.values()}
        entries = []
        for child in target.iterdir():
            if child.name not in allowed:
                return False
            info = service.regular(child, host, private=True)
            if info.st_nlink != 1:
                return False
            entries.append((child, info))
        # При interrupted reclaim ownership остаётся до удаления payload.
        entries.sort(key=lambda entry: entry[0].name == "owner.json")
        for child, info in entries:
            check_update_lock(base, update_fd, service, host)
            if not same_inode(target, owned, service) or not same_inode(child, info, service):
                return False
            child.unlink()
        if not same_inode(target, owned, service):
            return False
        check_update_lock(base, update_fd, service, host)
        target.rmdir()
        sync_dir(base)
        return True
    except (OSError, ValueError, TypeError, service.ServiceError, UpdateError):
        return False


@contextlib.contextmanager
def cold_window(cfg, base, service, host, reservation=None):
    if reservation is not None:
        validate = getattr(host, "validate_port_reservation", None)
        if not callable(validate) or not validate(cfg, reservation):
            fail("listener_ambiguous")
        yield reservation
        return
    supported = all(callable(getattr(host, name, None)) for name in
                    ("reserve_port", "validate_port_reservation", "managed_update_processes"))
    if not supported or host.alive(service.saved_pid(base, host)):
        yield None
        return
    owned = host.reserve_port(cfg)
    if owned is None:
        yield None
        return
    try:
        if not host.validate_port_reservation(cfg, owned):
            fail("listener_ambiguous")
        yield owned
    finally:
        owned.close()


def cold(cfg, base, service, host, reservation=None):
    """Консервативный metadata gate; неоднозначность никогда не разрешает замену.

    PID-файл сам по себе не доказывает отсутствие orphan server/core. POSIX host
    проверяет inode исполняемых файлов, не argv/env. Без reservation другой Python
    того же interpreter блокирует замену как ambiguous. При удерживаемом порте
    managed launchers ограждены bind-before-core и обоими locks. Внешние процессы,
    не соблюдающие оба lock, нельзя атомарно оградить этим протоколом.
    """
    if reservation is not None:
        validate = getattr(host, "validate_port_reservation", None)
        scan = getattr(host, "managed_update_processes", None)
        if not callable(validate) or not callable(scan) or not validate(cfg, reservation):
            return "ambiguous"
        if host.alive(service.saved_pid(base, host)):
            return "deferred_legacy"
        status = scan(cfg, reservation)
        if status == "alive":
            return "deferred_legacy"
        return "absent" if status == "absent" and validate(cfg, reservation) else "ambiguous"
    if host.alive(service.saved_pid(base, host)):
        return "deferred_legacy"
    status = host.update_processes(cfg)
    if status == "alive":
        return "deferred_legacy"
    if status != "absent" or host.port_used(cfg):
        return "ambiguous"
    return "absent"


def archive_members(raw, trust):
    import io
    with gzip.GzipFile(fileobj=io.BytesIO(raw)) as compressed:
        unpacked = compressed.read(LIMIT + 65537)
    if len(unpacked) > LIMIT + 65536:
        fail("invalid_archive")
    members, offset = {}, 0
    view = memoryview(unpacked)
    while unpacked[offset:offset + 512] != bytes(512):
        member = tarfile.TarInfo.frombuf(unpacked[offset:offset + 512], "utf8", "strict")
        if (member.name not in FILES.values() or member.name in members or not member.isfile()
                or member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE)
                or member.size != trust["files"][member.name]["size"]):
            fail("invalid_archive")
        offset += 512
        contents = view[offset:offset + member.size]
        if len(contents) != member.size or sha(contents) != trust["files"][member.name]["sha256"]:
            fail("member_mismatch")
        members[member.name] = contents
        offset += (member.size + 511) // 512 * 512
    if (set(members) != set(FILES.values()) or len(unpacked) - offset < 1024
            or len(unpacked) % 512 or any(unpacked[offset:])):
        fail("invalid_archive")
    return members


def stage(base, archive, private_descriptor, service, host=None):
    host = host or service.Host()
    base = Path(base)
    try:
        service.directories(base, host, owned=True)
        trust = trusted_descriptor(Path(private_descriptor), service, host)
        raw = read(Path(archive), service, host)
        if len(raw) != trust["asset_size"] or sha(raw) != trust["asset_sha256"]:
            fail("asset_mismatch")
        members = archive_members(raw, trust)
        with update_lock(base, service, host) as update_fd:
            if journal_present(base):
                fail("update_recovery_required")
            _reclaim_incomplete(base, update_fd, service, host)
            count, used = storage_usage(base, service, host)
            identity = uuid.uuid4().hex
            marker = encoded({"schema": 2, "id": identity})
            descriptor = encoded(trust)
            completion = encoded({"schema": 1, "id": identity, "manifest_sha256": trust["manifest_sha256"]})
            needed = sum(map(len, members.values())) + len(marker) + len(descriptor) + len(completion)
            if count >= MAX_STAGES or used + needed > MAX_STORAGE_BYTES:
                fail("stage_capacity")
            target = base / (PREFIX + identity)
            target.mkdir(mode=0o700)
            try:
                owned = target.lstat()
            except OSError:
                fail("update_cleanup_required")
            complete = False
            try:
                create(target / "owner.json", marker)
                create(target / "trusted.json", descriptor)
                for name, contents in members.items():
                    create(target / name, contents)
                sync_dir(target)
                create(target / COMPLETE_TEMP, completion)
                sync_dir(target)
                os.replace(target / COMPLETE_TEMP, target / COMPLETE)
                complete = True
                sync_dir(target)
                sync_dir(base)
            finally:
                if not complete and not _cleanup_unfinished(base, identity, owned, service, host, update_fd):
                    fail("update_cleanup_required")
            return {"state": "staged", "stage_id": identity}
    except (UpdateError, service.ServiceError) as error:
        return {"state": "error", "error": str(error)}
    except (OSError, EOFError, ValueError, TypeError, KeyError, tarfile.TarError):
        return {"state": "error", "error": "update_io"}


def backup_tuple(path, service, host):
    """Проверка полного backup до первой замены: три module + descriptor."""
    record = json.loads(read(path / "backup.json", service, host, 16384))
    if (not isinstance(record, dict) or set(record) != {"schema", "hashes"}
            or type(record["schema"]) is not int or record["schema"] != 1):
        fail("invalid_backup")
    if not isinstance(record["hashes"], dict) or set(record["hashes"]) != {*FILES.values(), "service.json"}:
        fail("invalid_backup")
    result = {}
    for name, expected in record["hashes"].items():
        if not digest(expected):
            fail("invalid_backup")
        result[name] = read(path / ("old-" + name), service, host)
        if sha(result[name]) != expected:
            fail("backup_mismatch")
    return result


def clear_interrupted(path, service, host, backups=True):
    """Прерванная замена оставляет в stage свой backup и временные файлы. Под locks и без
    journal текущий tuple цел, поэтому backup пишется заново; иначе каждый повтор упирается
    в O_EXCL или в лимит места, и обновление не проходит уже никогда."""
    owned = {"backup.json", *("old-" + name for name in (*FILES.values(), "service.json"))} if backups else set()
    stale = [child for child in path.iterdir() if child.name in owned
             or child.name.startswith("replace-") and stage_identity(child.name[len("replace-"):])]
    for child in stale:
        if service.regular(child, host).st_nlink != 1:
            fail("unsafe_update_file")
        child.unlink()
    if stale:
        sync_dir(path)


def replace_tuple(base, path, values, service, host):
    for name, raw in values.items():
        target = base / name
        service.regular(target, host, private=name == "service.json")
        # Новый temporary принадлежит этой операции. Старый backup не расходуется.
        temp = path / ("replace-" + uuid.uuid4().hex)
        _, used = storage_usage(base, service, host)
        if used + len(raw) > MAX_STORAGE_BYTES:
            fail("stage_capacity")
        owned = []
        try:
            create(temp, raw, 0o700 if name == "henia-core" else 0o600, created=owned.append)
            os.replace(temp, target)
            sync_dir(base)
        finally:
            if owned and (temp.exists() or temp.is_symlink()):
                info = service.regular(temp, host)
                if info.st_nlink != 1 or not same_inode(temp, owned[0], service):
                    fail("update_cleanup_required")
                temp.unlink()


def recover_locked(base, origin, port, service, host, reservation=None):
    journal = base / JOURNAL
    if not journal.exists() and not journal.is_symlink():
        return {"state": "clean"}
    record = json.loads(read(journal, service, host, 1024))
    if (not isinstance(record, dict) or set(record) != {"schema", "stage_id"}
            or type(record["schema"]) is not int or record["schema"] != 1):
        fail("invalid_journal")
    path = stage_path(base, record["stage_id"], service, host)
    values = backup_tuple(path, service, host)
    old = json.loads(values["service.json"])
    # Не load_config: текущий tuple может быть частично заменён.
    # Старый descriptor фиксирует gate, но не разрешает новых путей записи.
    if (not isinstance(old, dict) or old.get("origin") != origin or old.get("port") != port
            or old.get("core") != str(base / "henia-core")
            or old.get("server") != str(base / "office_server.py")
            or old.get("bridge") != str(base / "office_bridge.py")):
        fail("invalid_backup")
    service.validate_config(base, old, origin, port, host, verify_hashes=False)
    if any(sha(values[name]) != old["sha256"][role] for role, name in FILES.items()):
        fail("backup_mismatch")
    trust = trusted_descriptor(path / "trusted.json", service, host)
    if old["sha256"]["core"] not in trust["compatibility"]["allowed_old_core_sha256"]:
        fail("incompatible_old_core")
    with cold_window(old, base, service, host, reservation) as proof:
        status = cold(old, base, service, host, proof)
        if status != "absent":
            return {"state": status}
        clear_interrupted(path, service, host, backups=False)
        replace_tuple(base, path, values, service, host)
        service.load_config(base, origin, port, host)
        journal.unlink()
        sync_dir(base)
        return {"state": "recovered"}


def recover(base, origin, port, service, host=None):
    host = host or service.Host()
    base = Path(base)
    try:
        with locks(base, service, host):
            return recover_locked(base, origin, port, service, host)
    except (UpdateError, service.ServiceError) as error:
        return {"state": "error", "error": str(error)}
    except (OSError, ValueError, TypeError, KeyError):
        return {"state": "error", "error": "recovery_required"}


def activate(base, identity, origin, service, host=None, port=41871):
    host = host or service.Host()
    base = Path(base)
    try:
        with locks(base, service, host):
            recovered = recover_locked(base, origin, port, service, host)
            if recovered["state"] not in ("clean", "recovered"):
                return recovered
            cfg = service.load_config(base, origin, port, host)
            with cold_window(cfg, base, service, host) as reservation:
                status = cold(cfg, base, service, host, reservation)
                if status != "absent":
                    return {"state": status}
                path = stage_path(base, identity, service, host)
                trust = trusted_descriptor(path / "trusted.json", service, host)
                if cfg["sha256"]["core"] not in trust["compatibility"]["allowed_old_core_sha256"]:
                    fail("incompatible_old_core")
                clear_interrupted(path, service, host)
                values = {}
                for role, name in FILES.items():
                    raw = read(path / name, service, host)
                    if len(raw) != trust["files"][name]["size"] or sha(raw) != trust["files"][name]["sha256"]:
                        fail("member_mismatch")
                    values[name] = raw
                candidate = dict(cfg, sha256={role: trust["files"][name]["sha256"] for role, name in FILES.items()})
                values["service.json"] = encoded(candidate)
                old = {}
                remaining = LIMIT
                for name in FILES.values():
                    old[name] = read(base / name, service, host, limit=remaining, private=False)
                    remaining -= len(old[name])
                old["service.json"] = read(base / "service.json", service, host, 16384)
                backup = encoded({"schema": 1, "hashes": {name: sha(raw) for name, raw in old.items()}})
                _, used = storage_usage(base, service, host)
                # Резерв для полного rollback temp остаётся до удаления journal.
                reserve = max(map(len, (*old.values(), *values.values())))
                if used + sum(map(len, old.values())) + len(backup) + reserve > MAX_STORAGE_BYTES:
                    fail("stage_capacity")
                status = cold(cfg, base, service, host, reservation)
                if status != "absent":
                    return {"state": status}
                # Записи backup O_EXCL: повторное использование уже активированного stage запрещено.
                for name, raw in old.items():
                    create(path / ("old-" + name), raw)
                create(path / "backup.json", backup)
                sync_dir(path)
                if service.load_config(base, origin, port, host) != cfg:
                    fail("config_changed")
                status = cold(cfg, base, service, host, reservation)
                if status != "absent":
                    return {"state": status}
                create(base / JOURNAL, encoded({"schema": 1, "stage_id": identity}))
                sync_dir(base)
                replace_tuple(base, path, values, service, host)
                service.load_config(base, origin, port, host)
                (base / JOURNAL).unlink()
                sync_dir(base)
                return {"state": "activated", "stage_id": identity}
    except (UpdateError, service.ServiceError) as error:
        return {"state": "error", "error": str(error)}
    except (OSError, ValueError, TypeError, KeyError):
        return {"state": "error", "error": "update_io"}


def rollback(base, identity, origin, service, host=None, port=41871):
    """Только cold rollback файлов; caller отдельно доказывает остановку кандидата."""
    host = host or service.Host()
    base = Path(base)
    try:
        with locks(base, service, host):
            if (base / JOURNAL).exists() or (base / JOURNAL).is_symlink():
                return recover_locked(base, origin, port, service, host)
            cfg = service.load_config(base, origin, port, host)
            with cold_window(cfg, base, service, host) as reservation:
                status = cold(cfg, base, service, host, reservation)
                if status != "absent":
                    return {"state": status}
                path = stage_path(base, identity, service, host)
                trust = trusted_descriptor(path / "trusted.json", service, host)
                values = backup_tuple(path, service, host)
                old = json.loads(values["service.json"])
                if (cfg["sha256"] != {role: trust["files"][name]["sha256"] for role, name in FILES.items()}
                        or {k: v for k, v in cfg.items() if k != "sha256"}
                        != {k: v for k, v in old.items() if k != "sha256"}):
                    fail("rollback_tuple_mismatch")
                _, used = storage_usage(base, service, host)
                if used + max(map(len, values.values())) > MAX_STORAGE_BYTES:
                    fail("stage_capacity")
                if service.load_config(base, origin, port, host) != cfg:
                    fail("config_changed")
                status = cold(cfg, base, service, host, reservation)
                if status != "absent":
                    return {"state": status}
                create(base / JOURNAL, encoded({"schema": 1, "stage_id": identity}))
                sync_dir(base)
                result = recover_locked(base, origin, port, service, host, reservation)
                return {"state": "rolled_back"} if result["state"] == "recovered" else result
    except (UpdateError, service.ServiceError) as error:
        return {"state": "error", "error": str(error)}
    except (OSError, ValueError, TypeError, KeyError):
        return {"state": "error", "error": "recovery_required"}
