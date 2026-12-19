# Project CI regression bisect

```sh
ravel --json project bisect --good EARLY_SNAPSHOT --bad LATE_SNAPSHOT \
  --task test --run KNOWN_PASS --run KNOWN_FAILURE
```

Use published Snapshot IDs and real, explicitly selected trusted-host Run receipts. All receipts must identify exact source on the selected ancestry and share one pinned pipeline/configuration fingerprint. A full successful Run with a successful selected task is a pass. A full Run where that task explicitly returned nonzero is a failure. Focused, skipped, cancelled, infrastructure-failed and otherwise ambiguous results are inconclusive. Docker evidence is not qualified for this classification.

If the supplied endpoints establish a bracket, test the returned exact `next` Snapshot with the same pipeline and add the new Run ID. Conflicting observations on the same Snapshot are reported as flaky, and failures preceding later passes are reported as non-monotone. The tool does not run code by itself or collapse equivalent-content history. An adjacent observed pass/fail pair reports components whose immutable pins changed. That is a boundary in the submitted evidence, not proof of the first-ever failure or a claim that one component caused it. Project manifest-only changes may leave the pin-change list empty.
