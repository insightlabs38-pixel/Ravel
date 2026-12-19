#!/usr/bin/env python3
"""Probe native Linux reflink and source independence on disposable files."""
import errno
import fcntl
import json
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile


def probe(root):
    with tempfile.TemporaryDirectory(prefix="ravel-reflink-probe-", dir=root) as temp:
        scratch = Path(temp)
        source, target = scratch / "source", scratch / "target"
        data = random.Random(48).randbytes(8 << 20)
        source.write_bytes(data)
        types = subprocess.check_output(
            ["findmnt", "-T", root, "-n", "-o", "FSTYPE"], text=True
        ).splitlines()
        report = {"filesystem": ",".join(dict.fromkeys(types)), "bytes": len(data)}
        with source.open("rb") as src, target.open("xb") as dst:
            report["same_device"] = os.fstat(src.fileno()).st_dev == os.fstat(dst.fileno()).st_dev
            try:
                fcntl.ioctl(dst, fcntl.FICLONE, src.fileno())
            except OSError as error:
                assert source.read_bytes() == data
                report["errno"] = errno.errorcode.get(error.errno, error.errno)
                report["destination_bytes"] = os.fstat(dst.fileno()).st_size
                return report
        assert target.stat().st_ino != source.stat().st_ino
        assert target.read_bytes() == data
        with target.open("r+b") as dst:
            dst.write(bytes(c ^ 1 for c in data[:9]))
            dst.flush()
            os.fsync(dst.fileno())
        assert source.read_bytes() == data
        assert target.read_bytes() != data
        report["copy_on_write"] = "write isolation verified"
        return report


for path in sys.argv[1:]:
    print(json.dumps(probe(Path(path).resolve(strict=True)), sort_keys=True))
