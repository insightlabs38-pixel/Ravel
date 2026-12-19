#!/usr/bin/env python3
"""Test Windows no-replace directory moves relative to an open parent.

All handles and filesystem writes belong to a new local scratch fixture.
This is an experiment, not a runtime dependency or a product fallback.
"""
import ctypes as c
from ctypes import wintypes as w
from contextlib import contextmanager
import json
import os
from pathlib import Path
import tempfile

if os.name != "nt":
    raise SystemExit("This probe must run on Windows.")

k32 = c.WinDLL("kernel32", use_last_error=True)
nt = c.WinDLL("ntdll")
INVALID = c.c_void_p(-1).value
SHARE_ALL = 7
OPEN_EXISTING = 3
OPEN_REPARSE_AND_DIRECTORY = 0x02200000
READ_ATTR = 0x80
SYNCHRONIZE = 0x00100000
DELETE = 0x00010000
TRAVERSE = 0x20


class RenameInfo(c.Structure):
    _fields_ = [("replace_or_flags", w.DWORD), ("root", w.HANDLE),
                ("bytes", w.DWORD), ("name", c.c_uint16 * 1)]


class IoStatus(c.Structure):
    _fields_ = [("status_or_pointer", c.c_void_p), ("information", c.c_size_t)]


k32.CreateFileW.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, c.c_void_p, w.DWORD,
                            w.DWORD, w.HANDLE]
k32.CreateFileW.restype = w.HANDLE
k32.CloseHandle.argtypes = [w.HANDLE]
k32.SetFileInformationByHandle.argtypes = [w.HANDLE, c.c_int, c.c_void_p, w.DWORD]
k32.SetFileInformationByHandle.restype = w.BOOL
nt.NtSetInformationFile.argtypes = [w.HANDLE, c.POINTER(IoStatus), c.c_void_p,
                                   w.DWORD, c.c_int]
nt.NtSetInformationFile.restype = c.c_long
nt.RtlNtStatusToDosError.argtypes = [c.c_long]
nt.RtlNtStatusToDosError.restype = w.DWORD


@contextmanager
def opened(path, access):
    handle = k32.CreateFileW(str(path), access, SHARE_ALL, None, OPEN_EXISTING,
                            OPEN_REPARSE_AND_DIRECTORY, None)
    if handle == INVALID:
        raise c.WinError(c.get_last_error())
    try:
        yield handle
    finally:
        if not k32.CloseHandle(handle):
            raise c.WinError(c.get_last_error())


def rename(mode, source_handle, target_parent, target_leaf):
    if mode == "ambient-control":
        if target_parent is not None or not Path(target_leaf).is_absolute():
            raise ValueError("expected an absolute path in the owned fixture")
    elif not target_leaf or target_leaf in {".", ".."} or any(x in target_leaf for x in "/\\:\0"):
        raise ValueError("expected one ordinary target leaf")
    # Include header alignment and enough space for Win32's terminating NUL;
    # FileNameLength is still the actual UTF-16 byte length excluding the NUL.
    target = target_leaf.encode("utf-16-le")
    offset = RenameInfo.name.offset
    length = max(c.sizeof(RenameInfo), offset + len(target) + 2)
    buffer = (c.c_void_p * ((length + c.sizeof(c.c_void_p) - 1) // c.sizeof(c.c_void_p)))()
    header = RenameInfo.from_buffer(buffer)
    header.replace_or_flags = 0
    header.root = target_parent
    header.bytes = len(target)
    c.memmove(c.addressof(buffer) + offset, target, len(target))
    if mode in {"win32", "ambient-control"}:
        result = k32.SetFileInformationByHandle(source_handle, 3, buffer, length)
        return 0 if result else c.get_last_error(), None
    ios = IoStatus()
    status = nt.NtSetInformationFile(source_handle, c.byref(ios), buffer, length, 10)
    return (0 if status >= 0 else nt.RtlNtStatusToDosError(status),
            f"0x{status & 0xffffffff:08x}")


def observe(mode, root, case):
    src_parent = root / "from"
    dst_parent = root / "into" if case != "same-parent" else src_parent
    src = src_parent / "part"
    src.mkdir(parents=True)
    (src / "payload").write_bytes(b"immutable fixture source\n")
    dst_parent.mkdir(exist_ok=True)
    relative = "Published"
    dst = dst_parent / relative
    if case == "occupied-directory":
        dst.mkdir()
        (dst / "marker").write_bytes(b"existing directory\n")
    if case == "occupied-file":
        dst.write_bytes(b"existing file\n")
    if case == "occupied-case-alias":
        (dst_parent / relative.lower()).write_bytes(b"existing alias\n")
    if case == "occupied-reparse":
        import subprocess
        outside = root / "outside"
        outside.mkdir()
        (outside / "sentinel").write_bytes(b"outside bytes\n")
        subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", str(dst), str(outside)],
                       check=True, capture_output=True)
    with opened(src, DELETE | READ_ATTR | SYNCHRONIZE) as source_handle:
        if mode == "ambient-control":
            result, nt_status = rename(mode, source_handle, None, str(dst))
        else:
            with opened(dst_parent, TRAVERSE | READ_ATTR | SYNCHRONIZE) as target_handle:
                result, nt_status = rename(mode, source_handle, target_handle, relative)
    if case.startswith("occupied-"):
        assert result != 0 and (src / "payload").read_bytes() == b"immutable fixture source\n"
        if case == "occupied-directory":
            assert (dst / "marker").read_bytes() == b"existing directory\n"
        if case == "occupied-file":
            assert dst.read_bytes() == b"existing file\n"
        if case == "occupied-case-alias":
            assert (dst_parent / relative.lower()).read_bytes() == b"existing alias\n"
        if case == "occupied-reparse":
            assert os.path.realpath(dst) == os.path.realpath(outside)
            assert (outside / "sentinel").read_bytes() == b"outside bytes\n"
    elif result == 0:
        assert not src.exists() and (dst / "payload").read_bytes() == b"immutable fixture source\n"
    else:
        assert not dst.exists() and (src / "payload").read_bytes() == b"immutable fixture source\n"
    return {"mode": mode, "case": case, "dos_error": result, "nt_status": nt_status,
            "source_preserved": src.exists(), "destination_present": dst.exists()}


def main():
    # On case-sensitive Windows directories the alias is a different target;
    # this experiment specifically records stock case-folding NTFS semantics.
    with tempfile.TemporaryDirectory(prefix="ravel-win-anchor-") as temporary:
        top = Path(temporary).resolve(strict=True)
        marker = top / "Case-Probe"
        marker.touch()
        if not (top / "case-probe").exists():
            raise SystemExit("Expected ordinary case-insensitive runner scratch.")
        for method in ("ambient-control", "win32", "native"):
            for name in ("same-parent", "cross-parent", "occupied-file", "occupied-directory",
                         "occupied-case-alias", "occupied-reparse"):
                base = top / (method + "-" + name)
                base.mkdir()
                print(json.dumps(observe(method, base, name), sort_keys=True), flush=True)


if __name__ == "__main__":
    main()
