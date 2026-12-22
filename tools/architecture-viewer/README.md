# Kagari Auto Architecture Explorer

A **100% auto-generated, zero-handwritten-prose** offline architecture browser
for Kagari. Every view is extracted directly from Git source (`HEAD` by
default) into a single offline HTML file (`dist/index.html`) — no hand-authored
descriptions, no hardcoded diagram coordinates, and no pinned stale commits.

## Views

1. **Execution Spines & Type Pipeline (`#pipeline`)**
   - **Entrypoint Call Spines**: automatically expands static cross-crate call
     trees (up to 4 levels deep) from real entrypoints (Source Compile,
     Bytecode Load, Live Hot Reload, Compact Verification, AOT Build).
   - **7-Stage Type Pipeline**: discovers backbone `pub`, `pub(crate)` and
     `pub(super)` structs/enums (including VM internals like `ProgramImage` and
     `PreparedFunc`) and extracts real `InputType ──[fn]──▶ OutputType`
     transformations with `///` rustdoc comments.
2. **Live Data Structures & Methods (`#types`)**
   - Search and inspect all workspace structs, enums and traits at `HEAD`:
     fields/variants, inherent `impl` methods & file scatter count, exact Rust
     types, `///` docs, clickable nested type links, reverse holders, and
     producing/consuming functions.
3. **New Data Structures & Evolution Diff (`#diff`)**
   - Automatically compares a baseline Git commit (default `HEAD~30`, override
     via `KAGARI_VIEWER_BASE`) against `HEAD` to surface newly added types,
     field/variant additions & removals, retired types, and per-crate LOC deltas.
4. **AI Over-Engineering & Bloat Radar (`#radar`)**
   - Automated detectors for **cross-crate duplicate wrapper shells** (field
     Jaccard similarity), **god objects** (inherent `impl` method count & file
     scatter), **long functions** (LOC + branch complexity), single-consumer
     large `pub mod`s, oversized files, god structs/enums, 1-variant enums,
     0/1-impl `pub trait`s, unused `Cargo.toml` deps, single-file `pub` types,
     parallel suffix families, crate health table, and submodule coupling matrix.

## Build & Refresh

Requires Node 22+, `uv`, and Python 3.11+:

```sh
npm ci
npm run build
```

Open `dist/index.html` directly in any browser (works fully offline).

### Inspect another revision or diff range

```sh
# Compare a specific milestone/tag against HEAD
KAGARI_VIEWER_BASE=<base-sha> npm run build

# Inspect a historical commit
KAGARI_VIEWER_REV=<target-sha> KAGARI_VIEWER_BASE=<base-sha> npm run build
```
