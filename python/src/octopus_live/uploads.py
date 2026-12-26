"""Uploaded files (decision D43).

A route with `files:` takes `multipart/form-data`. Each file it takes is put
in the job's data as a descriptor, never as bytes:

    {"id": "...", "filename": "cat.png", "content_type": "image/png",
     "size": 48213, "sha256": "..."}

so the job store, the traces, the visualizer and replays hold what was
uploaded, not the file. A step reads the bytes with `file_bytes(f)` or opens
`file_path(f)`. The bytes are kept in a private temporary directory, in this
process, for the file's `keep` (an hour by default) or until the engine
closes, whichever comes first: a job that resumes later than that, or in
another process, finds the file gone (`UploadGone`).
"""

import atexit
import hashlib
import os
import re
import secrets
import shutil
import tempfile
import threading
import time
from dataclasses import dataclass
from typing import Any, Dict, List, Mapping, Optional, Union

from pydantic import BaseModel

__all__ = ["UploadedFile", "UploadGone", "file_bytes", "file_path", "discard_file"]

_ID = re.compile(r"^[0-9a-f]{32}$")
_CHUNK = 1024 * 1024


class UploadedFile(BaseModel):
    """An uploaded file's descriptor, for a typed activity's input model:
    `avatar: UploadedFile`. `file_bytes` and `file_path` take it, or the
    plain dict the data holds."""

    id: str
    filename: str
    content_type: str
    size: int
    sha256: str


class UploadGone(LookupError):
    """The file a descriptor names isn't kept any more: its `keep` ran out,
    the engine closed, it was discarded, or it was uploaded to another
    process. A 410: it isn't retried."""

    status_code = 410


class TooLarge(Exception):
    """A file, or the whole body, is over what the route takes."""


@dataclass
class _Entry:
    path: str
    owner: str
    sha256: str
    filename: str
    expires: float


class _Store:
    """The uploads of every engine in this process, by ID. Thread-safe:
    activities read files from the engine's threads."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._dir: Optional[str] = None
        self._entries: Dict[str, _Entry] = {}

    def _directory(self) -> str:
        if self._dir is None or not os.path.isdir(self._dir):
            # mkdtemp makes it 0700: only this user can list or read it.
            self._dir = tempfile.mkdtemp(prefix="octopus-uploads-")
        return self._dir

    def save(self, owner: str, source: Any, filename: str, content_type: str,
             max_size: int, keep: float) -> Dict[str, Any]:
        """Copies `source` (a file object) into the store and returns its
        descriptor. Raises `TooLarge` past `max_size` bytes, keeping nothing."""
        file_id = secrets.token_hex(16)
        with self._lock:
            self._sweep_locked()
            path = os.path.join(self._directory(), file_id)
        digest = hashlib.sha256()
        size = 0
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            with os.fdopen(fd, "wb") as out:
                while True:
                    chunk = source.read(_CHUNK)
                    if not chunk:
                        break
                    size += len(chunk)
                    if size > max_size:
                        raise TooLarge()
                    digest.update(chunk)
                    out.write(chunk)
        except BaseException:
            _unlink(path)
            raise
        sha = digest.hexdigest()
        with self._lock:
            self._entries[file_id] = _Entry(path, owner, sha, filename, time.monotonic() + keep)
        return {"id": file_id, "filename": filename, "content_type": content_type, "size": size, "sha256": sha}

    def path(self, descriptor: Any) -> str:
        file_id, sha, filename = _fields(descriptor)
        with self._lock:
            self._sweep_locked()
            entry = self._entries.get(file_id) if _ID.match(file_id) else None
            # The descriptor's hash must be the file's, so a descriptor made
            # up from an ID alone reads nothing.
            if entry is None or not sha or not secrets.compare_digest(sha, entry.sha256):
                raise UploadGone(
                    f"the uploaded file {filename!r} isn't kept any more: its `keep` ran out, the "
                    "engine closed, it was discarded, or it was uploaded to another process"
                )
            return entry.path

    def discard(self, descriptor: Any) -> None:
        file_id, _, _ = _fields(descriptor)
        with self._lock:
            entry = self._entries.pop(file_id, None)
        if entry is not None:
            _unlink(entry.path)

    def discard_owner(self, owner: str) -> None:
        with self._lock:
            gone = [k for k, e in self._entries.items() if e.owner == owner]
            entries = [self._entries.pop(k) for k in gone]
        for e in entries:
            _unlink(e.path)

    def _sweep_locked(self) -> None:
        now = time.monotonic()
        for k in [k for k, e in self._entries.items() if e.expires <= now]:
            _unlink(self._entries.pop(k).path)

    def _remove_all(self) -> None:
        with self._lock:
            self._entries.clear()
            directory, self._dir = self._dir, None
        if directory:
            shutil.rmtree(directory, ignore_errors=True)


def _unlink(path: str) -> None:
    try:
        os.unlink(path)
    except OSError:
        pass


def _fields(descriptor: Any):
    if isinstance(descriptor, Mapping):
        get = descriptor.get
    elif descriptor is not None and hasattr(descriptor, "id"):
        def get(key, default=None):
            return getattr(descriptor, key, default)
    else:
        raise TypeError(
            "expected an uploaded file's descriptor (the dict the job's data holds for it, "
            f"or an UploadedFile), got {type(descriptor).__name__}"
        )
    return str(get("id") or ""), str(get("sha256") or ""), str(get("filename") or "")


_store = _Store()
atexit.register(_store._remove_all)


def file_path(descriptor: Union[Mapping[str, Any], UploadedFile]) -> str:
    """The path of an uploaded file's bytes, for code that wants a file.
    Don't keep it past the step: the file goes when its `keep` runs out.
    Raises `UploadGone` if it isn't kept any more."""
    return _store.path(descriptor)


def file_bytes(descriptor: Union[Mapping[str, Any], UploadedFile]) -> bytes:
    """An uploaded file's bytes. Raises `UploadGone` if it isn't kept any
    more."""
    path = file_path(descriptor)
    try:
        with open(path, "rb") as f:
            return f.read()
    except FileNotFoundError:
        raise UploadGone(f"the uploaded file {_fields(descriptor)[2]!r} isn't kept any more") from None


def discard_file(descriptor: Union[Mapping[str, Any], UploadedFile]) -> None:
    """Deletes an uploaded file's bytes now, before its `keep` runs out.
    A file already gone is fine."""
    _store.discard(descriptor)


def parse_size(value: Any, where: str) -> int:
    """`max_size`: a number of bytes, or a number with KB, MB or GB (1024s)."""
    if isinstance(value, bool):
        raise ValueError(f"{where}: max_size must be bytes or a size such as 5MB, got {value!r}")
    if isinstance(value, int):
        n = value
    else:
        m = re.fullmatch(r"\s*(\d+(?:\.\d+)?)\s*(B|KB|MB|GB|KiB|MiB|GiB)?\s*", str(value), re.IGNORECASE)
        if not m:
            raise ValueError(f"{where}: max_size must be bytes or a size such as 5MB, got {value!r}")
        unit = (m.group(2) or "B").upper().replace("I", "")
        n = int(float(m.group(1)) * {"B": 1, "KB": 1024, "MB": 1024 ** 2, "GB": 1024 ** 3}[unit])
    if n <= 0:
        raise ValueError(f"{where}: max_size must be more than 0, got {value!r}")
    return n


def parse_duration(value: Any, where: str) -> float:
    """`keep`: seconds, or a number with s, m or h."""
    if isinstance(value, bool):
        raise ValueError(f"{where}: keep must be seconds or a time such as 30m, got {value!r}")
    if isinstance(value, (int, float)):
        n = float(value)
    else:
        m = re.fullmatch(r"\s*(\d+(?:\.\d+)?)\s*(s|m|h)?\s*", str(value), re.IGNORECASE)
        if not m:
            raise ValueError(f"{where}: keep must be seconds or a time such as 30m, got {value!r}")
        n = float(m.group(1)) * {"s": 1, "m": 60, "h": 3600}[(m.group(2) or "s").lower()]
    if n <= 0:
        raise ValueError(f"{where}: keep must be more than 0, got {value!r}")
    return n


def type_allowed(content_type: str, types: List[str]) -> bool:
    """Whether a part's declared type is one of `types` (`image/png`, or
    `image/*`). The type is what the client says; the bytes aren't checked."""
    if not types:
        return True
    ct = (content_type or "").split(";", 1)[0].strip().lower()
    for t in types:
        t = t.strip().lower()
        if t == ct or t == "*/*" or (t.endswith("/*") and ct.startswith(t[:-1])):
            return True
    return False
