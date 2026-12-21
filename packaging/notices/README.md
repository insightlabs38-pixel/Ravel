# Source of bundled toolchain notices

The package script includes the applicable original toolchain notices
in its generated attribution inventory. It collects dependency notices
from the locked Cargo artifacts actually reported during each build,
rather than assuming those dependencies use Ravel's project license.

- [Rust 1.85.1](https://github.com/rust-lang/rust/tree/1.85.1):
  the unmodified top-level `COPYRIGHT`, `LICENSE-APACHE`, and `LICENSE-MIT`.
- [musl 1.2.3](https://git.musl-libc.org/cgit/musl/plain/COPYRIGHT?h=v1.2.3):
  the unmodified `COPYRIGHT` for the libc bundled in the pinned
  x86-64 Linux musl Rust toolchain. The
  [official Rust toolchain announcement](https://blog.rust-lang.org/2025/12/05/Updating-musl-1.2.5/)
  identifies the preceding version for that target.
- [libunwind](https://github.com/rust-lang/llvm-project/blob/7e8c93c87c611f21d9bd95100563392f4c18bfe7/libunwind/LICENSE.TXT):
  the exact LLVM submodule notice for the pinned Rust release,
  included in the static-musl profile.

These files are separate from Ravel's unmodified
[Apache-2.0 license](../../LICENSE).
