# Architecture Explorer translation guide

The Explorer uses English and Simplified Chinese (`en`, `zh-CN`).
Keep every code identifier searchable exactly as written in the selected
revision. Localize what a reader needs to understand the operation.

## What changes with the language?

| Content | Rule | Example in the Chinese UI |
| --- | --- | --- |
| Commands, help, headings, status, accessible names and tooltips | Translate the action or message. | “Fit to canvas” becomes “适应画布”. |
| Operation node | Put a localized verb or process name first. Show the exact function or method spelling in monospace below it. | 前向数据流分析 / `flow::verify()` |
| Data node | Keep the Rust type name on the first line. Give its purpose in a short, localized second line. | `VerifiedFlow` / 已验证的控制流 |
| Field or variant | Keep the declaration name and type expression. Explain its role below them in the selected language. | `Budget.work` / 指令检查和重复分析的剩余工作量 |
| Graph edge | Translate a relationship. Preserve a field, enum variant or Rust type used as an edge label. | 持有, 借用, `park_liveness`, `Storage::Unit` |
| Module names and headings | Translate descriptive words. Keep product names and stable technical abbreviations. | Compact 验证器, Runtime 热更新, MIR |
| Source and provenance | Preserve Rust, Rustdoc, paths, module names, hashes, versions, test and error identifiers, opcodes, units and coordinates. Translate surrounding commentary. | `verify/flow.rs:279`, `Await`, `StaleImage`, `32 MiB` |
| Walkthrough | Translate each explanation. Keep literal values, branch order, outcomes and the original test link. | `5 + 30 + 100 = 135` |

Use the [bilingual glossary](src/terms.ts) as the vocabulary reference.
It powers **Glossary** in the sidebar. Both languages are searchable.
Reuse a term’s label directly for matching titles and edges. For a new
concept, add both names and one short definition per language there.
Use full names for unfamiliar algorithms before using an abbreviation in
prose. Keep words such as Compact, Watch, Host, Native and Runtime in their
project-specific senses. In ordinary prose, describe what the code does.

## Explain a mechanism on first use

Name each overview step by the operation it performs. Describe what it
receives, what it does and how the result affects the next step. Mention
branches that skip steps. Define unfamiliar terms where they first matter,
such as Watch for inspecting local variables in a debugger. Keep the
overview focused on one worked example per module. Use the same test in
the example panel and walkthrough.

A reader can land directly on an internal flow. Its opening explanation
should state the purpose independently. Leave the sequence of operations
to the nodes. Distinguish the outcome of a real test from an illustrative
change to its inputs, and link examples to the relevant source.

## Describe the right object

- Distinguish a word PC from a decoded instruction ordinal. A prefix can
  change the former without adding another decoded instruction.
- Use **slot** for an indexed location, **slot bank** for a reference or
  scalar sequence and **outgoing window** for staged arguments.
- Distinguish required program roots from optional Watch roots. Explain
  whether a count is capacity, current usage or a remaining allowance.
- In reload text distinguish publication from adoption, an image ID from
  an epoch, and a retained VM unit from the current dispatch root. A node
  can show the version in its caption when the same type has two roles.
- Scope a field by its declaring type. The backward solver’s
  `liveness::Block` and the sealed flow’s `Block` describe different state.

## Editing and checking

[The graph model](src/model.ts) uses a single string for invariant text
and an English/Chinese pair for localized text. Node IDs, routes and source
anchors are independent of the selected language. Never translate by
matching substrings in Rust source. Keep navigation and search usable in
either language.

[Type definitions](scripts/definitions/) supply short captions and field
meanings for the selected snapshot. State what a field indexes, holds or
controls. Mention lifetime, units, absence or failure behavior where it
changes the meaning. Verify each description against the declaration and
its consumers. Reuse descriptions only if both fields have the same
meaning after transfer.

Run `npm run build` in this directory. The [snapshot step](scripts/snapshot.mjs)
checks both translations for each selected declaration, field and variant,
and rejects stale entries. It cannot establish semantic accuracy. Open the
result in both languages and check captions, long types, same-name
declarations, source jumps, the definitions switch and glossary search.
See the [build and source notes](README.md).
