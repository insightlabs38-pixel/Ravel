#!/usr/bin/env python3
"""Qualify owned NTFS fixture bindings at both ends of a native rename."""
import ctypes as c
from ctypes import wintypes as w
from contextlib import contextmanager
import json
import os
import pathlib
import runpy
import subprocess
import tempfile

p = pathlib.Path(__file__).resolve().with_name("windows-anchored-rename-probe.py")
base = runpy.run_path(str(p))
k32, nt, opened, rename = (base[key] for key in ("k32", "nt", "opened", "rename"))
READ_ATTR, SYNCHRONIZE, TRAVERSE, DELETE = (
    base[key] for key in ("READ_ATTR", "SYNCHRONIZE", "TRAVERSE", "DELETE")
)
IoStatus = base["IoStatus"]
SHARE_ALL = base["SHARE_ALL"]
READ_TRAVERSE = READ_ATTR | TRAVERSE | SYNCHRONIZE


class UnicodeString(c.Structure):
    _fields_ = [("length", c.c_ushort), ("capacity", c.c_ushort), ("buffer", c.c_void_p)]


class ObjectAttributes(c.Structure):
    _fields_ = [("length", w.ULONG), ("root", w.HANDLE),
                ("name", c.POINTER(UnicodeString)), ("attributes", w.ULONG),
                ("descriptor", c.c_void_p), ("quality", c.c_void_p)]


class AttributeTag(c.Structure):
    _fields_ = [("attributes", w.DWORD), ("tag", w.DWORD)]


nt.NtOpenFile.argtypes = [c.POINTER(w.HANDLE), w.DWORD,
                         c.POINTER(ObjectAttributes), c.POINTER(IoStatus),
                         w.ULONG, w.ULONG]
nt.NtOpenFile.restype = c.c_long
k32.GetFileInformationByHandleEx.argtypes = [w.HANDLE, c.c_int, c.c_void_p, w.DWORD]
k32.GetFileInformationByHandleEx.restype = w.BOOL


class NotOrdinaryDirectory(ValueError):
    pass


@contextmanager
def open_source(parent, name):
    if not name or name in {".", ".."} or any(word in name for word in "/\\:\0"):
        raise ValueError("expected one ordinary source leaf")
    data = name.encode("utf-16-le") + b"\0\0"
    backing = c.create_string_buffer(data)
    text = UnicodeString(len(data) - 2, len(data), c.addressof(backing))
    object_attr = ObjectAttributes(c.sizeof(ObjectAttributes), parent, c.pointer(text),
                                   0x40, None, None)  # OBJ_CASE_INSENSITIVE
    handle = w.HANDLE()
    result = IoStatus()
    # FILE_OPEN_REPARSE_POINT, FILE_OPEN_FOR_BACKUP_INTENT, and synchronous I/O.
    options = 0x00200000 | 0x00004000 | 0x00000020
    status = nt.NtOpenFile(c.byref(handle), DELETE | READ_ATTR | SYNCHRONIZE,
                           c.byref(object_attr), c.byref(result), SHARE_ALL, options)
    if status < 0:
        raise c.WinError(nt.RtlNtStatusToDosError(status))
    try:
        tag = AttributeTag()
        if not k32.GetFileInformationByHandleEx(handle, 9, c.byref(tag), c.sizeof(tag)):
            raise c.WinError(c.get_last_error())
        # GetFileInformationByHandleEx(FileAttributeTagInfo) applies to this handle.
        if not tag.attributes & 0x10 or tag.attributes & 0x400:
            raise NotOrdinaryDirectory(f"refused attributes={tag.attributes:#x} tag={tag.tag:#x}")
        yield handle
    finally:
        if not k32.CloseHandle(handle):
            raise c.WinError(c.get_last_error())


def make_roots(root):
    source = root / "source"
    target = root / "target"
    source.mkdir()
    target.mkdir()
    return source, target


def ordinary(root):
    source, target = make_roots(root)
    active = source / "entry"
    out = target / "published"
    active.mkdir()
    (active / "bytes").write_bytes(b"exact anchored source")
    with opened(source, READ_TRAVERSE) as source_parent:
        with opened(target, READ_TRAVERSE) as target_parent:
            with open_source(source_parent, "entry") as src:
                error, status = rename("native", src, target_parent, "published")
    assert error == 0, (error, status)
    assert not active.exists() and (out / "bytes").read_bytes() == b"exact anchored source"
    return {"case": "source-and-target-anchored", "qualified": True, "status": status}


def junction(root):
    source, target = make_roots(root)
    outside = root / "external-fixture"
    outside.mkdir()
    (outside / "sentinel").write_bytes(b"not the source")
    subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", str(source / "entry"),
                    str(outside)], check=True, capture_output=True)
    with opened(source, READ_TRAVERSE) as source_parent:
        try:
            with open_source(source_parent, "entry"):
                raise AssertionError("junction yielded an ordinary source handle")
        except NotOrdinaryDirectory as failure:
            reason = str(failure)
    assert os.path.realpath(source / "entry") == os.path.realpath(outside)
    assert (outside / "sentinel").read_bytes() == b"not the source"
    assert not (target / "published").exists()
    return {"case": "source-junction-refused", "qualified": True, "details": reason}


def rebound(root):
    source, target = make_roots(root)
    active = source / "entry"
    active.mkdir()
    (active / "bytes").write_bytes(b"original source")
    moved_target = root / "saved"
    with opened(source, READ_TRAVERSE) as source_parent:
        with opened(target, READ_TRAVERSE) as target_parent:
            with open_source(source_parent, "entry") as src:
                try:
                    target.rename(moved_target)
                except OSError as exception:
                    assert target.is_dir() and active.is_dir()
                    return {"case": "rebound-parent", "observed": "setup-refused",
                            "dos_error": exception.winerror}
                target.mkdir()
                (target / "guard").write_bytes(b"replacement still separate")
                error, status = rename("native", src, target_parent, "published")
    assert (target / "guard").read_bytes() == b"replacement still separate"
    assert not (target / "published").exists()
    if error:
        assert (active / "bytes").read_bytes() == b"original source"
        assert not (moved_target / "published").exists()
    else:
        assert (moved_target / "published" / "bytes").read_bytes() == b"original source"
        assert not active.exists()
    return {"case": "rebound-parent", "observed": "refused" if error else "kept original handle",
            "dos_error": error, "status": status}


def open_child(root):
    source, target = make_roots(root)
    active = source / "entry"
    active.mkdir()
    data = active / "bytes"
    data.write_bytes(b"held child")
    with data.open("rb") as child:
        with opened(source, READ_TRAVERSE) as source_parent:
            with opened(target, READ_TRAVERSE) as target_parent:
                with open_source(source_parent, "entry") as src:
                    error, status = rename("native", src, target_parent, "published")
        assert child.read() == b"held child"
    if error:
        assert data.read_bytes() == b"held child"
        assert not (target / "published").exists()
    else:
        assert not active.exists()
        assert (target / "published" / "bytes").read_bytes() == b"held child"
    return {"case": "open-child", "observed": "refused" if error else "moved intact",
            "dos_error": error, "status": status}


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="ravel-nt-binding-") as scratch:
        for case in (ordinary, junction, rebound, open_child):
            directory = pathlib.Path(scratch, case.__name__)
            directory.mkdir()
            print(json.dumps(case(directory), sort_keys=True), flush=True)
