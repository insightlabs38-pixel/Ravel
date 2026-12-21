#!/usr/bin/env python3
"""Compare read-only native file replay receipts to independent Git outcomes."""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path

ap = argparse.ArgumentParser(description=__doc__)
ap.add_argument("git_census", type=Path)
ap.add_argument("native_receipt", type=Path)
args = ap.parse_args()
git = json.loads(args.git_census.read_text())
native = json.loads((args.native_receipt / "outcomes.json").read_text())
positions = {a["case"]: a for a in git["cases"]}
observed = Counter()
gains = []
for row in native:
    case = row["case"]
    expected = positions.pop(case)
    observed["cases"] += 1
    for mode in ["myers", "histogram"]:
        if not expected["git"][mode]["conflicted"]:
            observed[f"git_{mode}_clean"] += 1
    if row["baseline_clean"]:
        observed["native_clean"] += 1
        old = sha256((args.native_receipt / f"{case}-baseline").read_bytes()).hexdigest()
        for mode, facts in expected["git"].items():
            if facts["exact_sha256"] == old:
                observed[f"native_exact_match_{mode}"] += 1
    if row["candidate_gained"]:
        assert not row["baseline_clean"]
        evidence = sha256((args.native_receipt / f"{case}-candidate").read_bytes()).hexdigest()
        matches = [mode for mode, facts in expected["git"].items() if facts["exact_sha256"] == evidence]
        observed["candidate_new_clean"] += 1
        observed["candidate_match_any"] += bool(matches)
        gains.append({**expected, "candidate_exact_sha256": evidence, "matched_algorithms": matches})
assert not positions
print(json.dumps({**{k: v for k, v in git.items() if k != "cases"}, "counts": dict(observed),
                  "newly_clean_native_cases": gains}, sort_keys=True))
