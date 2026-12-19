# Project workspace inventory

`ravel project workspace list` retains its original bounded result and
JSON shape. For more than 1,000 views, use `list --limit 1000` and pass
the returned `next_after` name to the next request as `--after NAME`.
Explicit pages can contain 1–1,000 views. JSON returns `next_after: null`
on the final page; human output prints the continuation when needed.

The cursor is an exclusive case-insensitive name boundary, not a row
offset or a stored session. Closing a cursor's workspace does not
invalidate it. A page observes one consistent catalog transaction,
including the active-view marker. Separate requests do not freeze
catalog changes: a view inserted before an already-consumed boundary
requires a new listing to be seen.

This uses the existing unique NOCASE name index; no catalog format
migration is needed. The CLI integration fixture exercises 1,203 pinned
views, mixed-case ordering, an active marker, a removed cursor, the
legacy bound, exact limits and a final empty page. SQLite's query plan
uses a seek on the existing name index for continuation pages.
