# Local review evidence

`ravel change review NAME --revision EXACT_ID --reviewer LABEL --decision approve` records an optional decision on the immutable current revision of a logical Change. Use `request-changes --reason '…'` or `withdraw` to record a later event for that same local reviewer. Earlier events remain retained; the current decision summary reports each reviewer's latest entry.

`ravel change reviews NAME` reads the current revision's decision summary. Add `--revision EXACT_ID` to inspect a historical revision. An edit never inherits earlier decisions, even if it returns to byte-identical proposed trees. Recording against a stale revision is refused using a transaction, not silently attached to its successor.

Reviewer labels are local metadata, not authenticated identities or signatures. This is optional review evidence, not a hosted pull request or a publication permission rule. The existing Snapshot pipeline attestation gate is unchanged.
