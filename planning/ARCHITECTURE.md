# Ravel architecture baseline

The CLI depends on the library, not the reverse. Repository and Project contexts are discovered independently. The library owns path, identity, storage, and recovery contracts; human output and JSON live at the CLI boundary. Logical objects use canonical BLAKE3 identities independently of their physical representations. Repositories and Projects hold independent transactional metadata; storage pools remain independently bound. Native work must never treat changing external state as immutable evidence.

Fast qualification: `cargo test --locked --workspace`. CI also runs rustfmt and Clippy; manual milestone CI runs the native platform matrix. Rust 1.85.1 is the initial pinned toolchain. This checkpoint makes no claim about unrun hosted jobs, storage formats, or VCS workflows.
