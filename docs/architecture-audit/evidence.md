# Focused checks at `688ad383c`

> H0 snapshot · [Current findings and priorities](README.md)

Windows x86-64, rustc 1.100.1, workspace test profile and default features.
A temporary Rust driver linked the built libraries and called the public
bytecode APIs. No compiler or runtime instrumentation was used. These are
admission results. Payload calculations exclude headers and allocator
overhead. No timings, process peaks or speedups are inferred.

## Four observed thresholds

| Case | Control | Paired input | Observed effect |
| --- | --- | --- | --- |
| Watch | 2,560 intervals, stride 2 | Same intervals, stride 64 | All 2,560 retained versus zero. Both keep the return origin. |
| Forward flow | 8,191 blocks, 32,768 reference slots | 8,192 blocks, same slots | First admitted. Second fails with `flow state memory per function`. |
| Switch | 2,046 uses of one table | 2,047 uses, same table | First admitted. Second fails with `expanded window and switch bytes per function`. |
| Await | 16,200 sites in one block | 16,384 sites, same bank | First retains 16,200 records. Second fails with `park liveness bytes per function`. |

Direct [verification](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify.rs#L383)
and bytecode round trips agree on these outcomes. The first three use
[standalone encoding and decoding](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/wire.rs#L53-L68).
The last uses [explicit companions](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/artifact.rs#L68-L86).

## Reproduction

Use the [test fixture](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/tests.rs#L44-L114)
with unit result, one private function, one module and no entry. Emit
a final `ReturnUnit` for each program. Generate fresh inputs per case.

1. **Watch.** Use 32,768 i32 locals. Initialize slots `j × stride`
   for j from 0 through 511 and slot 1 with `LoadImmI 7`. Set `base`
   to the next word PC. Emit 4,096 single-word moves from slot 0 to 1.
   Give each spaced slot a watch from `base` through the return.
   Watch slot 1 for one word at every odd offset relative to `base`.
   Attach one 20-byte document and a source span `1..3` on the return.
   At stride 64, shortening the sequence to 4,000 moves and 2,000
   short intervals preserves all 2,512 watches. The direct case used
   parameters as initial values, a zero base and a synthetic return
   origin. The wire case uses the explicit initializers and source
   origin above.
   [The sweep](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/origins.rs#L216-L287)
   would store `4097 × 512 × 16 = 33,562,624` bytes of word entries at
   stride 64 before headers, counts and events. Stride 2 uses 16 words.
2. **Flow.** Use uninitialized String reference locals, no reads and
   no outgoing window. Emit `B − 1` single-word forward jumps, offset
   +1. At 8,192 blocks reducing the bank to 32,704 also succeeds. Call
   [local_roots](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/roots.rs#L177-L196)
   on function zero after each success. Both return a map. There is no
   Await. The separate park scratch check cannot fail first under the
   present [row dimensions](a06.md). That fifth conclusion is analytical.
3. **Switch.** Use one i32 parameter, 40,000 unused i32 locals and a
   table with distinct i32 keys 0 through 1,023. All arms and the default
   jump +1. Each one-word Switch selects parameter 0 and table 0. The
   wide bank keeps [work](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify.rs#L773-L791)
   sufficient to isolate storage. Targets occupy `2046 × 1025 × 8`
   bytes, 16 bytes below 16 MiB. One more use crosses the threshold
   even with one distinct successor per instruction.
4. **Await.** Use the [resume fixture and Future provider](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/tests/async_cases.rs#L44-L107)
   with i32 payload. Resize the reference bank to 32,768 with String
   slots. Repeatedly await reference 0 into scalar 0, the only scalar.
   The continuation needs the operand again until the final Await.
   At 16,384 sites each bitmap needs 4,096 bytes. The bits alone fill
   64 MiB. Obtain the unchanged Future dependency from the admitted
   smaller product with [to_packages](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/artifact.rs#L215).
   Encode each root with `encode_unverified` and pass the non-root
   package to `verify_executable`. The larger root reaches the intended
   verification limit inside the artifact error.

**Setup controls.** An initial 32,768-parameter Watch signature stopped
at encoder [type work](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/wire/types.rs#L95-L116)
before Watch analysis. The local initializer form avoids that confounder.
An absent manifest dropped the diagnostic payload and a synthetic return
alone supplied no decoded source origin. The final wire pair uses explicit
source evidence. The Future fixture requires multiple deliveries so
standalone encoding failed before verification. Using the companion
route kept the service declaration intact.

## Package and URI boundaries

**Package environment.** Call [PackageEnvironment::new](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-source/src/package.rs#L101-L134)
on a sorted map of independent packages named `pkg0`, `pkg1` and so on
with default scopes. Construction succeeds for 4,096 entries and returns
`PackageLimitExceeded` for 4,097. For two packages, insert distinct
`alias{i}` names from the first to the second. 16,384 aliases succeed
and 16,385 return `EdgeLimitExceeded`. These are two independent checks
during environment construction. [Acquisition defaults](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-package/src/graph.rs#L24-L36)
and [snapshot construction](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-package/src/snapshot.rs#L116)
are separate. Neither a complete build nor an end-to-end capacity limit
was measured.

**URI.** Use the private unit function above with only a return, a
20-byte document and a source origin at `0..1`. Compare ASCII URIs and
URIs with a final U+754C after a run of ASCII letters. In both cases
[admission](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/origins.rs#L28-L41)
retains the manifest at 4,096 UTF-8 bytes and drops it at 4,097. Direct
verification and the encode/decode route both admit the program.
The [handoff](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code.rs#L688-L699) and
[second clipping operation](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code/symbols.rs#L28-L41)
were traced in code. This probe stopped before linking.

## Existing contract checks

Run each command on one line. The first selected eight passing tests
across bytecode, compiler and runtime. The second selected seven across
those crates and MIR. Six more checked aggregate staging, Host reentry,
watch shadowing, losing candidates, scoped retention and mixed Native
results. Three Cranelift tests compiled and invoked machine code.
The final four exercised Buffer holes, tiered compilation budgets and
Cranelift object emission. All 28 passed.

```text
cargo test --locked --no-fail-fast -p kagari-bytecode -p kagari-compiler -p kagari-runtime --lib -- named_async_factories_preserve_dual_banks_and_resume_watches park_masks_follow_join_loop_staged_arguments_and_initialized_watches park_mask_distinguishes_resume_watches_from_the_old_await_destination parked_and_cold_futures_keep_v1_code_but_call_v3_before_releasing_the_lease nested_await_releases_dead_caller_refs_and_caches_the_exact_callee_result editing_between_shared_switch_targets_splits_only_the_changed_offsets jit_projection_preserves_dense_and_sparse_switch_carriers a_back_edge_can_invalidate_a_previous_window_proof
cargo test --locked --no-fail-fast -p kagari-compiler -p kagari-mir -p kagari-bytecode -p kagari-runtime --lib -- worklist_chain_and_converging_demands_do_not_regenerate_bodies monomorphizes_reachable_arguments_and_deduplicates_instances call_operands_but_not_watch_only_heap_locals_are_program_roots forwarding_collapses_only_the_agreeing_column_and_retains_the_first_trap installed_caller_checks_relocated_operands_and_transitive_local_tables jit_update_preparation_and_publication_discard_failed_candidates closure_call_cancellation_and_reservation_failure_leave_staging_unmodified
cargo test --locked --no-fail-fast -p kagari-compiler -p kagari-runtime --lib -- source_free_aggregates_have_exact_local_layouts_and_ordered_windows shadowed_watch_only_references_across_await_follow_build_policy native_vtable_keeps_dual_bank_arguments_live_through_reentry_gc_and_reload active_host_operation_blocks_retention_through_a_closure_and_its_capture_cell a_binding_from_a_losing_candidate_cannot_enter_the_winners_new_slot native_mixed_return_checks_tag_and_root_before_committing_either_bank
cargo test --locked -p kagari-codegen-cranelift --lib -- compact_jit_switch_distinguishes_sparse_keys_from_dense_low_bits compact_jit_uses_the_host_abi_and_leaves_output_untouched_on_fault compact_jit_explicit_loop_merges_slot_state_and_polls_only_on_jump_back
cargo test --locked --no-fail-fast -p kagari-runtime -p kagari-codegen-cranelift --lib -- packed_enum_preserves_holes_across_overlapping_moves_and_copies_the_prefix variable_sized_switches_and_native_ssa_share_the_compilation_budget missing_page_can_exceed_the_budget_without_disqualifying_a_smaller_job compact_object_defines_sparse_exports_and_measures_native_text
```

The [compiled async case](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-compiler/src/bytecode/compact_emit/tests/async_resume.rs#L55)
exercises None, Debug and Release lowering. The [runtime case](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/tests/async_execution.rs#L720)
keeps old bodies across publication while inner calls select new code.
The [JIT preparation test](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/vm/tests/jit.rs#L244)
uses a controlled compiler. Projection and injected entry tests do not
establish machine-code performance. The separate [Cranelift tests](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-codegen-cranelift/src/jit/compact/tests.rs#L251-L277) use constructed JIT bodies.
Full workspace and platform matrices
remain in CI scope.
