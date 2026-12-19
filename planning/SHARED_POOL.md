# Independent local object pools

```sh
ravel pool init /absolute/path/to/storage
ravel --at first-repo init --pool /absolute/path/to/storage
ravel --at second-repo init --pool /absolute/path/to/storage
ravel pool status /absolute/path/to/storage
```

Each repository still has independent metadata, branches, policy, and working bytes. Only verified immutable native objects share physical storage. Repository readiness follows durable enrollment. If initialization is interrupted after enrollment, repeating `init` at that repository recovers the same logical identity and binding.

Pool and repository roots must be independent directories. Both existing ordinary repositories and fresh paths without `--pool` retain their original private object stores. Ravel refuses a missing or differently identified pool rather than silently opening an empty private store. The compact enrollment registry is machine-local and binds repository identities to exact paths. Existing-repository pool migration, relocation/rebinding, detach, and destructive reclamation are not implemented in this profile. Treat enrolled objects as local shared data, not as cross-user isolation.
