//! Visible behavior must survive delivery without source or producer-only facts.

use kagari::engine::source::{ArtifactOptions, CheckedModule, SourceSession, export};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::{JitMode, engine::with_jit};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    artifact::CompactArtifact,
    edit::rewrite,
    patch::{Authority, Error as BytecodeError, Function, Patch},
    program::{ModuleRef, contract::Row},
    verify::{Rule, VerifiedCompactProgram, VerifyError},
    word::{DecodedInstruction, Operands},
};
use kagari_compiler::{
    bytecode::compact_emit::emit_patch,
    source::{admission::CheckedCompilation, program::lower_changes},
};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::{
    BindError, Engine, SharedProgram, StringRoot, Update, patch::Error as PatchError,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use kagari_types::{
    language::binding::{bounded_range, range_declaration},
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use std::{collections::HashSet, slice};

pub(super) fn build(session: &SourceSession, uri: &str, source: &str) -> CompactArtifact {
    let checked = session
        .compile_source(SourceFile::new(uri, source))
        .unwrap();
    export(&checked, Default::default()).unwrap()
}

pub(super) fn load(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (product, source) = CompactArtifact::from_bytes(bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    product
}

pub(super) fn engines(engine: impl Fn() -> Engine) -> impl IntoIterator<Item = (Engine, bool)> {
    [
        (engine(), false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (with_jit(engine(), JitMode::Eager).unwrap(), true),
    ]
}

// Rebuild the stripped package directly from the edited instructions.
pub(super) fn change_instruction(
    original: &VerifiedCompactProgram,
    index: usize,
    op: &DecodedInstruction,
    operands: Operands,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let mut draft = original.program().clone();
    rewrite(&mut draft.functions[index], cancel, |item| {
        vec![(
            item.opcode,
            if item.start_pc == op.start_pc {
                operands
            } else {
                item.operands
            },
        )]
    })
    .unwrap();
    let candidate = VerifiedCompactProgram::new(draft, cancel).unwrap();
    CompactArtifact::from_verified(candidate, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap()
}

// A new specialization of a fixed library or a new table for an existing
// receiver needs the checked compiler selection, even on a stripped base.
struct Approved<'a>(&'a CheckedCompilation<'a>, &'a [Vec<ModuleRef>]);

impl Authority for Approved<'_> {
    fn writable(&self, owner: &ModuleIdentity) -> bool {
        self.0.module(owner).is_some()
    }

    fn dependencies(&self) -> &[Vec<ModuleRef>] {
        self.1
    }

    fn relationship(&self, patch: &Patch, row: Row) -> bool {
        self.writable(&patch.modules[row.owner.index()].module.identity)
    }

    fn lexical(&self, _: &Patch, _: Row, _: &[FunctionRef]) -> bool {
        false
    }
}

pub(super) fn standard_editor<'a>(
    first: &CheckedModule,
    cancel: &'a CancellationToken,
) -> impl FnMut(&SharedProgram, &str) + 'a {
    standard_editor_with(first, cancel, |_, _| {})
}

fn standard_editor_with<'a>(
    first: &CheckedModule,
    cancel: &'a CancellationToken,
    mut before_publish: impl FnMut(&Patch, &Approved<'_>) + 'a,
) -> impl FnMut(&SharedProgram, &str) + 'a {
    let session = SourceSession::standard(None, cancel).unwrap();
    let uri = first.source_name.clone();
    let mut previous = first.program().clone();
    let modules = portable::evidence(cancel).unwrap();
    let evidence: Vec<_> = modules
        .iter()
        .filter(|m| previous.dependencies(&m.identity).is_some())
        .map(|m| (&m.identity, m))
        .collect();
    let mut baseline =
        CheckedCompilation::from_program_with_provider_evidence(&previous, &evidence, cancel)
            .unwrap()
            .baseline(cancel)
            .unwrap();
    let options = ArtifactOptions::default().lowering;
    move |program, text| {
        let base = program.patch_base();
        let directory = base.directory().unwrap();
        let input = session
            .analyze_source(SourceFile::new(&uri, text), cancel)
            .unwrap();
        let (checked, changes) = input
            .snapshot()
            .check_update(input.root(), &previous, cancel)
            .unwrap();
        let compilation =
            CheckedCompilation::for_changes(&checked, &baseline, &changes, cancel).unwrap();
        let mir = lower_changes(&compilation, &options, directory, &changes).unwrap();
        let emitted = emit_patch(&mir, directory, options.optimization.level, cancel).unwrap();
        let next = compilation.baseline(cancel).unwrap();
        let approval = Approved(&compilation, &emitted.dependencies);
        before_publish(&emitted.patch, &approval);
        let update = base.prepare(emitted.patch, &approval, cancel).unwrap();
        program.publish(update).unwrap();
        previous = checked;
        baseline = next;
    }
}

// Use a complete, well-typed body with the same endpoint fields. Only the
// installed result contract prevents it from replacing pair.
fn inclusive_replacement(patch: &Patch) -> Patch {
    let mut changed = patch.clone();
    let mut inclusive = patch
        .functions
        .iter()
        .find(|f| f.identity().declaration.name() == Some("inclusive"))
        .unwrap()
        .body()
        .unwrap()
        .clone();
    let Some(Function::Replace(pair)) = changed
        .functions
        .iter_mut()
        .find(|f| f.identity().declaration.name() == Some("pair"))
    else {
        panic!("expected a replacement for pair")
    };
    inclusive.identity = pair.identity.clone();
    *pair = inclusive;
    changed
}

#[test]
fn stripped_range_patch_publishes_first_string_layout_atomically() {
    const LIVE: &str = include_str!("../fixtures/embedding/reload/range-v1.kgr");
    const NEXT: &str = include_str!("../fixtures/embedding/reload/range-v2.kgr");
    let cancel = CancellationToken::default();
    let original = SourceSession::standard(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("memory:///range.kgr", LIVE))
        .unwrap();
    let bytes = export(&original, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let owners = HashSet::from([original.module_identity().clone()]);
    let strings = [Ty::builtin(BuiltinType::String)];
    let text = Ty::value_struct(NominalTy {
        declaration: range_declaration(RangeKind::Exclusive),
        arguments: strings.to_vec(),
        associated_types: Default::default(),
    });
    let program = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine()
        .link(load(&bytes, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let previous = program.patch_predecessor().unwrap();
    let pair = program
        .bind_struct_as::<(i32, i32)>("pair", "Interval", &[Ty::builtin(BuiltinType::I32)])
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let mut endpoints = || {
        let span = actor
            .call_struct_with_cancel(&pair, (2, 7), &cancel)
            .unwrap();
        ["start", "end"].map(|name| {
            actor
                .reflect_get_field::<i32>(&span, name, &cancel)
                .unwrap()
        })
    };
    assert_eq!(endpoints(), [2, 7]);
    assert!(!program.patch_base().directory().unwrap().has_layout(&text));

    standard_editor_with(&original, &cancel, |patch, approval| {
        let mut reject = |result: Result<Update, PatchError>, expected, why| {
            let error = result.err().expect("invalid range patch was accepted");
            let PatchError::Patch(BytecodeError::Verify(VerifyError::InvalidProduct {
                rule,
                reason,
                ..
            })) = error
            else {
                panic!("unexpected rejection: {error:?}")
            };
            assert_eq!((rule, reason), (expected, why));
            assert_eq!(program.patch_predecessor(), Some(previous));
            assert!(!program.patch_base().directory().unwrap().has_layout(&text));
            assert!(matches!(program.function("text"), Err(BindError::Missing)));
            assert_eq!(endpoints(), [2, 7]);
        };
        let bytes = patch.encode(previous, &cancel).unwrap();
        reject(
            program.patch_base().prepare_bytes(&bytes, &owners, &cancel),
            Rule::Link,
            "unauthorized module changes",
        );

        let mut missing = patch.clone();
        for part in &mut missing.modules {
            part.module.layouts.retain(|layout| layout.ty() != text);
        }
        missing.extra_layouts.push(text.clone());
        reject(
            program.patch_base().prepare(missing, approval, &cancel),
            Rule::Type,
            "missing closed layout",
        );
        reject(
            program
                .patch_base()
                .prepare(inclusive_replacement(patch), approval, &cancel),
            Rule::Update,
            "replacement contract",
        );
    })(&program, NEXT);

    assert_ne!(program.patch_predecessor().unwrap(), previous);
    assert!(program.patch_base().directory().unwrap().has_layout(&text));
    assert_eq!(endpoints(), [7, 2]);
    assert_eq!(program.public_type("Interval", &strings).unwrap().ty, text);
    let make = program
        .bind_struct_as::<(StringRoot, StringRoot)>("text", "Interval", &strings)
        .unwrap();
    let lo = actor.root_string_with_cancel("left", &cancel).unwrap();
    let hi = actor.root_string_with_cancel("right", &cancel).unwrap();
    let span = actor
        .call_struct_with_cancel(&make, (&lo, &hi), &cancel)
        .unwrap();
    for (name, expected) in [("start", "left"), ("end", "right")] {
        let value = actor
            .reflect_get_field::<StringRoot>(&span, name, &cancel)
            .unwrap();
        assert_eq!(actor.borrow(&value).unwrap(), expected);
    }
}

#[test]
fn stripped_range_edits_match_fresh_builds_and_keep_the_last_protocol_user_alive() {
    const SOURCE: &str = include_str!("../fixtures/embedding/reload/range-loop.kgr");
    const URI: &str = "memory:///range-loop.kgr";
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let original = session
        .compile_source(SourceFile::new(URI, SOURCE))
        .unwrap();
    let bytes = export(&original, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();

    // Each change edits only the loop, the generic call site or the ordinary
    // callee. A retained closure must keep the loop selected when it was saved.
    let manual = SOURCE.replace("    10", "    20").replace(
        "for n in start..5 {",
        "val cursor = (start..5).iter(); while val Some(n) = cursor.next() {",
    );
    let closed = SOURCE
        .replace("    10", "    30")
        .replace("start..5", "start..=5");
    let wide = SOURCE
        .replace("    10", "    40")
        .replace("start..5", "(start as u64)..=6u64")
        .replace(
            "            result += n;",
            "            result += n as i32;",
        )
        .replace("total(0..3)", "total([7, 11])");
    let versions = [
        (&manual[..], 33, 30),
        (&closed[..], 48, 40),
        (&wide[..], 79, 50),
        (SOURCE, 23, 20),
    ]
    .map(|(source, expected, saved)| {
        let full = build(&session, URI, source).to_bytes(&cancel).unwrap();
        (source, expected, saved, full)
    });
    let first = load(&versions[0].3, &cancel);
    let open = first
        .program()
        .functions
        .iter()
        .find(|f| {
            f.identity.declaration.name() == Some("iter")
                && matches!(f.signature.params.as_slice(), [ty] if bounded_range(ty).is_some())
        })
        .unwrap();
    let next = first
        .program()
        .functions
        .iter()
        .find(|f| {
            f.identity.declaration.name() == Some("next")
                && f.signature.params.as_slice() == slice::from_ref(&open.signature.result)
        })
        .unwrap();
    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let program = engine
            .link(load(&bytes, &cancel), &cancel)
            .unwrap()
            .into_shared();
        let installed = |id| {
            program
                .patch_base()
                .directory()
                .unwrap()
                .signature(id)
                .is_some()
        };
        for method in [open, next] {
            assert!(!installed(&method.identity));
        }
        let fresh = program.bind::<(i32,), i32>("fresh").unwrap();
        let save = program.bind::<(i32,), ()>("save").unwrap();
        let saved = program.bind::<(), i32>("saved").unwrap();
        let mut actor = program.runtime(Default::default());
        assert_eq!(actor.call(fresh, (1,)).unwrap(), 23);
        let mut edit = standard_editor(&original, &cancel);
        for (index, (text, expected, retained, full)) in versions.iter().enumerate() {
            edit(&program, text);
            let product = load(full, &cancel);
            for method in [open, next] {
                assert!(installed(&method.identity));
                assert_eq!(
                    product
                        .program()
                        .functions
                        .iter()
                        .any(|f| f.identity == method.identity),
                    index == 0
                );
            }
            let rebuilt = engine.link(product, &cancel).unwrap();
            let current = rebuilt.bind::<(i32,), i32>("fresh").unwrap();
            let mut clean = rebuilt.runtime(Default::default());
            assert_eq!(clean.call(current, (1,)).unwrap(), *expected);
            if index == 0 {
                actor.call(save, (1,)).unwrap();
            }
            actor.start_backend_observation();
            assert_eq!(actor.call(fresh, (1,)).unwrap(), *expected);
            assert_eq!(actor.call(saved, ()).unwrap(), *retained);
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!(counts.jit > 0, jit);
            assert_eq!(counts.interpreted > 0, !jit);
        }
    }
}
