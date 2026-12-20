#!/usr/bin/env python3
"""Scope an external Cargo artifact directory to this exact checkout path."""
import hashlib
import json
import os
from pathlib import Path
import sys

metadata = json.load(sys.stdin)
source = Path(metadata["workspace_root"]).resolve(strict=True)
configured = Path(metadata["target_directory"]).resolve()
if configured == source / "target":
    print(configured)
else:
    checkout = hashlib.sha256(os.fsencode(source)).hexdigest()
    print(configured / "ravel-qualification-v1" / checkout)
