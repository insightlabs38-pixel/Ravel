# Repository initialization

A standalone repository has a UUID in SQLite and a distinct private storage-pool UUID stored next to that pool. The SQLite row binds the two without making pool paths part of object identity. The .ravel directory is private to this repository; workspace files are not modified by initialization.

A process-shared lock serializes initialization. The pool identity and schema are prepared before READY becomes visible. SQLite uses WAL, synchronous FULL, foreign keys and a bounded busy timeout. A known partial initialization that reached the lock can be continued. A directory lacking its marker, unexpected schema, missing pool, or wrong pool ID is not silently repaired by open. No physical power-loss guarantee is claimed. The ref table exists, but public reference mutation is not part of this initial checkpoint.
