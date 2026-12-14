use kagari_base::identity::wire::PortableDefinitionTable;
use kagari_types::{
    callable::Signature,
    declaration::FnSignatureCore,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};
mod correspondence;
mod initializers;
mod native;
mod repairs;

use crate::declarations::{
    FnDecl, NativeDeclaration,
    callable::{CallableImplementation, MethodPolicy},
};
use crate::{
    call_contracts::{construction::ConstructionMethod, interface::InterfaceCallContract},
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, MAX_EXECUTABLE_NESTING,
        named::correspondence::DeclarationCorrespondence, proofs::ProofCatalog,
        wire::module::ConcreteFunctionIdentityRecord,
    },
    ids::FunctionRef,
    native_import::NativeImport,
    updates::{
        admission::{Inventory, validate_executable_edges, validate_inventory},
        demands::{
            Coverage, NativeClosure, Publication, check_coverage, expand_requests,
            publication_demands,
        },
        initializers::compare_initializers,
        limits::{Budget, Limits, UpdateError},
        wire::{DemandEnvelopeRecord, UpdateEvidenceRecord},
        *,
    },
};
use bincode::{DefaultOptions, Options};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId, references::DefinitionReferences,
    },
};
use std::{collections::HashSet, sync::Arc};

struct Fixture {
    root: DefinitionId,
    cancel: CancellationToken,
}

impl Fixture {
    fn new() -> Self {
        let root = DefinitionId::root(ModuleIdentity::single_file("update.kgr")).unwrap();
        Self {
            root,
            cancel: CancellationToken::default(),
        }
    }

    fn identity(&self, name: &str) -> ConcreteFunctionIdentity {
        ConcreteFunctionIdentity {
            generated: None,
            declaration: self.root.child(DefinitionKind::Function, name, 0).unwrap(),
            arguments: vec![],
        }
    }

    fn body(&self, name: &str, calls: Vec<CallRequirement>) -> BodyRecord {
        let origin = self.identity(name);
        BodyRecord {
            classification: BodyClassification::Named(origin.declaration.clone()),
            requirement: BodyRequirement { origin, calls },
            signature: Signature {
                params: vec![],
                result: Ty::builtin(BuiltinType::I32),
            },
            captures: vec![],
            initializer_code: None,
            actual_format: 1,
            actual_instructions: vec![CanonicalInstruction {
                opcode: 1,
                operands: vec![CanonicalOperand::Signed(1)],
            }],
        }
    }

    fn evidence(&self) -> UpdateEvidence {
        let helper = self.body("helper", vec![]);
        let hash = self.body(
            "hash",
            vec![CallRequirement::Direct(helper.requirement.origin.clone())],
        );
        let handler = self.body(
            "handler",
            vec![CallRequirement::Direct(helper.requirement.origin.clone())],
        );
        let sources = vec![SourceRecord {
            declaration: hash.requirement.origin.declaration.clone(),

            tokens: vec![],
            inputs: vec![],
            calls: vec![],
            bodies: vec![hash.requirement.origin.clone()],
        }];
        let bodies = vec![hash, helper, handler];
        let targets = bodies
            .iter()
            .enumerate()
            .map(|(index, body)| CurrentTarget {
                application: body.requirement.origin.clone(),
                body: body.requirement.origin.clone(),
                module: 0,
                function: FunctionRef::new(index),
            })
            .collect();
        UpdateEvidence {
            source_manifest: None,
            sources,
            bodies,
            initializers: vec![],
            targets,
            selections: vec![],
        }
    }

    fn preserve_initializer(body: &mut BodyRecord) {
        body.initializer_code = Some(InitializerCode {
            format: body.actual_format,
            instructions: body.actual_instructions.clone(),
        });
    }

    fn initializer_evidence(&self) -> UpdateEvidence {
        let mut evidence = self.evidence();
        let declaration = self.root.child(DefinitionKind::Static, "hash", 0).unwrap();
        evidence.bodies[0].requirement.origin.declaration = declaration.clone();
        evidence.sources[0].declaration = declaration.clone();
        evidence.sources[0].bodies = vec![evidence.bodies[0].requirement.origin.clone()];
        evidence.initializers.push(StaticInitializer {
            declaration: declaration.clone(),
        });
        evidence.sources[0].tokens = vec![SourceToken {
            kind: 1,
            text: "helper".into(),
        }];
        evidence.sources[0].inputs = vec![CanonicalOperand::Declaration(
            self.identity("helper").declaration,
        )];
        evidence.bodies[0].classification = BodyClassification::StaticInitializer(declaration);
        Self::preserve_initializer(&mut evidence.bodies[0]);
        evidence.targets.remove(0);
        evidence
    }

    fn direct_declarations(&self) -> HashSet<DefinitionId> {
        ["hash", "helper", "handler"]
            .map(|name| self.identity(name).declaration)
            .into()
    }

    fn catalog(&self) -> ProofCatalog<'static> {
        ProofCatalog::new(vec![], [], [], [], &self.cancel).unwrap()
    }

    fn budget(&self) -> Budget<'_> {
        Budget::new(Limits::default(), &self.cancel).unwrap()
    }
}

fn coverage(evidence: &UpdateEvidence) -> Coverage<'_> {
    Coverage {
        publication: Publication::verified(evidence),
        methods: &[],
        constructions: &[],
        layouts: &[],
        natives: &[],
    }
}

#[test]
fn retained_keys_are_bounded_before_application_and_coverage_hashes() {
    let f = Fixture::new();
    let mut body = f.identity("base");
    let wrap = |owner, site| ConcreteFunctionIdentity {
        declaration: f.root.clone(),
        arguments: vec![],
        generated: Some(Arc::new(GeneratedEntry::Closure {
            owner: Arc::new(owner),
            site,
            kind: ClosureKind::Sync,
        })),
    };
    for site in 1..MAX_EXECUTABLE_NESTING {
        body = wrap(body, site as u32);
    }
    f.budget().application(&body).unwrap();
    let open = wrap(
        ConcreteFunctionIdentity {
            arguments: vec![
                GenericParam {
                    owner: f.identity("base").declaration.into(),
                    position: 0,
                }
                .as_type(),
            ],
            ..f.identity("base")
        },
        1,
    );
    assert_eq!(
        f.budget().application(&open),
        Err(UpdateError::InvalidEvidence)
    );

    let mut short = Budget::new(
        Limits {
            records: MAX_EXECUTABLE_NESTING - 1,
            ..Limits::default()
        },
        &f.cancel,
    )
    .unwrap();
    assert_eq!(short.application(&body), Err(UpdateError::LimitExceeded));

    body = wrap(body, MAX_EXECUTABLE_NESTING as u32);
    assert_eq!(
        f.budget().application(&body),
        Err(UpdateError::LimitExceeded)
    );

    let envelope = DemandEnvelope {
        requirements: vec![CallRequirement::Direct(body.clone())],
    };
    let empty = UpdateEvidence {
        source_manifest: None,
        sources: vec![],
        bodies: vec![],
        initializers: vec![],
        targets: vec![],
        selections: vec![],
    };
    let coverage = coverage(&empty);
    let catalog = f.catalog();
    assert_eq!(
        check_coverage(&envelope, &coverage, &catalog, &mut f.budget()),
        Err(UpdateError::LimitExceeded)
    );
    let mut candidate = f.evidence();
    candidate.bodies[0].requirement.origin = body;
    assert_eq!(
        publication_demands(&candidate, &mut f.budget()),
        Err(UpdateError::LimitExceeded)
    );
}

#[test]
fn retained_target_wire_preserves_exact_specialization() {
    let f = Fixture::new();
    let body = ConcreteFunctionIdentity {
        arguments: vec![Ty::builtin(BuiltinType::I32)],
        ..f.identity("specialize")
    };
    let envelope = DemandEnvelope {
        requirements: vec![CallRequirement::Direct(body.clone())],
    };
    let encoding = PortableDefinitionTable::encode([&body.declaration]).unwrap();
    let decoding = encoding.table.decode().unwrap();
    let codec = DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian();
    let encoded = DemandEnvelopeRecord::encode(&envelope, &encoding, &mut f.budget()).unwrap();
    let bytes = codec.serialize(&encoded).unwrap();

    let identity = ConcreteFunctionIdentityRecord::encode(&body, &encoding, &f.cancel).unwrap();
    let expected = vec![(0_u32, identity)];
    assert_eq!(bytes, codec.serialize(&expected).unwrap());
    let decoded: DemandEnvelopeRecord = codec.deserialize(&bytes).unwrap();
    assert_eq!(
        decoded.decode(&decoding, &mut f.budget()).unwrap(),
        envelope
    );
}

#[test]
fn initializer_references_stay_fixed_but_ordinary_callees_can_change() {
    let f = Fixture::new();
    let mut old = f.initializer_evidence();
    old.bodies[1]
        .requirement
        .calls
        .push(CallRequirement::Direct(f.identity("handler")));
    let mut candidate = old.clone();
    candidate.bodies[2].actual_instructions[0].opcode = 2;
    candidate.bodies[1].actual_instructions[0].opcode = 3;
    compare_initializers(&old, &candidate, &mut f.budget()).unwrap();
    candidate.sources[0].inputs[0] = CanonicalOperand::Declaration(f.identity("other").declaration);
    assert!(matches!(
        compare_initializers(&old, &candidate, &mut f.budget()),
        Err(UpdateError::InitializerChange { .. })
    ));
}

#[test]
fn initializer_tokens_remain_frozen_even_when_instructions_are_identical() {
    let f = Fixture::new();
    let mut old = f.initializer_evidence();
    old.sources[0].tokens = vec![
        SourceToken {
            kind: 2,
            text: "1".into(),
        },
        SourceToken {
            kind: 3,
            text: "+".into(),
        },
        SourceToken {
            kind: 2,
            text: "2".into(),
        },
    ];
    let mut candidate = old.clone();
    candidate.sources[0].tokens = vec![SourceToken {
        kind: 2,
        text: "3".into(),
    }];
    assert_eq!(old.bodies, candidate.bodies);
    assert!(compare_initializers(&old, &candidate, &mut f.budget()).is_err());
}

#[test]
fn unknown_calls_do_not_freeze_unrelated_code_inventory_or_placement() {
    let f = Fixture::new();
    let mut old = f.initializer_evidence();
    old.bodies[0].requirement.calls.extend([
        CallRequirement::Unknown(UnknownReason::FunctionValue),
        CallRequirement::Unknown(UnknownReason::InterfaceDispatch),
        CallRequirement::Unknown(UnknownReason::NativeReentry),
    ]);
    let mut candidate = old.clone();
    candidate.targets[0].function = FunctionRef::new(9);
    candidate.bodies[2].actual_instructions[0].opcode = 9;
    candidate.bodies.push(f.body("added", vec![]));
    candidate
        .selections
        .push(CallRequirement::Layout(Ty::builtin(BuiltinType::I32)));
    compare_initializers(&old, &candidate, &mut f.budget()).unwrap();
}

#[test]
fn missing_unused_body_is_not_an_empty_certificate() {
    let f = Fixture::new();
    let old = f.evidence();
    let sources: Vec<_> = old
        .sources
        .iter()
        .map(|record| record.declaration.clone())
        .collect();
    let bodies: Vec<_> = old
        .bodies
        .iter()
        .map(|record| record.requirement.origin.clone())
        .collect();
    let inventory = Inventory {
        sources: &sources,
        bodies: &bodies,
        targets: &old.targets,
        initializers: &old.initializers,
        selections: &old.selections,
    };
    validate_inventory(&old, &inventory, &mut f.budget()).unwrap();
    let mut candidate = old.clone();
    let missing = candidate.bodies.pop().unwrap().requirement.origin;
    candidate.targets.pop();
    assert_eq!(
        validate_inventory(&candidate, &inventory, &mut f.budget()),
        Err(UpdateError::MissingBody(missing))
    );
}

#[test]
fn discarded_closure_keeps_its_outgoing_obligations_without_its_body() {
    let f = Fixture::new();
    let mut old = f.evidence();
    let parent = old.bodies[0].requirement.origin.clone();
    let child = ConcreteFunctionIdentity {
        declaration: f.root.clone(),
        arguments: vec![],
        generated: Some(Arc::new(GeneratedEntry::Closure {
            owner: Arc::new(parent.clone()),
            site: 0,
            kind: ClosureKind::Sync,
        })),
    };
    old.bodies[0].requirement.calls = vec![CallRequirement::RetainedBody(child.clone())];
    assert_eq!(
        publication_demands(&old, &mut f.budget()),
        Err(UpdateError::MissingBody(child.clone()))
    );

    let layout = Ty::builtin(BuiltinType::I32);
    let mut closure = f.body(
        "generated",
        vec![
            CallRequirement::Layout(layout.clone()),
            CallRequirement::Direct(f.identity("helper")),
        ],
    );
    closure.classification = BodyClassification::Closure(parent);
    closure.requirement.origin = child;
    old.bodies.push(closure);
    let history = publication_demands(&old, &mut f.budget()).unwrap();

    // Reordering or repeating checks in the closure does not change the set.
    let calls = &mut old.bodies.last_mut().unwrap().requirement.calls;
    calls.reverse();
    calls.push(CallRequirement::Layout(layout.clone()));
    let layouts = [layout.clone()];
    let mut reordered = coverage(&old);
    reordered.layouts = &layouts;
    assert_eq!(
        check_coverage(&history, &reordered, &f.catalog(), &mut f.budget()).unwrap(),
        history
    );

    // Neither the closure nor its layout is mentioned by the successor.
    let mut candidate = f.evidence();
    candidate.bodies[0].requirement.calls.clear();
    candidate.bodies[2].requirement.calls.clear();
    assert_eq!(
        expand_requests(
            &history,
            &coverage(&candidate),
            &f.catalog(),
            &mut f.budget()
        )
        .unwrap()
        .layouts,
        [layout]
    );
    assert_eq!(
        check_coverage(
            &history,
            &coverage(&candidate),
            &f.catalog(),
            &mut f.budget()
        ),
        Err(UpdateError::MissingCoverage)
    );
    let mut available = coverage(&candidate);
    available.layouts = &layouts;
    let union = check_coverage(&history, &available, &f.catalog(), &mut f.budget()).unwrap();
    assert_eq!(union, history);
    let missing = candidate.targets.remove(1).application;
    assert_eq!(
        check_coverage(&union, &coverage(&candidate), &f.catalog(), &mut f.budget()),
        Err(UpdateError::MissingTarget(missing))
    );
}

#[test]
fn bounded_wire_roundtrip_and_correspondence_do_not_depend_on_process_ids() {
    let f = Fixture::new();
    let original = f.initializer_evidence();
    let mut references = vec![];
    original
        .visit_definition_ids(
            &mut |id| {
                references.push(id.clone());
                Ok(())
            },
            &f.cancel,
        )
        .unwrap();
    let encoding = PortableDefinitionTable::encode(&references).unwrap();
    let mut materialized = f.budget();
    let record = UpdateEvidenceRecord::encode(&original, &encoding, &mut materialized).unwrap();
    let codec = DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
        .with_limit(64 * 1024 * 1024);
    let bytes = codec.serialize(&record).unwrap();
    let mut streamed = Vec::new();
    let mut charged = f.budget();
    UpdateEvidenceRecord::write_canonical(&original, &encoding, &mut charged, &mut streamed)
        .unwrap();
    assert_eq!(streamed, bytes);
    assert_eq!(charged.remaining().bytes, materialized.remaining().bytes);
    assert_eq!(
        charged.remaining().records,
        materialized.remaining().records
    );
    assert_eq!(charged.remaining().visits, materialized.remaining().visits);
    let exact = Limits {
        bytes: bytes.len(),
        records: Limits::default().records - materialized.remaining().records,
        visits: Limits::default().visits - materialized.remaining().visits + references.len(),
        applications: 0,
    };
    let account = |limits| {
        admission::charge_evidence(&original, &mut Budget::new(limits, &f.cancel).unwrap())
    };
    account(exact).unwrap();
    for short in [
        Limits {
            bytes: exact.bytes - 1,
            ..exact
        },
        Limits {
            records: exact.records - 1,
            ..exact
        },
        Limits {
            visits: exact.visits - 1,
            ..exact
        },
    ] {
        assert_eq!(account(short), Err(UpdateError::LimitExceeded));
    }
    let record: UpdateEvidenceRecord = codec.deserialize(&bytes).unwrap();
    let decoding = encoding.table.decode().unwrap();
    let decoded = record.decode(&decoding, &mut f.budget()).unwrap();
    let mut correspondence = DeclarationCorrespondence::new();
    let old = correspondence.import(&original, [], &f.cancel).unwrap();
    let new = correspondence.import(&decoded, [], &f.cancel).unwrap();
    assert_eq!(old, new);
    compare_initializers(&old, &new, &mut f.budget()).unwrap();
    let invalid = u64::MAX.to_le_bytes();
    assert!(codec.deserialize::<UpdateEvidenceRecord>(&invalid).is_err());
}

#[test]
fn dynamic_coverage_includes_each_candidate_receiver_and_never_uses_old_bodies() {
    let f = Fixture::new();
    let mut candidate = f.evidence();
    let interface = NominalTy {
        declaration: f.root.child(DefinitionKind::Trait, "Read", 0).unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let call = CallRequirement::Interface(Box::new(InterfaceCallContract {
        constructions: vec![],
        normalizations: vec![],
        receiver: None,
        operations: vec![],
        interface: interface.clone(),
        method_slot: 0,
        arguments: vec![],
    }));
    let methods = [
        ConstructionMethod {
            interface: interface.clone(),
            receiver: Ty::builtin(BuiltinType::I32),
            slot: 0,
            body: candidate.bodies[1].requirement.origin.clone(),
            parameters: vec![],
            arguments: vec![],
        },
        ConstructionMethod {
            interface,
            receiver: Ty::builtin(BuiltinType::Bool),
            slot: 0,
            body: candidate.bodies[2].requirement.origin.clone(),
            parameters: vec![],
            arguments: vec![],
        },
    ];
    let mut envelope = publication_demands(&candidate, &mut f.budget()).unwrap();
    envelope.requirements.push(call);
    let mut available = coverage(&candidate);
    available.methods = &methods;
    check_coverage(&envelope, &available, &f.catalog(), &mut f.budget()).unwrap();
    let removed = candidate.bodies.pop().unwrap().requirement.origin;
    candidate.targets.pop();
    let mut available = coverage(&candidate);
    available.methods = &methods;
    assert_eq!(
        check_coverage(&envelope, &available, &f.catalog(), &mut f.budget()),
        Err(UpdateError::MissingTarget(removed))
    );
}

#[test]
fn native_callback_absence_is_not_sealed_no_reentry_evidence() {
    let f = Fixture::new();
    let candidate = f.evidence();
    let native = NativeImport {
        receiver_access: None,
        result_adapter: None,

        instance: f.identity("native"),
        binding: f.identity("binding").declaration,
        signature: Signature {
            params: vec![],
            result: Ty::builtin(BuiltinType::I32),
        },
        requirements: vec![],
        callables: vec![],
    };
    let mut envelope = publication_demands(&candidate, &mut f.budget()).unwrap();
    envelope
        .requirements
        .push(CallRequirement::Native(Box::new(NativeWitness::new(
            f.root.module(),
            native.clone(),
        ))));
    let declaration = NativeDeclaration {
        concrete_result: None,
        declaration: native.instance.declaration.clone(),
        function: FnDecl {
            host_policy: None,
            method_policy: MethodPolicy::default(),
            implementation: CallableImplementation::Native(native.binding.clone()),
            signature: FnSignatureCore {
                name: "native".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![],
                return_type: native.signature.result.clone(),
            },
        },
        callable_requirements: vec![],
    };
    let catalog = ProofCatalog::new(vec![], [], [], [&declaration], &f.cancel).unwrap();
    let unproved = [NativeClosure::borrowed(f.root.module(), &native)];
    let mut available = coverage(&candidate);
    available.natives = &unproved;
    check_coverage(&envelope, &available, &catalog, &mut f.budget()).unwrap();

    // Same import, no adapter to infer ownership from: the other module still
    // cannot cover the exact witness of this importer.
    let other = ModuleIdentity::single_file("other-importer.kgr");
    let misplaced = [NativeClosure::borrowed(&other, &native)];
    available.natives = &misplaced;
    assert_eq!(
        check_coverage(&envelope, &available, &catalog, &mut f.budget()),
        Err(UpdateError::InvalidEvidence)
    );
    assert_eq!(
        expand_requests(&envelope, &available, &catalog, &mut f.budget()).unwrap(),
        DemandRequests {
            native_witnesses: vec![NativeWitness::new(f.root.module(), native.clone())],
            ..Default::default()
        },
    );

    // 1,500 call sites in one module used to revisit every equal import on
    // each call. A fixed per-site allowance leaves no room for that cross product.
    const SITES: usize = 1_500;
    let repeated_imports = vec![unproved[0].clone(); SITES];
    let mut repeated = envelope.clone();
    repeated.requirements = vec![envelope.requirements.last().unwrap().clone(); SITES];
    available.natives = &repeated_imports;
    let mut linear = Budget::new(
        Limits {
            visits: 32 * SITES,
            records: 32 * SITES,
            ..Limits::default()
        },
        &f.cancel,
    )
    .unwrap();
    check_coverage(&repeated, &available, &catalog, &mut linear).unwrap();
    let sealed = [NativeClosure {
        callbacks: Some(&[]),
        ..NativeClosure::borrowed(f.root.module(), &native)
    }];
    available.natives = &sealed;
    check_coverage(&envelope, &available, &catalog, &mut f.budget()).unwrap();
    let callbacks = [CallRequirement::Direct(f.identity("absent_callback"))];
    let trusted = [NativeClosure {
        callbacks: Some(&callbacks),
        ..NativeClosure::borrowed(f.root.module(), &native)
    }];
    available.natives = &trusted;
    assert_eq!(
        check_coverage(&envelope, &available, &catalog, &mut f.budget()),
        Err(UpdateError::MissingTarget(f.identity("absent_callback")))
    );
}

#[test]
fn limits_and_cancellation_fail_instead_of_truncating() {
    let f = Fixture::new();
    let evidence = f.evidence();
    let mut budget = Budget::new(
        Limits {
            visits: 1,
            ..Limits::default()
        },
        &f.cancel,
    )
    .unwrap();
    assert_eq!(
        compare_initializers(&evidence, &evidence, &mut budget),
        Err(UpdateError::LimitExceeded)
    );
    let mut budget = Budget::new(
        Limits {
            applications: 0,
            ..Limits::default()
        },
        &f.cancel,
    )
    .unwrap();
    assert_eq!(
        publication_demands(&evidence, &mut budget),
        Err(UpdateError::LimitExceeded)
    );
    let encoding = PortableDefinitionTable::encode(&[
        f.identity("hash").declaration,
        f.identity("helper").declaration,
        f.identity("handler").declaration,
    ])
    .unwrap();
    let mut budget = Budget::new(
        Limits {
            bytes: 1,
            ..Limits::default()
        },
        &f.cancel,
    )
    .unwrap();
    assert!(matches!(
        UpdateEvidenceRecord::encode(&evidence, &encoding, &mut budget),
        Err(UpdateError::LimitExceeded)
    ));
    let envelope = publication_demands(&evidence, &mut f.budget()).unwrap();
    let mut budget = Budget::new(
        Limits {
            bytes: 1,
            ..Limits::default()
        },
        &f.cancel,
    )
    .unwrap();
    assert_eq!(
        check_coverage(&envelope, &coverage(&evidence), &f.catalog(), &mut budget),
        Err(UpdateError::LimitExceeded)
    );
    let mut too_wide = evidence.clone();
    too_wide.bodies[0].actual_instructions[0].operands = vec![CanonicalOperand::Local(0); 4097];
    assert!(matches!(
        UpdateEvidenceRecord::encode(&too_wide, &encoding, &mut f.budget()),
        Err(UpdateError::LimitExceeded)
    ));
    let mut distinct = Budget::new(
        Limits {
            applications: 3,
            ..Limits::default()
        },
        &f.cancel,
    )
    .unwrap();
    publication_demands(&evidence, &mut distinct).unwrap();
    publication_demands(&evidence, &mut distinct).unwrap();
    let mut budget = f.budget();
    f.cancel.cancel();
    assert_eq!(
        admission::charge_evidence(&evidence, &mut budget),
        Err(UpdateError::Cancelled)
    );
    assert_eq!(
        compare_initializers(&evidence, &evidence, &mut budget),
        Err(UpdateError::Cancelled)
    );
}
