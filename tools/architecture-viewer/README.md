# Kagari Architecture Explorer

Open `dist/index.html` after building. The page runs offline and includes
the displayed Rust source and the fonts. The generated file is local to
this worktree. No Runtime service is required.

## Project coverage plan

P0–P2 cover the workspace at `a792f802ec7112f69fb5094aa310cdb361026da5`.
The map includes 29 Cargo members in nine subsystems and 266 direct Rust
module declarations before feature selection. Three selected areas have
detailed diagrams. Other entries stop at the crate overview, collaborations
and source excerpts. P3–P9 are queued for review after this checkpoint.
The runtime roadmap remains independent of this reading guide.

| Phase | Scope | Acceptance |
| --- | --- | --- |
| P0 | Inventory and baseline | Reconcile all workspace packages, first-level Rust modules and dependency declarations with one pinned revision. Review existing diagram anchors and distinguish audit history. |
| P1 | Navigation and presentation | Browse nine subsystems, filter eight paths, find a crate or module by either language or code spelling, follow stable links and return to the map. Keep the existing detailed views accessible. |
| P2 | Project overview | Each crate has a responsibility, inputs and outputs, ordered steps or parallel responsibilities, an example grounded in source and links to related crates. Distinguish declared dependencies from actual data handoffs. Include supporting tools and show coverage honestly. |
| P3 | Foundations, syntax, HIR and Sema | Trace a source file to its checked view. |
| P4 | Compiler, MIR, Exec and Compact | Trace lowering, verification and artifacts. |
| P5 | Runtime, VM, GC and asynchronous execution | Trace installation, calls, roots, suspension and reload. |
| P6 | Codegen and Native backends | Compare shared preparation, JIT and offline emission. |
| P7 | Host, libraries and entry points | Trace installation and embedding. |
| P8 | Editor services and development tools | Trace queries, formatting, lint and integrations. |
| P9 | Cross-layer review | Reconcile examples, ownership, terminology and navigation with the source. |

Review the breadth milestone after P2. Later phases add internal flows, local
data and ownership diagrams, field definitions and test walkthroughs where
they clarify a mechanism. Use one case per overview and describe operations
in order. Preserve alternative exits and label optional routes. Generate
inventory and source references from Git, author explanations in both
languages and check them against actual implementations. Validate graph
links, build, desktop and narrow navigation, and existing deep links.

## Try the prototype

The first visit uses the light theme and Simplified Chinese. Use the header
to switch to English or dark mode. The browser remembers both settings.
Search accepts node labels in either language. Rust symbols, comments
and source locations retain their original spelling.

Start on **System map**. Choose one of eight paths. Select a stage or
a crate tag to open the responsible package. Dots identify subsystems
on the selected path. Select a subsystem heading to compare the roles
of its crates and follow their handoffs. A path presents a selected use
case and can return to the same crate at several stages.

**Crate index** filters packages by subsystem, name, role or direct module.
Its last section opens the first 50 lines of the supporting project guides
and structure checker. On a crate page, inspect the example source or
select a root module for the surrounding declaration. Search also accepts
qualified spellings like `kagari_runtime::vm`. Example URLs include
`#system/jit`, `#subsystem/compiler`, `#directory`, `#crate/kagari-mir`
and `#crate/kagari-runtime/vm`.

Each overview describes selected collaborators. The separate dependency
table derives direct, local, normal dependencies from manifests. It includes
target and optional declarations, excludes build and dev dependencies and
does not resolve active features or imply a runtime call.

Open a module to read its contract, implementation, worked test and
review question. The numbered steps describe the processing order, including
branches that skip work. The example follows a single test across those
steps. The review question is a separate prompt for investigation. Select a mechanism to open its diagram.
On the main flow, use the arrows next to the step number to move between
mechanisms and the play button to follow the corresponding test step.

### Explore a mechanism

Open **Runtime Reload**, then **Suspend the frame**. Open the **Select
live references** node on the diagram. The corner arrow indicates a deeper diagram.
**Internal flow** shows decisions and work within the step. **Local data**
shows only the records involved in this mechanism. Open **Example** for
a concrete case and its source line. Follow the Compact link on a
`ParkLiveness` node to see how the verifier produces the masks.

**Parent** shows a small map with the entry point highlighted. Select
a node to inspect it on the parent diagram. Use the back arrow to return
directly. During a walkthrough, selecting a node keeps the walkthrough
active and the inspector offers a separate drill-down action.

The page URL includes the path taken into a mechanism. For example,
`#runtime/detail/park/refs` opens reference selection. Navigation into
a subdiagram can explain how an input was produced earlier, such as how
the linker formed code units. It does not imply a second runtime call.

In **Compact Verifier**, open **Main flow** and search for **Forward flow
analysis**. Expand **Flow** in the inspector and follow
`Entry` inside `Vec<Entry>`. Select a field name to see its exact Rust line.
The canvas stays in place. Press **Ctrl K** to search for a type such as
`ParkedFrame` or a field such as `Budget.expanded_bytes`. Field descriptions
are searchable in both languages. The URL preserves the selected field.

The three walkthroughs follow assertions in Rust tests.
Their test buttons open the fixtures in the source viewer.

The verifier walkthrough follows one function through Compact verification.
The forward analysis diagram links a separate branch test that compares
a required read with an optional debugger watch at the same return.
The MIR example covers standalone optimization. The reload example
covers a VM frame suspended across three incremental patch publications.
The module diagrams and local diagrams show selected paths. Use the book button to collapse
explanations and the information button to read the scope of a diagram.
The diagrams omit most error exits and Native-specific paths.
The walkthroughs are static explanations without execution instrumentation.

## Reading the diagrams

An operation shows its action above the Rust function name. A data node
shows the Rust type above its purpose. Open **Glossary** to search either
language. Expand a type to read each field’s meaning. The **Definitions**
switch keeps only names and types when you need a compact view.
See the [translation guide](TRANSLATION.md) for terminology, source
identity and the checks required when updating a snapshot.

## Build

Use Node 22.12 or newer, uv and Python 3.11+ with the pinned commit available
to Git. A shallow clone may lack this commit.

```sh
npm ci
npm run build
```

Use `npm run dev` for editing or `npm run preview -- --host 127.0.0.1` for
a local preview of the bundle.

## Source and ownership

The [audit](../../docs/architecture-audit/README.md) describes H0.
The viewer reads the newer revision in the plan above directly from Git.
Local edits in either checkout do not enter the snapshot.

- [Workspace inventory](scripts/inventory.py) reads the explicit member list,
  manifests, entry files and example locations. [Extraction](scripts/inventory.mjs)
  counts direct `mod` declarations, including attribute-wrapped items, tests
  and inline modules. Nested declarations and macro expansion are out of scope.
  Only excerpts and inventory metadata for these entries ship in the single
  HTML bundle. [Project navigation](src/project/catalog.ts) groups the authored
  profiles from [front end](src/project/front.ts), [execution](src/project/engine.ts)
  and [host and tools](src/project/apps.ts). Recheck group membership, role
  descriptions, examples and path order on a revision change.

- [Snapshot extraction](scripts/snapshot.mjs) selects files and derives
  Rust declarations, fields, variants and line numbers with Lezer.
  This is a source view before conditional compilation. It performs
  no macro expansion or general Rust name resolution. The two selected
  `Block` definitions are explicitly distinguished in the inspector.
- [MIR](src/mir.ts), [Compact](src/bytecode.ts) and [reload](src/runtime.ts)
  own the descriptions, contextual edges, walkthroughs and source anchors.
  The [canvas](src/Graph.tsx) uses manually positioned nodes and SVG paths.
  [Reading guides](src/guides.ts) connect the module pages to walkthrough
  steps by flow ID. A step may name a related data or ownership node.
  [Mechanism diagrams](src/details/) attach to flow nodes and may link to
  deeper diagrams. Each operation points to the line of its implementation
  in the pinned snapshot. The local data diagrams use the shared type
  definitions. Captions describe fields, transformations or dependencies.
  Where no node corresponds, show the diagram without a selection.
  The two VM leases have distinct node IDs to distinguish the saved unit
  from the active root. [Overview pages](src/Overview.tsx) give context
  before entering the diagrams.
- Flow follows normal execution, Data follows records and Ownership follows
  holders to targets. The coordinates are specific to these examples.
- When replacing the snapshot, review function and test locations, confirm
  cross-links and compare each flow with its Rust implementation. Rebuild
  and check the three views and the walkthrough in each module. Type
  extraction alone cannot confirm that the diagrams are still correct.
