"""Подготовка обновления и cold bootstrap из подписанного desktop. Не останавливает live candidate."""
import contextlib
import hashlib
import json
import itertools
import os
import signal
from pathlib import Path
import http.client
import re
import socket
import ssl
import time
import urllib.error
import urllib.request
import uuid

DOWNLOAD_PREFIX = ".office-download-"
PENDING = ".office-update-pending.json"
REJECTED = ".office-update-rejected.json"
COMMITTED = "committed.json"
UNACTIVATED_GRACE_SECONDS = 15 * 60

_DIAGNOSTIC_CODES = frozenset((
    "invalid_update_job", "invalid_update_origin", "candidate_rejected", "config_missing",
    "download_cache_full", "pending_downgrade", "pending_manifest_changed", "pending_stage_changed",
    "pending_stage_missing", "download_identity_changed", "download_owner_unavailable",
    "download_status", "download_timeout", "download_size", "download_write", "download_digest",
    "download_redirect", "stage_capacity", "stage_failed", "incompatible_old_core",
    "incompatible_schema_policy", "invalid_archive", "asset_mismatch", "member_mismatch",
    "unsafe_private_file", "unsafe_owner", "invalid_python", "invalid_directory", "lock_busy",
    "invalid_path", "symlink_path", "invalid_file", "file_changed", "invalid_config",
    "origin_mismatch", "port_mismatch", "invalid_bind", "path_outside_root",
    "installed_path_mismatch", "token_outside_base", "invalid_hash", "hash_mismatch",
    "unsafe_update_file", "update_file_changed", "update_write_failed", "invalid_trusted_descriptor",
    "invalid_stage", "unsafe_stage", "update_lock_changed", "invalid_pending_update",
    "update_cleanup_required", "invalid_update_metadata",
))


def _diagnostic_error(error, service, update):
    def number(name, value):
        if name == "os_error" and type(value) is int and -2147483648 <= value < 0:
            value &= 0xffffffff
        return {name: value} if type(value) is int and 0 <= value <= 4294967295 else {}
    if isinstance(error, urllib.error.HTTPError):
        return {"code": "http_error", **number("http_status", error.code)}
    if isinstance(error, urllib.error.URLError):
        if isinstance(error.reason, ssl.SSLCertVerificationError):
            return {"code": "tls_certificate", **number("os_error", error.reason.errno)}
        if isinstance(error.reason, ssl.SSLError):
            return {"code": "tls_error", **number("os_error", error.reason.errno)}
        if isinstance(error.reason, socket.gaierror):
            return {"code": "dns_error", **number("os_error", error.reason.errno)}
        if isinstance(error.reason, TimeoutError):
            return {"code": "url_timeout"}
        if isinstance(error.reason, OSError):
            return {"code": "url_os_error", **number("os_error", error.reason.errno)}
        return {"code": "url_error"}
    if isinstance(error, TimeoutError):
        return {"code": "timeout"}
    if isinstance(error, ssl.SSLCertVerificationError):
        return {"code": "tls_certificate", **number("os_error", error.errno)}
    if isinstance(error, ssl.SSLError):
        return {"code": "tls_error", **number("os_error", error.errno)}
    if isinstance(error, socket.gaierror):
        return {"code": "dns_error", **number("os_error", error.errno)}
    if isinstance(error, OSError):
        return {"code": "os_error", **number("os_error", error.errno)}
    if isinstance(error, (service.ServiceError, update.UpdateError, ValueError)):
        code = error.args[0] if len(error.args) == 1 else None
        if isinstance(code, str) and code in _DIAGNOSTIC_CODES:
            return {"code": code}
    return {"code": "other"}


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        raise ValueError("download_redirect")


def safe_id(value):
    return isinstance(value, str) and len(value) == 32 and all(c in "0123456789abcdef" for c in value)


def release(value):
    if not isinstance(value, str):
        return None
    parts = value.split(".")
    if len(parts) != 3 or any(not p or len(p) > 6 or not p.isascii() or not p.isdecimal() or (len(p) > 1 and p[0] == "0") for p in parts):
        return None
    return tuple(map(int, parts))


@contextlib.contextmanager
def update_lock(base, service, host):
    with service.private_file(base / "update.lock", host, os.O_RDWR, create=True) as fd:
        with host.lock(fd):
            info = service.regular(base / "update.lock", host, private=True)
            actual = os.fstat(fd)
            if (info.st_dev, info.st_ino) != (actual.st_dev, actual.st_ino):
                raise ValueError("update_lock_changed")
            yield fd


def strict_json(raw):
    def distinct(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError("invalid_update_metadata")
            result[key] = value
        return result
    return json.loads(raw, object_pairs_hook=distinct)


def tuple_digest(cfg, update):
    return hashlib.sha256(update.encoded(cfg)).hexdigest()


def receipt(value, cfg, update):
    return {"schema": 1, "stage_id": value["stage_id"], "manifest_sha256": value["manifest_sha256"],
            "target_version": value["target_version"], "tuple_sha256": tuple_digest(cfg, update)}


def committed_stage(base, stage_id, cfg, service, update, host):
    root = base / (update.PREFIX + stage_id)
    service.directories(root, host, owned=True)
    if not update.present(root / COMMITTED):
        return None
    value = strict_json(update.read(root / COMMITTED, service, host, 1024))
    fields = {"schema", "stage_id", "manifest_sha256", "target_version", "tuple_sha256"}
    if (not isinstance(value, dict) or set(value) != fields or type(value["schema"]) is not int or value["schema"] != 1
            or value["stage_id"] != stage_id or not update.digest(value["manifest_sha256"])
            or not update.digest(value["tuple_sha256"]) or release(value["target_version"]) is None):
        raise ValueError("stage_capacity")
    # Legacy/неизвестное поколение не становится GC-eligible из-за одного receipt.
    if update.read(root / "owner.json", service, host, 256) != update.encoded({"schema": 2, "id": stage_id}):
        return None
    trust = update.trusted_descriptor(root / "trusted.json", service, host)
    checked_stage(base, value, trust, service, update, host)
    candidate = dict(cfg, sha256={key: trust["files"][name]["sha256"] for key, name in update.FILES.items()})
    if tuple_digest(candidate, update) != value["tuple_sha256"]:
        raise ValueError("stage_capacity")
    allowed = {"owner.json", "trusted.json", update.COMPLETE, COMMITTED, *update.FILES.values()}
    backups = {"backup.json", "old-service.json", *("old-" + name for name in update.FILES.values())}
    entries = {}
    for child in root.iterdir():
        if child.name not in allowed | backups:
            raise ValueError("stage_capacity")
        entries[child.name] = service.regular(child, host, private=True)
    found = entries.keys() & backups
    if found:
        if found != backups:
            raise ValueError("stage_capacity")
        old = update.backup_tuple(root, service, host)
        previous = strict_json(old["service.json"])
        service.validate_config(base, previous, cfg["origin"], cfg["port"], host, verify_hashes=False)
        if ({k: v for k, v in previous.items() if k != "sha256"} != {k: v for k, v in cfg.items() if k != "sha256"}
                or any(hashlib.sha256(old[name]).hexdigest() != previous["sha256"][key] for key, name in update.FILES.items())
                or previous["sha256"]["core"] not in trust["compatibility"]["allowed_old_core_sha256"]):
            raise ValueError("stage_capacity")
    return {"id": stage_id, "value": value, "root": root, "inode": root.lstat(), "entries": entries}


def candidate_reserve(base, cfg, trust, target_version, service, update, host):
    if trust is None:
        return 0
    zero = "0" * 32
    pointer = {"stage_id": zero, "manifest_sha256": trust["manifest_sha256"], "target_version": target_version}
    sizes = [service.regular(Path(cfg[name]), host).st_size for name in update.FILES]
    if sum(sizes) > update.LIMIT:
        raise ValueError("stage_capacity")
    raw = update.read(base / "service.json", service, host, 16384)
    old_backup = {name: cfg["sha256"][key] for key, name in update.FILES.items()}
    old_backup["service.json"] = "0" * 64
    candidate = dict(cfg, sha256={key: trust["files"][name]["sha256"] for key, name in update.FILES.items()})
    new_sizes = [item["size"] for item in trust["files"].values()]
    stage = sum(new_sizes) + len(update.encoded(trust)) + len(update.encoded({"schema": 2, "id": zero}))
    stage += len(update.encoded({"schema": 1, "id": zero, "manifest_sha256": trust["manifest_sha256"]}))
    stage += len(update.encoded(receipt(pointer, candidate, update)))
    return (stage + sum(sizes) + len(raw) + len(update.encoded({"schema": 1, "hashes": old_backup}))
            + max(*sizes, *new_sizes, len(raw), len(update.encoded(candidate))))


def discard_unactivated(base, service, update, host, fd, protected):
    """A stage that was prepared and never activated (replaced by a newer one, or left waiting)
    holds nothing a rollback needs and can be downloaded again. Without this they fill the stage
    limit for good. A stage with a backup or a receipt, the pending one and a fresh one (another
    client may be about to publish it) are left alone."""
    expected = {"owner.json", "trusted.json", update.COMPLETE, *update.FILES.values()}
    for root in list(base.iterdir()):
        identity = root.name[len(update.PREFIX):] if root.name.startswith(update.PREFIX) else ""
        if not safe_id(identity) or identity == (protected or {}).get("stage_id"):
            continue
        service.directories(root, host, owned=True)
        owned = root.lstat()
        if {child.name for child in root.iterdir()} != expected:
            continue
        try:
            if update.read(root / "owner.json", service, host, 256) != update.encoded({"schema": 2, "id": identity}):
                continue
            update.stage_path(base, identity, service, host)
            entries = {name: service.regular(root / name, host, private=True) for name in expected}
        except (update.UpdateError, service.ServiceError, ValueError):
            continue
        if (any(info.st_nlink != 1 for info in entries.values())
                or time.time() - entries[update.COMPLETE].st_mtime < UNACTIVATED_GRACE_SECONDS):
            continue
        # Completion and owner go last, so an interrupted removal stays recognizable.
        for name in sorted(expected, key=lambda name: {update.COMPLETE: 1, "owner.json": 2}.get(name, 0)):
            update.check_update_lock(base, fd, service, host)
            if not update.same_inode(root, owned, service) or not update.same_inode(root / name, entries[name], service):
                raise ValueError("stage_capacity")
            (root / name).unlink()
        root.rmdir()
        update.sync_dir(base)


def retain_committed_locked(base, cfg, service, update, host, fd, trust=None, target_version=None):
    """Committed retention: uncommitted/schema1 и active refs сохраняются."""
    update.check_update_lock(base, fd, service, host)
    if update.journal_present(base):
        raise ValueError("stage_capacity")
    # Делегировать существующий V3 orphan-reclaim, не вводя TTL completed candidates.
    update._reclaim_incomplete(base, fd, service, host)
    protected = pending(base, service, update, host)
    discard_unactivated(base, service, update, host, fd, protected)
    stages = []
    for root in base.iterdir():
        if not root.name.startswith(update.PREFIX) or not safe_id(root.name[len(update.PREFIX):]):
            continue
        service.directories(root, host, owned=True)
        stages.append(root.name[len(update.PREFIX):])
        if len(stages) > update.MAX_STAGES:
            raise ValueError("stage_capacity")
    catalog = [entry for identity in stages if (entry := committed_stage(base, identity, cfg, service, update, host)) is not None]
    groups = {}
    for entry in catalog:
        groups.setdefault(release(entry["value"]["target_version"]), []).append(entry)
    canonical = []
    for group in groups.values():
        if len({(entry["value"]["tuple_sha256"], entry["value"]["manifest_sha256"]) for entry in group}) != 1:
            raise ValueError("stage_capacity")
        canonical.append(min(group, key=lambda entry: (entry["id"] != (protected or {}).get("stage_id"), entry["id"])))
    current = [entry for entry in canonical if entry["value"]["tuple_sha256"] == tuple_digest(cfg, update)]
    if catalog and len(current) != 1:
        raise ValueError("stage_capacity")
    keep = {entry["id"] for entry in current}
    if protected:
        keep.add(protected["stage_id"])
    ordered = sorted(catalog, key=lambda item: (release(item["value"]["target_version"]), item["id"]), reverse=True)
    if current and any(release(entry["value"]["target_version"]) > release(current[0]["value"]["target_version"]) for entry in canonical):
        raise ValueError("stage_capacity")
    previous = max((entry for entry in canonical if current and entry["id"] != current[0]["id"]),
                   key=lambda entry: release(entry["value"]["target_version"]), default=None)
    if previous:
        keep.add(previous["id"])
    _, used = update.storage_usage(base, service, host)
    reserve = candidate_reserve(base, cfg, trust, target_version, service, update, host)
    removed = set()
    def discard(entry):
        nonlocal used
        update.check_update_lock(base, fd, service, host)
        if (update.journal_present(base) or pending(base, service, update, host) != protected
                or service.load_config(base, cfg["origin"], cfg["port"], host) != cfg):
            raise ValueError("stage_capacity")
        checked = committed_stage(base, entry["id"], cfg, service, update, host)
        if checked is None or not update.same_inode(entry["root"], entry["inode"], service):
            raise ValueError("stage_capacity")
        if protected and entry["id"] == protected["stage_id"] or entry in current:
            raise ValueError("stage_capacity")
        # Completion/owner исчезают только после payload и полного backup.
        names = sorted(checked["entries"], key=lambda name: (name in (COMMITTED, update.COMPLETE, "owner.json"),
                       {COMMITTED: 0, update.COMPLETE: 1, "owner.json": 2}.get(name, 0)))
        for name in names:
            update.check_update_lock(base, fd, service, host)
            path = entry["root"] / name
            info = checked["entries"][name]
            if not update.same_inode(entry["root"], entry["inode"], service) or not update.same_inode(path, info, service):
                raise ValueError("stage_capacity")
            service.regular(path, host, private=True)
            path.unlink()
        update.check_update_lock(base, fd, service, host)
        entry["root"].rmdir()
        update.sync_dir(base)
        used -= sum(info.st_size for info in checked["entries"].values())
        removed.add(entry["id"])
    for entry in reversed(ordered):
        if entry["id"] not in keep:
            discard(entry)
    if previous and used + reserve > update.MAX_STORAGE_BYTES and previous["id"] != (protected or {}).get("stage_id"):
        discard(previous)
    if used + reserve > update.MAX_STORAGE_BYTES or trust is not None and len(stages) - len(removed) >= update.MAX_STAGES:
        raise ValueError("stage_capacity")
    return removed


def process_start(pid):
    try:
        text = (Path("/proc") / str(pid) / "stat").read_text()
        return text[text.rfind(")") + 2:].split()[19]
    except (OSError, IndexError):
        return None


def cleanup_download(path, identity, service, host, expected=None):
    """Удаляются только фиксированные листья своего private каталога, без обхода ссылок."""
    service.directories(path, host, owned=True)
    info = path.lstat()
    if expected is not None and (info.st_dev, info.st_ino) != expected:
        raise ValueError("download_identity_changed")
    if expected is None:
        service.regular(path / "owner.json", host, private=True)
        with (path / "owner.json").open("rb") as stream:
            owner = json.loads(stream.read(1025))
    else:
        owner = {"id": identity}
    if owner.get("id") != identity or path.name != DOWNLOAD_PREFIX + identity:
        raise ValueError("download_identity_changed")
    names = {entry.name for entry in path.iterdir()}
    if not names <= {"owner.json", "asset.tar.gz", "trusted.json"}:
        raise ValueError("download_identity_changed")
    for name in names:
        service.regular(path / name, host, private=True)
    for name in names:
        (path / name).unlink()
    path.rmdir()


def reclaim_downloads(base, service, update, host):
    entries = list(itertools.islice(base.iterdir(), 257))
    if len(entries) > 256:
        raise ValueError("download_cache_full")
    active = 0
    for path in entries:
        if not path.name.startswith(DOWNLOAD_PREFIX):
            continue
        identity = path.name[len(DOWNLOAD_PREFIX):]
        if not safe_id(identity):
            raise ValueError("download_cache_ambiguous")
        service.directories(path, host, owned=True)
        owner = json.loads(update.read(path / "owner.json", service, host, 1024))
        if (not isinstance(owner, dict) or set(owner) != {"schema", "id", "pid", "start"}
                or type(owner["schema"]) is not int or owner["schema"] != 1 or owner["id"] != identity or type(owner["pid"]) is not int
                or owner["pid"] < 1 or not isinstance(owner["start"], str)):
            raise ValueError("download_cache_ambiguous")
        current = process_start(owner["pid"])
        if current is None and host.alive(owner["pid"]):
            raise ValueError("download_cache_ambiguous")
        if current is not None and current == owner["start"]:
            active += 1
        else:
            cleanup_download(path, identity, service, host)
    if active >= 2:
        raise ValueError("download_cache_full")


def pending(base, service, update, host):
    path = base / PENDING
    if not path.exists() and not path.is_symlink():
        return None
    value = strict_json(update.read(path, service, host, 1024))
    if (not isinstance(value, dict) or set(value) != {"schema", "stage_id", "manifest_sha256", "target_version"}
            or type(value["schema"]) is not int or value["schema"] != 1 or not safe_id(value["stage_id"])
            or not update.digest(value["manifest_sha256"]) or release(value["target_version"]) is None):
        raise ValueError("invalid_pending_update")
    return value


def checked_stage(base, pointer, trust, service, update, host):
    if not safe_id(pointer.get("stage_id")):
        raise ValueError("pending_stage_changed")
    expected = base / (update.PREFIX + pointer["stage_id"])
    try:
        original = expected.lstat()
    except FileNotFoundError:
        raise ValueError("pending_stage_missing") from None
    if pointer["manifest_sha256"] != trust["manifest_sha256"]:
        raise ValueError("pending_manifest_changed")
    stage = update.stage_path(base, pointer["stage_id"], service, host)
    if update.trusted_descriptor(stage / "trusted.json", service, host) != trust:
        raise ValueError("pending_manifest_changed")
    for name, metadata in trust["files"].items():
        raw = update.read(stage / name, service, host)
        if len(raw) != metadata["size"] or hashlib.sha256(raw).hexdigest() != metadata["sha256"]:
            raise ValueError("pending_stage_changed")
    if not update.same_inode(stage, original, service):
        raise ValueError("pending_stage_changed")
    return stage


def publish_pending(base, value, trust, service, update, host):
    with update_lock(base, service, host):
        existing = pending(base, service, update, host)
        if existing:
            if release(existing["target_version"]) > release(value["target_version"]):
                raise ValueError("pending_downgrade")
            if existing["target_version"] == value["target_version"] and existing["manifest_sha256"] != value["manifest_sha256"]:
                raise ValueError("pending_manifest_changed")
        checked_stage(base, value, trust, service, update, host)
        temporary = base / (".office-pending-" + uuid.uuid4().hex)
        try:
            update.create(temporary, update.encoded(value))
            os.replace(temporary, base / PENDING)
            update.sync_dir(base)
        finally:
            if temporary.exists():
                service.regular(temporary, host, private=True)
                temporary.unlink()


def stage_job(base, service, update, trust, target_version, identity, origin, asset_url, opener=None, clock=time.monotonic, host=None):
    """Trust поступает только от Rust verify; это не публичный RPC с verified=true."""
    base = Path(base)
    host = host or service.Host()
    directory = None
    owned = None
    diagnostic_stage = "cfg"
    diagnostic_http_status = None
    def diagnostic(error=None):
        return {"stage": diagnostic_stage, "process_id": os.getpid(),
                **({"http_status": diagnostic_http_status} if type(diagnostic_http_status) is int and 0 <= diagnostic_http_status <= 4294967295 else {}),
                **(_diagnostic_error(error, service, update) if error is not None else {"code": "ok"})}
    try:
        if not safe_id(identity) or release(target_version) is None:
            raise ValueError("invalid_update_job")
        if asset_url != "https://updates.henia.site/v1/files/" + target_version + "/office-runtime-linux-x86_64.tar.gz":
            raise ValueError("invalid_update_origin")
        cfg = service.load_config(base, origin, 41871, host)
        if rejected(base, service, update, host, trust, target_version):
            return {"state": "error", "error": "candidate_rejected", "diagnostic": diagnostic(ValueError("candidate_rejected"))}
        if all(cfg["sha256"][key] == trust["files"][name]["sha256"] for key, name in update.FILES.items()):
            return {"state": "current", "diagnostic": diagnostic()}
        diagnostic_stage = "pending"
        with update_lock(base, service, host):
            existing = pending(base, service, update, host)
            if existing and release(existing["target_version"]) > release(target_version):
                raise ValueError("pending_downgrade")
            if existing and existing["target_version"] == target_version:
                checked_stage(base, existing, trust, service, update, host)
                return {"state": "staged", "stage_id": existing["stage_id"], "diagnostic": diagnostic()}
            reclaim_downloads(base, service, update, host)
            start = process_start(os.getpid())
            if start is None:
                raise ValueError("download_owner_unavailable")
            directory = base / (DOWNLOAD_PREFIX + identity)
            directory.mkdir(mode=0o700)
            info = directory.lstat()
            owned = (info.st_dev, info.st_ino)
            update.create(directory / "owner.json", update.encoded({"schema": 1, "id": identity, "pid": os.getpid(), "start": start}))
        update.create(directory / "trusted.json", update.encoded(trust))
        verified = update.trusted_descriptor(directory / "trusted.json", service, host)
        opener = opener or urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
        deadline = clock() + 95
        archive = directory / "asset.tar.gz"
        diagnostic_stage = "download_write"
        fd = os.open(archive, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0), 0o600)
        try:
            request = urllib.request.Request(asset_url, headers={"Accept-Encoding": "identity", "User-Agent": "Henia-Office/" + target_version})
            diagnostic_stage = "download_open"
            with opener.open(request, timeout=5) as response:
                diagnostic_http_status = response.status
                if response.status != 200:
                    raise ValueError("download_status")
                size, digest = 0, hashlib.sha256()
                while True:
                    diagnostic_stage = "download_read"
                    if clock() >= deadline:
                        raise ValueError("download_timeout")
                    chunk = response.read1(65536)
                    if not chunk:
                        break
                    size += len(chunk)
                    if size > verified["asset_size"]:
                        raise ValueError("download_size")
                    diagnostic_stage = "download_hash"
                    digest.update(chunk)
                    view = memoryview(chunk)
                    while view:
                        diagnostic_stage = "download_write"
                        count = os.write(fd, view)
                        if count <= 0:
                            raise ValueError("download_write")
                        view = view[count:]
                diagnostic_stage = "download_hash"
                if size != verified["asset_size"] or digest.hexdigest() != verified["asset_sha256"]:
                    raise ValueError("download_digest")
                diagnostic_stage = "download_write"
                os.fsync(fd)
        finally:
            os.close(fd)
        # Другой клиент мог закончить ту же загрузку, пока шёл наш download.
        diagnostic_stage = "pending"
        with update_lock(base, service, host) as fd:
            existing = pending(base, service, update, host)
            if existing and existing["target_version"] == target_version:
                checked_stage(base, existing, trust, service, update, host)
                return {"state": "staged", "stage_id": existing["stage_id"], "diagnostic": diagnostic()}
            if existing and release(existing["target_version"]) > release(target_version):
                raise ValueError("pending_downgrade")
            cfg = service.load_config(base, origin, 41871, host)
            try:
                retain_committed_locked(base, cfg, service, update, host, fd, verified, target_version)
            except (OSError, ValueError, KeyError, TypeError, update.UpdateError, service.ServiceError):
                raise ValueError("stage_capacity") from None
        diagnostic_stage = "stage"
        result = update.stage(base, archive, directory / "trusted.json", service, host)
        if result.get("state") != "staged" or not safe_id(result.get("stage_id")):
            if result.get("error") in ("stage_capacity", "incompatible_old_core", "incompatible_schema_policy", "invalid_archive", "asset_mismatch", "member_mismatch"):
                return {"state": "error", "error": result["error"], "diagnostic": diagnostic(ValueError(result["error"]))}
            raise ValueError("stage_failed")
        diagnostic_stage = "publish"
        publish_pending(base, {"schema": 1, "stage_id": result["stage_id"], "manifest_sha256": trust["manifest_sha256"], "target_version": target_version}, trust, service, update, host)
        result["diagnostic"] = diagnostic()
        return result
    except (OSError, ValueError, KeyError, TypeError, update.UpdateError, service.ServiceError) as error:
        if str(error) in ("config_missing", "download_cache_full", "pending_downgrade", "pending_manifest_changed", "pending_stage_changed", "pending_stage_missing", "download_identity_changed", "stage_capacity"):
            return {"state": "error", "error": str(error), "diagnostic": diagnostic(error)}
        return {"state": "error", "error": "update_stage_failed", "diagnostic": diagnostic(error)}
    finally:
        if directory is not None and owned is not None:
            cleanup_download(directory, identity, service, host, owned)


def activate_pending(base, service, update, trust, target_version, origin, host=None):
    """Только cold activation под updater locks. Запуск и остановка здесь запрещены."""
    base = Path(base)
    host = host or service.Host()
    try:
        recovery = update.recover(base, origin, 41871, service, host)
        if recovery.get("state") not in ("clean", "recovered"):
            return recovery
        if rejected(base, service, update, host, trust, target_version):
            return {"state": "unsupported"}
        with update_lock(base, service, host):
            value = pending(base, service, update, host)
            if value is None:
                return {"state": "none"}
            if value["target_version"] != target_version or value["manifest_sha256"] != trust["manifest_sha256"]:
                return {"state": "unsupported"}
            checked_stage(base, value, trust, service, update, host)
            cfg = service.load_config(base, origin, 41871, host)
            if all(cfg["sha256"][key] == trust["files"][name]["sha256"] for key, name in update.FILES.items()):
                return {"state": "activated", "stage_id": value["stage_id"]}
        return update.activate(base, value["stage_id"], origin, service, host)
    except (OSError, ValueError, KeyError, TypeError, update.UpdateError, service.ServiceError):
        return {"state": "error", "error": "update_activation_failed"}


def local_rpc(cfg, token, operation, deadline):
    left = deadline - time.monotonic()
    if left <= 0:
        raise ValueError("readiness_timeout")
    connection = http.client.HTTPConnection("127.0.0.1", 41871, timeout=min(left, 2))
    try:
        connection.request("POST", "/rpc", json.dumps({"op": operation}),
                           {"Authorization": "Bearer " + token, "Origin": cfg["origin"], "Content-Type": "application/json"})
        response = connection.getresponse()
        if response.status != 200:
            raise ValueError("readiness_status")
        chunks = bytearray()
        while True:
            if time.monotonic() >= deadline:
                raise ValueError("readiness_timeout")
            chunk = response.read1(65536)
            if not chunk:
                break
            chunks.extend(chunk)
            if len(chunks) > 65536:
                raise ValueError("readiness_size")
        result = json.loads(chunks).get("result")
        if not isinstance(result, dict):
            raise ValueError("readiness_shape")
        return result
    finally:
        connection.close()


def finish_pending(base, service, update, trust, target_version, origin, host=None, rpc=local_rpc, stage_id=None):
    """Убирает только exact pending после доказанной readiness; никогда не останавливает candidate."""
    base = Path(base)
    host = host or service.Host()
    try:
        if not safe_id(stage_id):
            return False
        with update_lock(base, service, host):
            value = pending(base, service, update, host)
            if value is None or value["stage_id"] != stage_id or value["target_version"] != target_version or value["manifest_sha256"] != trust["manifest_sha256"]:
                return False
        cfg = service.load_config(base, origin, 41871, host)
        if not all(cfg["sha256"][key] == trust["files"][name]["sha256"] for key, name in update.FILES.items()):
            return False
        token = update.read(Path(cfg["token_file"]), service, host, 256).decode("ascii").strip()
        if not re.fullmatch(r"[A-Za-z0-9_-]{40,128}", token):
            return False
        deadline = time.monotonic() + 4
        info = rpc(cfg, token, "runtime_info", deadline)
        if (set(info) != {"api", "version", "diagnostics"} or type(info["api"]) is not int or info["api"] != 1
                or info["version"] != target_version or info["diagnostics"] is not True):
            return False
        if rpc(cfg, token, "status", deadline).get("running") is not True:
            return False
        with update_lock(base, service, host) as fd:
            value = pending(base, service, update, host)
            if value is None or value["stage_id"] != stage_id or value["target_version"] != target_version or value["manifest_sha256"] != trust["manifest_sha256"]:
                return False
            stage = checked_stage(base, value, trust, service, update, host)
            if service.load_config(base, origin, 41871, host) != cfg:
                return False
            update.check_update_lock(base, fd, service, host)
            raw = update.encoded(receipt(value, cfg, update))
            committed = stage / COMMITTED
            if update.present(committed):
                if update.read(committed, service, host, 1024) != raw:
                    return False
                with service.private_file(committed, host, os.O_RDWR) as receipt_fd:
                    os.fsync(receipt_fd)
            else:
                if update.storage_usage(base, service, host)[1] + len(raw) > update.MAX_STORAGE_BYTES:
                    return False
                update.create(committed, raw)
            update.sync_dir(stage)
            if pending(base, service, update, host) != value or service.load_config(base, origin, 41871, host) != cfg:
                return False
            checked_stage(base, value, trust, service, update, host)
            update.check_update_lock(base, fd, service, host)
            (base / PENDING).unlink()
            update.sync_dir(base)
            try:
                retain_committed_locked(base, cfg, service, update, host, fd)
            except (OSError, ValueError, KeyError, TypeError, update.UpdateError, service.ServiceError):
                pass  # READY commit не отменяется из-за cache GC; следующий stage покажет cap.
        return True
    except (OSError, ValueError, KeyError, TypeError, UnicodeError, update.UpdateError, service.ServiceError):
        return False


def rejected(base, service, update, host, trust, target_version):
    path = base / REJECTED
    if not path.exists() and not path.is_symlink():
        return False
    value = json.loads(update.read(path, service, host, 1024))
    if (not isinstance(value, dict) or set(value) != {"schema", "manifest_sha256", "target_version"}
            or type(value["schema"]) is not int or value["schema"] != 1
            or not update.digest(value["manifest_sha256"]) or release(value["target_version"]) is None):
        raise ValueError("invalid_rejected_update")
    return value["manifest_sha256"] == trust["manifest_sha256"] and value["target_version"] == target_version


def reject_after_rollback(base, service, update, trust, target_version, stage_id, host):
    with update_lock(base, service, host):
        value = pending(base, service, update, host)
        if value is None or value["stage_id"] != stage_id or value["manifest_sha256"] != trust["manifest_sha256"]:
            return
        temporary = base / (".office-pending-" + uuid.uuid4().hex)
        try:
            update.create(temporary, update.encoded({"schema": 1, "manifest_sha256": trust["manifest_sha256"], "target_version": target_version}))
            os.replace(temporary, base / REJECTED)
            update.sync_dir(base)
            (base / PENDING).unlink()
            update.sync_dir(base)
        finally:
            if temporary.exists():
                service.regular(temporary, host, private=True)
                temporary.unlink()


def stop_running(base, service, update, trust, target_version, host, proc=Path("/proc"), kill=os.kill, wait=15):
    """Stops the installed module on the owner's word, only when an update is prepared for it.
    The process is signalled only if it is this user's office_server.py of this very folder."""
    with update_lock(base, service, host):
        value = pending(base, service, update, host)
        if value is None or value["target_version"] != target_version or value["manifest_sha256"] != trust["manifest_sha256"]:
            return False
        checked_stage(base, value, trust, service, update, host)
    pid = service.saved_pid(base, host)
    if pid is None or not host.alive(pid):
        return False
    try:
        arguments = (proc / str(pid) / "cmdline").read_bytes().split(b"\0")
        mine = not hasattr(os, "getuid") or (proc / str(pid)).stat().st_uid == os.getuid()
    except OSError:
        return False
    if not mine or os.fsencode(str(base / "office_server.py")) not in arguments:
        return False
    kill(pid, signal.SIGTERM)
    deadline = time.monotonic() + wait
    while host.alive(pid) and time.monotonic() < deadline:
        time.sleep(0.2)
    return not host.alive(pid)


def bootstrap_update(base, service, update, trust, target_version, origin, host=None, rpc=local_rpc, restart=False):
    """Один connect: recovery, cold replace, bootstrap, readiness. Живой candidate не останавливается."""
    base = Path(base)
    host = host or service.Host()
    service.UPDATE_API = update
    if restart and trust is not None:
        try:
            stop_running(base, service, update, trust, target_version, host)
        except (OSError, ValueError, KeyError, TypeError, update.UpdateError, service.ServiceError):
            pass  # The module keeps running and the update stays prepared.
    preparation = activate_pending(base, service, update, trust, target_version, origin, host) if trust is not None else {"state": "none"}
    # bootstrap сам восстанавливает journal перед чтением потенциально смешанного tuple.
    response = service.bootstrap(base, origin, timeout=8, host=host, update=update)
    if preparation.get("state") != "activated":
        return response
    if response.get("state") in ("running", "started"):
        if finish_pending(base, service, update, trust, target_version, origin, host, rpc, preparation["stage_id"]):
            return {**response, "update_version": target_version}
        return response
    # rollback проверяет exact candidate tuple, PID/core absence и свободный порт под locks.
    rollback = update.rollback(base, preparation["stage_id"], origin, service, host)
    if rollback.get("state") == "rolled_back":
        reject_after_rollback(base, service, update, trust, target_version, preparation["stage_id"], host)
        return service.bootstrap(base, origin, timeout=8, host=host, update=update)
    return response
