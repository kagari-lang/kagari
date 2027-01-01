# Custom snapshot collections

## Status and links

Active. [Runtime collection views](../../crates/kagari-runtime/src/native/shared/collections.rs)
own storage and projection safety. The [SDK](../../crates/kagari/src/advanced.rs)
owns the opt-in Rust API. See [snapshot safety](../spec/host-interop.md#snapshot-projection-safety),
[ownership](../spec/embedding-api.md#rust-snapshot-ownership) and
[roadmap](../implementation-roadmap.md#host-api-and-update-execution).

## Goal and non-goals

Allow immutable custom Rust collections in `#[derive(SharedType)]` fields.
Use the existing Script list, map and set operations. Keep iteration protocols
in the [Host and async proposal](proposals/host-interop-and-async.md).
Collection support is independent of the [list layout experiment](../performance/host-interop.md).

## Key decisions and invariants

- Expose `Snapshot` and sealed `SharedKey` under `kagari::advanced`. Define
  unsafe source traits with associated types. `SharedListSource` has
  `Item: Snapshot` and an optional `as_slice(&self) -> Option<&[Self::Item]>`
  defaulting to `None`. `SharedMapSource` has `Key: SharedKey` and
  `Value: Snapshot`. `SharedSetSource` has `Item: SharedKey`.
- Require immutable, address-stable owned storage throughout the graph.
  Exclude interior mutation and reentrant destruction. Projected children
  retain the original strong owner. A returned slice must describe the
  same ordered elements as indexed lookup.
- Use nominal `ListView<C>`, `MapView<C>` and `SetView<C>` wrappers for
  coherence with existing projections. Keep `Projection`, `Element` and
  `ViewPayload` private. Reuse the existing Script view identities.

## Remaining steps and acceptance

1. Add the source traits and wrappers, wire their projections into the
   existing view adapters and update `scripts/structure-exceptions.toml`.
2. Verify external-crate coherence without E0207 or E0119, including
   `Vec<MapView<MyMap>>`. Test slice and fallback sources, empty collections,
   zero-sized items, checked indices, pointer identity, cross-thread owner
   retention and release, reload and reordered payload tags. Run Miri for
   the source and projection lifetimes.
3. Document the public contracts and bilingual usage, run local acceptance
   and retire this plan.
