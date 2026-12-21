# Bundled SQLite integrity update

The former lockfile used rusqlite 0.33.0 / libsqlite3-sys 0.31.0,
which bundles SQLite 3.48.0. The new lock selects rusqlite 0.39.0 /
libsqlite3-sys 0.37.0 with SQLite 3.51.3, the minimum fixed release on
that series in [SQLite’s WAL integrity advisory](https://sqlite.org/wal.html#the_wal_reset_bug).
The [rusqlite release](https://github.com/rusqlite/rusqlite/releases/tag/v0.39.0)
confirms the bundled engine update.

The bundle, statement cache and checked unsigned conversions are retained.
There is no Ravel database schema or stored identity change. The linked
engine is printed by `ravel build-info` and qualified by a version floor
test. A disposable copy created by the former executable retained its exact
old Run receipts and Commit while the new engine made and deeply verified
a successor. [Compatibility receipt](SQLITE_OLD_STATE_COMPATIBILITY.json).
No corruption was observed or induced.

For persistent work, close older Ravel processes before switching binaries
so an older engine is not left writing the same database.
