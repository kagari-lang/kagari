//! Exercise the P4 boundary directly. The instruction lists contain only edges
//! and static uses, independent of the body decoder and execution verifier.

use super::*;
use crate::{
    patch::{Grant, Part},
    program::{
        FuncDebugInfo,
        contract::{Key, Static},
    },
    word::ResultSlot,
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::statics::StaticContract;
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty};

fn body(owner: &ModuleIdentity, name: &str, role: BodyRole) -> CompactFunction {
    CompactFunction {
        identity: ConcreteFunctionIdentity {
            declaration: DefinitionId::root(owner.clone())
                .unwrap()
                .child(DefinitionKind::Function, name, 0)
                .unwrap(),
            arguments: vec![],
            generated: None,
        },
        signature: Signature {
            params: vec![],
            result: Ty::builtin(BuiltinType::I32),
        },
        refs: vec![],
        scalars: vec![],
        max_out_refs: 0,
        max_out_scalars: 0,
        role,
        access: Visibility::Private,
        words: vec![],
        switches: vec![],
        interface_calls: vec![],
        debug: FuncDebugInfo::default(),
    }
}

fn existing(owner: &ModuleIdentity, permitted: &[usize]) -> Patch {
    let mut part = Part::new(owner.clone());
    part.cell_refs.push(Key {
        owner: owner.clone(),
        symbol: "state".into(),
        arguments: vec![],
    });
    Patch {
        modules: vec![part],
        grants: vec![Grant {
            cell: Row::new(ModuleRef::new(0), 0),
            permitted: permitted.iter().copied().map(FunctionRef::new).collect(),
        }],
        ..Patch::default()
    }
}

fn edge(opcode: Opcode, target: u32) -> DecodedInstruction {
    let operands = match opcode {
        Opcode::MakeClosure => Operands::MakeClosure {
            ref_base: 0,
            scalar_base: 0,
            dst: 0,
            target,
        },
        Opcode::MakeFuture => Operands::MakeFuture {
            ref_base: 0,
            scalar_base: 0,
            dst: 0,
            target,
        },
        Opcode::CallDirect | Opcode::CallHelper => Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Unit,
            target,
        },
        Opcode::LoadStaticScalar => Operands::Index {
            reg: 0,
            index: target,
        },
        _ => unreachable!(),
    };
    DecodedInstruction {
        start_pc: 0,
        next_pc: 2,
        opcode,
        operands,
    }
}

fn rejects(result: Result<Resolved, VerifyError>, expected: &str) {
    match result {
        Err(VerifyError::InvalidProduct {
            rule: Rule::Type,
            reason,
            ..
        }) => assert_eq!(reason, expected),
        other => panic!("expected V-TYPE {expected}, got {other:?}"),
    }
}

#[test]
fn extension_needs_the_full_installed_named_witness() {
    let owner = ModuleIdentity::single_file("supplier");
    let mut old = body(&owner, "next", BodyRole::Ordinary);
    old.identity.arguments.push(Ty::builtin(BuiltinType::I32));
    let permitted = HashTrieSetSync::from_iter([old.identity.clone()]);
    let witness = Witness {
        identity: &old.identity,
        access: old.access,
    };
    let mut fresh = old.clone();
    fresh.identity.arguments = vec![Ty::builtin(BuiltinType::Bool)];
    let mut patch = existing(&owner, &[0]);
    let row = patch.grants[0].cell;
    let check = |patch: &Patch, witness, evidence: bool| {
        resolve(
            patch,
            &[vec![]],
            |_| {
                Some(Installed {
                    witness,
                    permitted: &permitted,
                })
            },
            |cell, ids| evidence && cell == row && ids == [FunctionRef::new(0)],
            &CancellationToken::default(),
        )
    };
    patch.functions.push(Function::Add(fresh.clone()));
    let resolved = check(&patch, Some(witness), false).unwrap();
    assert_eq!(
        resolved.additions[&row],
        [(fresh.identity.clone(), fresh.access)]
    );
    assert_eq!(resolved.permitted[&row], [FunctionRef::new(0)]);
    rejects(check(&patch, None, false), "unproved local static owner");
    assert_eq!(
        check(&patch, None, true).unwrap().additions,
        resolved.additions
    );

    let mut nested = fresh.clone();
    nested.identity.declaration = old
        .identity
        .declaration
        .child(DefinitionKind::Function, "read", 0)
        .unwrap();
    patch.functions[0] = Function::Add(nested.clone());
    rejects(
        check(&patch, Some(witness), false),
        "unproved local static owner",
    );
    assert_eq!(
        check(&patch, Some(witness), true).unwrap().additions[&row],
        [(nested.identity, nested.access)]
    );

    let mut sibling = fresh.clone();
    sibling.identity.declaration = body(&owner, "other", BodyRole::Ordinary)
        .identity
        .declaration
        .child(DefinitionKind::Function, "next", 0)
        .unwrap();
    let mut wrong_arity = fresh.clone();
    wrong_arity.identity.arguments.clear();
    let mut wrong_access = fresh.clone();
    wrong_access.access = Visibility::Public;
    for invalid in [sibling, wrong_arity, wrong_access] {
        patch.functions[0] = Function::Add(invalid);
        rejects(
            check(&patch, Some(witness), true),
            "local static named owner mismatch",
        );
    }
    patch.functions[0] = Function::Replace(old.clone());
    rejects(
        check(&patch, None, true),
        "only a new local static can grant a replacement",
    );
    patch.functions[0] = Function::Add(fresh);
    patch.grants.push(patch.grants[0].clone());
    rejects(
        check(&patch, None, true),
        "duplicate or empty local static grant",
    );
}

#[test]
fn all_roots_of_a_relocated_cycle_must_be_granted() {
    let owner = ModuleIdentity::single_file("supplier");
    let remote = ModuleIdentity::single_file("remote");
    let mut patch = existing(&owner, &[4]);
    let mut alias = Part::new(remote.clone());
    alias.cell_refs = patch.modules[0].cell_refs.clone();
    patch.modules.push(alias);
    let mut named = body(&remote, "granted", BodyRole::Ordinary);
    named.identity.arguments.push(Ty::builtin(BuiltinType::I32));
    patch.functions = vec![
        Function::Replace(named.clone()),
        Function::Replace(body(&remote, "sibling", BodyRole::Ordinary)),
        Function::Add(body(&remote, "closure", BodyRole::Captured)),
        Function::Add(body(&remote, "resume", BodyRole::Resume)),
        Function::Add(body(&remote, "helper", BodyRole::Helper)),
        Function::Add(body(&remote, "recipe", BodyRole::Initializer)),
    ];
    let permitted = HashTrieSetSync::from_iter([patch.functions[0].identity().clone()]);
    let load = edge(Opcode::LoadStaticScalar, 0);
    let mut decoded = vec![
        vec![load, load, edge(Opcode::MakeClosure, 2)],
        vec![
            load,
            edge(Opcode::MakeClosure, 0),
            edge(Opcode::CallDirect, 0),
        ],
        vec![edge(Opcode::MakeFuture, 3)],
        vec![edge(Opcode::CallHelper, 4)],
        vec![edge(Opcode::CallHelper, 4), load],
        vec![],
    ];
    let check = |patch: &Patch, decoded: &[Vec<DecodedInstruction>]| {
        resolve(
            patch,
            decoded,
            |_| {
                Some(Installed {
                    witness: Some(Witness {
                        identity: &named.identity,
                        access: named.access,
                    }),
                    permitted: &permitted,
                })
            },
            |_, _| false,
            &CancellationToken::default(),
        )
    };
    let resolved = check(&patch, &decoded).unwrap();
    let defining = patch.grants[0].cell;
    let imported = Row::new(ModuleRef::new(1), 0);
    assert_eq!(resolved.permitted[&defining], [FunctionRef::new(4)]);
    assert_eq!(
        resolved.permitted[&imported],
        [FunctionRef::new(4), FunctionRef::new(0)]
    );
    assert!(resolved.additions[&defining].is_empty());
    for root in [1, 5] {
        decoded[root].push(edge(Opcode::CallHelper, 4));
        rejects(
            check(&patch, &decoded),
            "ungranted lexical root of local static grantee",
        );
        decoded[root].pop();
    }
    // The same helper may also be shared with a newly proved application.
    let mut fresh = named.clone();
    fresh.identity.arguments = vec![Ty::builtin(BuiltinType::Bool)];
    let mut shared = patch.clone();
    shared.functions[1] = Function::Add(fresh.clone());
    shared.grants[0].permitted.push(FunctionRef::new(1));
    decoded[1].push(edge(Opcode::CallHelper, 4));
    let both = check(&shared, &decoded).unwrap();
    assert_eq!(both.additions[&defining], [(fresh.identity, fresh.access)]);
    assert!(both.permitted[&imported].contains(&FunctionRef::new(1)));
    decoded[1].pop();
    decoded[0].clear();
    rejects(check(&patch, &decoded), "unattached local static grantee");
    patch.grants[0].cell = imported;
    rejects(
        check(&patch, &decoded),
        "grant must extend a defining installed local static",
    );
    patch.grants.clear();
    let no_extension = check(&patch, &decoded).unwrap();
    assert!(no_extension.permitted[&imported].is_empty());
}

#[test]
fn new_local_requires_initializer_and_supplied_ordinary_owners_or_precise_evidence() {
    let owner = ModuleIdentity::single_file("supplier");
    let mut patch = existing(&owner, &[]);
    patch.grants.clear();
    let row = Row::new(ModuleRef::new(0), 1);
    let declaration = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Static, "extra", 0)
        .unwrap();
    let mut initializer = body(&owner, "init", BodyRole::Initializer);
    initializer.identity.declaration = declaration.clone();
    let init = FunctionRef::new(0);
    let ordinary = FunctionRef::new(1);
    let helper = FunctionRef::new(2);
    let other = FunctionRef::new(3);
    patch.modules[0].module.statics.push(Static {
        contract: StaticContract {
            declaration,
            supplier: owner.clone(),
            name: "extra".into(),
            ty: Ty::builtin(BuiltinType::I32),
            mutable: true,
            visibility: Visibility::Private,
        },
        arguments: vec![],
        initializer: init,
        permitted: None,
    });
    patch.functions = vec![
        Function::Add(initializer),
        Function::Replace(body(&owner, "existing", BodyRole::Ordinary)),
        Function::Add(body(&owner, "child", BodyRole::Helper)),
        Function::Add(body(&owner, "other", BodyRole::Ordinary)),
    ];
    let check = |patch: &mut Patch, ids: &[FunctionRef], evidence: bool| {
        patch.modules[0].module.statics[0].permitted = Some(ids.to_vec());
        resolve(
            patch,
            &[vec![edge(Opcode::CallHelper, 2)], vec![], vec![], vec![]],
            |_| None,
            |cell, allowed| evidence && cell == row && allowed == ids,
            &CancellationToken::default(),
        )
    };
    let result = check(&mut patch, &[init, ordinary, helper], false).unwrap();
    assert!(result.additions.is_empty());
    assert!(result.permitted.is_empty());
    rejects(
        check(&mut patch, &[ordinary], true),
        "missing local static initializer grant",
    );
    rejects(
        check(&mut patch, &[init, init], true),
        "duplicate local static grantee",
    );
    for ids in [&[init, helper][..], &[init, ordinary, other]] {
        rejects(check(&mut patch, ids, false), "unproved local static owner");
        check(&mut patch, ids, true).unwrap();
    }
    patch.functions[3] = Function::Add(body(&owner, "foreign", BodyRole::Initializer));
    rejects(
        check(&mut patch, &[init, other], true),
        "foreign local static initializer grant",
    );
    let mut second = patch.modules[0].module.statics[0].clone();
    second.initializer = other;
    second.permitted = Some(vec![other, ordinary]);
    second.contract.declaration = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Static, "second", 0)
        .unwrap();
    second.contract.name = "second".into();
    patch.modules[0].module.statics.push(second);
    let ids = [init, ordinary, other];
    rejects(
        check(&mut patch, &ids, false),
        "unproved local static owner",
    );
    check(&mut patch, &ids, true).unwrap();
    patch.functions[1] = Function::Reference(patch.functions[1].identity().clone());
    rejects(
        check(&mut patch, &[init, ordinary], true),
        "local static grantee must supply a body",
    );
}
