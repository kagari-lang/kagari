# Kagari documentation

- **Writing scripts?** Start with the [Kagari Book and Playground](../site/README.md),
  [examples](../examples/README.md) and [editor setup](../editors/README.md).
- **Embedding Kagari?** Follow the [SDK contract](spec/embedding-api.md),
  [native module guide](native-registration.md) and [Rust examples](../crates/kagari/examples/).
- **Changing the implementation?** Read the [goals](project_goal.md),
  [architecture](architecture.md) and [roadmap](implementation-roadmap.md).
  The roadmap sets priorities. A design proposal is not a shipped API.

## Language and execution specifications

| Question | Contract |
| --- | --- |
| What can I write? | [Syntax](spec/syntax.md), [traits and interfaces](spec/traits.md), [builtins](spec/builtins.md), [values and assignment](spec/value-semantics.md) |
| What does the library provide? | [Declarations](spec/standard-declarations.md), [collection access](spec/collection-access.md), [JSON](spec/json.md). The [API inventory](standard-library-inventory.md) and [stdlib drafts](plans/stdlib.md) label unshipped proposals. |
| Where do names and code come from? | [Packages](spec/packages.md), [modules](spec/modules.md), [loading](spec/module-loading.md), [activation and reload](spec/module-activation.md) |
| What happens during execution? | [Execution and cancellation](spec/execution.md), [runtime](spec/runtime.md), [failure semantics](spec/failure-semantics.md), [diagnostics](spec/error-reporting.md) |
| What can a host expose or inspect? | [Embedding](spec/embedding-api.md), [interop](spec/host-interop.md), [authority](spec/security.md), [reflection](spec/reflection.md), [debug observation](spec/debugger.md) |
| What can run without source? | [Artifacts](spec/artifacts.md), [Compact bytecode](spec/bytecode.md), [backend contract](spec/codegen-backend.md), [JIT](spec/jit.md), [AOT](spec/aot.md) |
| How do I build and check a project? | [CLI and tools](spec/toolchain-tools.md), [language conformance](spec/language-conformance.md) |

## Follow an implementation

The [architecture overview](architecture.md) explains what each layer owns and
which checks survive the handoff. For a concrete operation, start here:

| Operation | Reading path |
| --- | --- |
| Parse and check a declaration | [Grammar](kagari.ebnf) → [syntax tree](architecture/syntax.md) → [HIR](architecture/hir.md) → [worked example](architecture/hir-flow.md) |
| Compile a generic call | [Compiler and MIR](architecture/compiler.md) → [Compact verification](architecture.md#compact-verification-boundary) → [native lowering](architecture/native.md) |
| Execute or replace code | [Runtime walkthrough](architecture/runtime-reading-guide.md) → [ownership](architecture/runtime.md) → [calls](architecture/runtime/calls.md), [scalar execution](architecture/runtime/scalar-execution.md) or [publication](architecture/runtime/reload.md) |
| Suspend a task or collect memory | [Async execution](architecture/async.md), [collector](architecture/gc.md) |
| Build a tool | [Compile-time reflection](architecture/compile-time-reflection.md), [language server and editing](architecture/lsp.md), [script tests](architecture/script-testing.md) |

## Work and evidence

- [Roadmap](implementation-roadmap.md): order, prerequisites, deferred decisions
  and acceptance still owed. The [plan index](plans/README.md) separates active
  plans (`plans/`) from unstarted or deferred proposals (`plans/proposals/`).
- [Open findings](review.md): unresolved issues and how to check them. See the
  [subsystem checks](review.md#checks-by-subsystem) and [large-project studies](performance/scale.md#measurement-guides)
  for focused reproductions and limits.
- [Performance evidence](performance-baseline.md): measurements by question,
  including negative results. Use the [benchmark procedures](../benchmarks/README.md)
  and [frontend benchmarks](../benchmarks/frontend.md) for new comparisons.
- [Testing](testing.md), [syntax witnesses](syntax-coverage.md), [structure checks](structure-checks.md)
  and [contributor instructions](../AGENTS.md): select the checks that establish the contract.

## Documentation lifecycle

Follow the [documentation rules in AGENTS.md](../AGENTS.md#documentation-rules):
docs describe **current state**, never a chronological journal. Describe
observable behavior in `spec/`, internal ownership in `architecture/`, user
guides in `site/` (updating EN and ZH together), active multi-phase work in
`plans/`, deferred designs in `plans/proposals/`, open counterexamples in
`review/` and decision-relevant measurements in `performance/`. Link rather
than copying a claim. When a plan ends, promote landed behavior, move any
surviving gate to the roadmap or review, and remove the plan; Git owns history.

Update callers and anchors with the change, and run
`uv run --locked scripts/check_docs.py` plus `git diff --check`. Some documents
are test inputs: check the [grammar witnesses](syntax-coverage.md) and
[bytecode conformance examples](spec/bytecode/conformance.md) before changing
their structure.
