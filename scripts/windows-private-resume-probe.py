#!/usr/bin/env python3
"""Qualify private Windows cache primitives only on throwaway local NTFS data."""
import csv
import ctypes as c
from ctypes import wintypes as w
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid

if os.name != "nt":
    raise SystemExit("This probe requires native Windows.")
import msvcrt

k32 = c.WinDLL("kernel32", use_last_error=True)
adv = c.WinDLL("advapi32", use_last_error=True)
INVALID = c.c_void_p(-1).value
READ_CONTROL = 0x00020000
GENERIC_WRITE = 0x40000000
DIRECTORY_AND_REPARSE = 0x02200000
SE_FILE_OBJECT = 1
OWNER_AND_DACL = 5
PROTECTED_DACL = 0x1000
SYSTEM = "S-1-5-18"
PHASES = ("partial", "ready", "linked")
MODES = ("inherited", "explicit")
PAYLOAD = b"exact disposable resume payload\n"


class SecurityAttrs(c.Structure):
    _fields_ = [
        ("length", w.DWORD), ("descriptor", c.c_void_p), ("inherit", w.BOOL)
    ]


class AclSize(c.Structure):
    _fields_ = [
        ("ace_count", w.DWORD), ("used_bytes", w.DWORD), ("unused_bytes", w.DWORD)
    ]


class Ace(c.Structure):
    _fields_ = [
        ("kind", c.c_ubyte), ("flags", c.c_ubyte), ("bytes", w.WORD),
        ("mask", w.DWORD), ("sid_start", w.DWORD),
    ]


def api(dll, name, output, *inputs):
    f = getattr(dll, name)
    f.argtypes = inputs
    f.restype = output
    return f


P = c.c_void_p
pp = c.POINTER(P)
pw = c.POINTER(w.LPWSTR)
pd = c.POINTER(w.DWORD)
create = api(k32, "CreateDirectoryW", w.BOOL, w.LPCWSTR, c.POINTER(SecurityAttrs))
open_file = api(k32, "CreateFileW", w.HANDLE, w.LPCWSTR, w.DWORD, w.DWORD,
                P, w.DWORD, w.DWORD, w.HANDLE)
close = api(k32, "CloseHandle", w.BOOL, w.HANDLE)
free = api(k32, "LocalFree", P, P)
flush = api(k32, "FlushFileBuffers", w.BOOL, w.HANDLE)
make_sd = api(adv, "ConvertStringSecurityDescriptorToSecurityDescriptorW",
              w.BOOL, w.LPCWSTR, w.DWORD, pp, pd)
sid_to_text = api(adv, "ConvertSidToStringSidW", w.BOOL, P, pw)
get_security = api(adv, "GetSecurityInfo", w.DWORD, w.HANDLE, w.DWORD, w.DWORD,
                   pp, pp, pp, pp, pp)
get_control = api(adv, "GetSecurityDescriptorControl", w.BOOL,
                  P, c.POINTER(w.WORD), pd)
get_acl = api(adv, "GetAclInformation", w.BOOL, P, P, w.DWORD, w.DWORD)
get_ace = api(adv, "GetAce", w.BOOL, P, w.DWORD, pp)
get_volume = api(k32, "GetVolumeInformationW", w.BOOL, w.LPCWSTR, w.LPWSTR,
                 w.DWORD, pd, pd, pd, w.LPWSTR, w.DWORD)


def checked(result):
    if not result:
        raise c.WinError(c.get_last_error())


def owner_sid():
    whoami = Path(os.environ["SystemRoot"]) / "System32" / "whoami.exe"
    output = subprocess.check_output([whoami, "/user", "/fo", "csv", "/nh"], text=True)
    rows = list(csv.reader(output.splitlines()))
    nonempty = [row for row in rows if row]
    assert len(nonempty) == 1 and len(nonempty[0]) == 2
    sid = nonempty[0][1]
    assert sid.startswith("S-1-") and all(x.isascii() and x.isdigit() for x in sid[2:].split("-"))
    return sid


@contextmanager
def private_attributes(sid, directory):
    security = P()
    flags = "OICI" if directory else ""
    sddl = f"O:{sid}D:P(A;{flags};FA;;;{sid})(A;{flags};FA;;;SY)"
    checked(make_sd(sddl, 1, c.byref(security), None))
    try:
        yield SecurityAttrs(c.sizeof(SecurityAttrs), security, False)
    finally:
        free(security)


def make_private(path, sid):
    with private_attributes(sid, directory=True) as attrs:
        checked(create(str(path), c.byref(attrs)))


@contextmanager
def new_payload(path, sid, mode):
    if mode == "inherited":
        with path.open("xb") as output:
            yield output
        return
    with private_attributes(sid, directory=False) as attrs:
        handle = open_file(str(path), GENERIC_WRITE | READ_CONTROL,
                           7, c.byref(attrs), 1, 0x80, None)
        if handle == INVALID:
            raise c.WinError(c.get_last_error())
        try:
            fd = msvcrt.open_osfhandle(handle, os.O_WRONLY | os.O_BINARY)
        except BaseException:
            checked(close(handle))
            raise
        with os.fdopen(fd, "wb") as output:
            yield output


@contextmanager
def opened(path, rights):
    handle = open_file(str(path), rights, 7, None, 3, DIRECTORY_AND_REPARSE, None)
    if handle == INVALID:
        raise c.WinError(c.get_last_error())
    try:
        yield handle
    finally:
        checked(close(handle))


def get_sid(address):
    text = w.LPWSTR()
    checked(sid_to_text(address, c.byref(text)))
    try:
        return text.value
    finally:
        free(c.cast(text, P))


def verify_permissions(path, sid, protected):
    with opened(path, READ_CONTROL) as handle:
        owner, dacl, security = P(), P(), P()
        status = get_security(handle, SE_FILE_OBJECT, OWNER_AND_DACL,
                              c.byref(owner), None, c.byref(dacl), None, c.byref(security))
        if status:
            raise c.WinError(status)
        try:
            assert owner.value and dacl.value
            owner_matches = get_sid(owner) == sid
            if protected:
                assert owner_matches
            control, revision = w.WORD(), w.DWORD()
            checked(get_control(security, c.byref(control), c.byref(revision)))
            if protected:
                assert control.value & PROTECTED_DACL
            size = AclSize()
            checked(get_acl(dacl, c.byref(size), c.sizeof(size), 2))
            trustees = set()
            for n in range(size.ace_count):
                pointer = P()
                checked(get_ace(dacl, n, c.byref(pointer)))
                ace = c.cast(pointer, c.POINTER(Ace)).contents
                assert ace.kind == 0 and ace.bytes > Ace.sid_start.offset
                trustees.add(get_sid(pointer.value + Ace.sid_start.offset))
            assert trustees == {sid, SYSTEM}
            return owner_matches
        finally:
            free(security)


@contextmanager
def lease(path):
    with path.open("r+b") as handle:
        msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        try:
            yield
        finally:
            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)


def child(root, phase, mode, token):
    root = root.resolve(strict=True)
    assert root.is_relative_to(Path(tempfile.gettempdir()).resolve(strict=True))
    assert phase in PHASES and mode in MODES and root.name == f"{mode}-{phase}"
    assert (root / "fixture-owner").read_text(encoding="ascii") == token
    sid = owner_sid()
    verify_permissions(root, sid, protected=True)
    with lease(root / "resume.lock"):
        scratch = root / "pending"
        with new_payload(scratch, sid, mode) as handle:
            handle.write(PAYLOAD[:1] if phase == "partial" else PAYLOAD)
            handle.flush()
            os.fsync(handle.fileno())
        if phase == "linked":
            os.link(scratch, root / "retained")
        print("ready", flush=True)
        # Wait for the fixture parent to terminate this worker.
        sys.stdin.read()


def exercise(base, phase, mode, sid):
    root = base / f"{mode}-{phase}"
    make_private(root, sid)
    verify_permissions(root, sid, protected=True)
    token = str(uuid.uuid4())
    with new_payload(root / "fixture-owner", sid, mode) as marker:
        marker.write(token.encode("ascii"))
    with new_payload(root / "resume.lock", sid, mode) as lock:
        lock.write(b"0")
    child_process = subprocess.Popen(
        [sys.executable, __file__, "--child", root, phase, mode, token],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    try:
        line = child_process.stdout.readline()
        assert line == b"ready\r\n" or line == b"ready\n", (line, child_process.poll())
        try:
            with lease(root / "resume.lock"):
                raise AssertionError("a second live writer obtained the cache lease")
        except OSError:
            pass
    finally:
        if child_process.poll() is None:
            child_process.kill()
        _, child_error = child_process.communicate(timeout=10)
    assert child_process.returncode, child_error

    explicit = mode == "explicit"
    with lease(root / "resume.lock"):
        scratch = root / "pending"
        existing = root / "retained"
        if explicit:
            assert verify_permissions(root / "resume.lock", sid, protected=True)
            assert verify_permissions(root / "fixture-owner", sid, protected=True)
        child_owner_is_caller = verify_permissions(scratch, sid, protected=explicit)
        if phase == "linked":
            assert existing.read_bytes() == PAYLOAD
            rejected = root / "never-replace"
            rejected.write_bytes(b"refused replacement")
            try:
                os.link(rejected, existing)
            except FileExistsError:
                pass
            else:
                raise AssertionError("hard link replaced an exact retained part")
            assert existing.read_bytes() == PAYLOAD
        else:
            assert not existing.exists()
        scratch.unlink()
        if not existing.exists():
            with new_payload(scratch, sid, mode) as writer:
                writer.write(PAYLOAD)
                writer.flush()
                os.fsync(writer.fileno())
            os.link(scratch, existing)
            scratch.unlink()
        final_owner_is_caller = verify_permissions(existing, sid, protected=explicit)
        assert existing.read_bytes() == PAYLOAD

    directory_flush_error = None
    try:
        with opened(root, GENERIC_WRITE | READ_CONTROL) as handle:
            if not flush(handle):
                directory_flush_error = c.get_last_error()
    except OSError as error:
        directory_flush_error = error.winerror
    return {
        "cut": phase, "file_creation": mode, "write_lease_exclusive_and_recovered": True,
        "protected_owner_acl_and_inherited_child_acl": True,
        "regular_file_owner_matches_caller": child_owner_is_caller and final_owner_is_caller,
        "retained_output_exact": True, "directory_flush_error": directory_flush_error,
    }


def main():
    if sys.argv[1:2] == ["--child"]:
        child(Path(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5])
        return
    sid = owner_sid()
    with tempfile.TemporaryDirectory(prefix="ravel-private-resume-") as tmp:
        base = Path(tmp).resolve(strict=True)
        fs = c.create_unicode_buffer(64)
        checked(get_volume(base.anchor, None, 0, None, None, None, fs, len(fs)))
        assert fs.value == "NTFS", fs.value
        rows = [exercise(base, phase, mode, sid) for mode in MODES for phase in PHASES]
    print(json.dumps({
        "filesystem": fs.value, "rows": rows,
        "production_writer_enabled": False, "power_loss_qualified": False,
    }, sort_keys=True))


if __name__ == "__main__":
    main()
