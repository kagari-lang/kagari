use crate::tests::common;
use kagari_base::identity::DefinitionKind;
use kagari_base::identity::definition::DefinitionId;
use kagari_bytecode::{
    program::{
        CompactModule, CompactProgram, CompactTarget,
        contract::{ExportTarget, Shape, Static},
    },
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
};
use kagari_exec::{
    declarations::{FnDecl, TraitDef, callable::CallableImplementation},
    exec_types::{PublicItem, TraitContract},
    ids::FunctionRef,
    statics::{StaticContract, StaticDescriptor},
    updates::{BodyClassification, UpdateEvidence},
};
use kagari_mir::program::verify_program as verify_mir_program;
use kagari_types::{
    declaration::FnSignatureCore,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use std::assert_matches;

const SOURCE: &str = r#"
pub struct Player {
    val secret: i32,
    pub(super) val internal: i32,
    pub(crate) val package_value: i32,
    pub var hp: i32,
}
pub fn make() -> Player { Player { secret: 1, internal: 2, package_value: 3, hp: 100 } }
"#;

fn player_layout(module: &CompactModule) -> usize {
    let player = DefinitionId::root(module.identity.clone())
        .unwrap()
        .child(DefinitionKind::Struct, "Player", 0)
        .unwrap();
    module
        .structures
        .iter()
        .position(|ty| matches!(ty.kind(), TyKind::Struct(layout) if layout.declaration == player))
        .expect("root Player layout")
}

#[test]
fn field_visibility_survives_source_free_artifacts() {
    let mir = common::mir_ok(SOURCE);
    let decoded = common::source_free_compact(&mir, &Default::default());
    let program = decoded.program();
    let module = &program.modules[program.root.index()];
    let ty = &module.structures[player_layout(module)];
    let layout = decoded.layout_definition(ty).unwrap().structure().unwrap();
    let expected = [
        Visibility::Private,
        Visibility::PublicCrate,
        Visibility::PublicCrate,
        Visibility::Public,
    ];
    assert_eq!(
        layout
            .fields
            .iter()
            .map(|f| f.visibility)
            .collect::<Vec<_>>(),
        expected
    );
    let definition = module
        .layouts
        .iter()
        .find_map(|decl| match &decl.shape {
            Shape::Structure(def) if def.declaration == layout.declaration => Some(def),
            _ => None,
        })
        .unwrap();
    assert!(std::ptr::eq(definition, layout));
}

#[test]
fn struct_operands_are_unique_within_the_module() {
    let mut draft = common::compact_ok(SOURCE);
    let module = &mut draft.modules[draft.root.index()];
    let player = player_layout(module);
    module.structures.push(module.structures[player].clone());
    assert_matches!(
        VerifiedCompactProgram::new(draft, &Default::default()).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "duplicate or inconsistent struct operand",
            ..
        }
    );
}

const METHODS: &str = r#"
pub struct Player { pub var hp: i32 }
impl Player {
    pub fn damage(self, amount: i32) -> i32 { self.hp = self.hp - amount; self.hp }
    fn secret(self) -> i32 { self.hp }
    pub(super) fn internal(self) -> i32 { self.secret() }
    pub(crate) fn package_only(self) -> i32 { self.hp }
    pub fn create(hp: i32) -> Player { Player { hp: hp } }
}
pub fn main() -> i32 { val player = Player::create(100); player.damage(20) + player.internal() }
"#;

#[test]
fn inherent_visibility_and_receiver_survive_source_free_artifacts() {
    let mir = common::mir_ok(METHODS);
    let decoded = common::source_free_compact(&mir, &Default::default());
    let program = decoded.program();
    let module = &program.modules[program.root.index()];
    let mut members = module
        .exports
        .iter()
        .filter_map(|export| {
            let ExportTarget::Member {
                receiver,
                has_receiver,
                target: CompactTarget::Function(id),
                ..
            } = &export.target
            else {
                return None;
            };
            let body = &program.functions[id.index()];
            assert_eq!(body.access, Visibility::Public);
            if *has_receiver {
                assert_eq!(&body.signature.params[0], receiver)
            } else {
                assert_eq!(&body.signature.result, receiver)
            }
            Some(export.name.as_str())
        })
        .collect::<Vec<_>>();
    members.sort();
    assert_eq!(members, ["create", "damage"]);
}

#[test]
fn inherent_declaration_receiver_and_executable_signature_are_checked() {
    let original = common::compact_ok(METHODS);
    for change_receiver in [false, true] {
        let mut forged = original.clone();
        let module = &mut forged.modules[forged.root.index()];
        let member = module
            .exports
            .iter_mut()
            .find(|item| item.name == "damage")
            .unwrap();
        let ExportTarget::Member {
            receiver,
            target: CompactTarget::Function(id),
            ..
        } = &mut member.target
        else {
            panic!("expected method")
        };
        if change_receiver {
            *receiver = Ty::builtin(BuiltinType::I32);
        } else {
            forged.functions[id.index()].signature.params[1] = Ty::builtin(BuiltinType::Bool);
        }
        assert!(rejects_after_wire(forged));
    }
    let mir = common::mir_ok(METHODS);
    let root = mir.root().clone();
    let mut modules = mir.into_unverified(&Default::default()).unwrap();
    let module = modules
        .modules
        .iter_mut()
        .find(|module| module.identity == root)
        .unwrap();
    let table = module
        .abi
        .public_items
        .iter_mut()
        .find_map(|item| match item {
            PublicItem::InherentTable(table) => Some(table),
            _ => None,
        })
        .unwrap();
    table.methods[0].signature.return_type = Ty::builtin(BuiltinType::Bool);
    assert!(verify_mir_program(modules, &Default::default()).is_err());
}

#[test]
fn initializer_cannot_alias_inherent_export_without_call_sites() {
    reject_callable_initializer(false);
}

#[test]
fn initializer_cannot_alias_trait_default_without_call_sites() {
    reject_callable_initializer(true);
}

#[test]
fn initializer_privacy_uses_declaration_identity_not_diagnostic_name() {
    let mir = common::mir_ok("pub fn make() -> i32 { 42 }");
    let root = mir.root().clone();
    let mut bytecode = common::compact_from_mir(&mir);
    let mut records = mir.into_unverified(&Default::default()).unwrap();
    records.exports = Default::default();
    bytecode.modules[bytecode.root.index()].exports.clear();
    bytecode.reload = None;
    let module = records
        .modules
        .iter_mut()
        .find(|module| module.identity == root)
        .unwrap();
    let initializer = module
        .functions
        .iter_mut()
        .find(|function| function.name == "make")
        .unwrap();
    let initializer_id = initializer.id;
    initializer.name = "hidden_diagnostic_name".into();
    let bytecode_initializer_id = bytecode
        .functions
        .iter()
        .position(|function| function.identity.declaration.name() == Some("make"))
        .map(FunctionRef::new)
        .unwrap();
    // Diagnostic labels and export paths cannot determine ABI callable authority.
    verify_mir_program(records.clone(), &Default::default()).unwrap();
    VerifiedCompactProgram::new(bytecode.clone(), &Default::default()).unwrap();
    let contract = StaticContract {
        declaration: DefinitionId::root(root.clone())
            .unwrap()
            .child(DefinitionKind::Static, "state", 0)
            .unwrap(),
        supplier: root.clone(),
        name: "state".into(),
        ty: Ty::builtin(BuiltinType::I32),
        mutable: false,
        visibility: Visibility::Private,
    };
    records
        .modules
        .iter_mut()
        .find(|module| module.identity == root)
        .unwrap()
        .module_slots
        .push(StaticDescriptor {
            contract: contract.clone(),
            initializer: initializer_id,
        });
    bytecode.modules[bytecode.root.index()]
        .statics
        .push(Static {
            contract,
            arguments: vec![],
            permitted: None,
            initializer: bytecode_initializer_id,
        });
    let mir_rejected = verify_mir_program(records, &Default::default()).is_err();
    let bytecode_rejected = matches!(
        VerifiedCompactProgram::new(bytecode, &Default::default()),
        Err(VerifyError::InvalidProduct {
            reason: "static descriptor or initializer signature",
            ..
        })
    );
    assert!(
        mir_rejected && bytecode_rejected,
        "public declaration accepted as initializer: MIR rejected={mir_rejected}, bytecode rejected={bytecode_rejected}"
    );
}

// This scalar body has no operands containing declaration references. Update only
// its authored and executable ownership edges when placing it under the trait.
fn move_authored_method(
    evidence: &mut UpdateEvidence,
    previous: &DefinitionId,
    method: &DefinitionId,
) {
    let replace = |id: &mut DefinitionId| {
        if id == previous {
            *id = method.clone();
        }
    };
    for source in &mut evidence.sources {
        replace(&mut source.declaration);
        for body in &mut source.bodies {
            replace(&mut body.declaration);
        }
    }
    for body in &mut evidence.bodies {
        replace(&mut body.requirement.origin.declaration);
        if let BodyClassification::Named(declaration) = &mut body.classification {
            replace(declaration);
        }
    }
    for target in &mut evidence.targets {
        replace(&mut target.application.declaration);
        replace(&mut target.body.declaration);
    }
    for declaration in &mut evidence.source_manifest.as_mut().unwrap().declarations {
        replace(&mut declaration.declaration);
    }
}

fn reject_callable_initializer(trait_default: bool) {
    let mir = common::mir_ok("pub struct Widget {} impl Widget { pub fn make() -> i32 { 42 } }");
    let root = mir.root().clone();
    let mut records = mir.into_unverified(&Default::default()).unwrap();
    if trait_default {
        let module = records
            .modules
            .iter_mut()
            .find(|module| module.identity == root)
            .unwrap();
        let root_id = DefinitionId::root(root.clone()).unwrap();
        let declaration = root_id.child(DefinitionKind::Trait, "Factory", 0).unwrap();
        let method = declaration
            .child(DefinitionKind::Method, "make", 0)
            .unwrap();
        let contract = TraitContract {
            declaration,
            abi: TraitDef {
                name: "Factory".into(),
                generic_params: vec![],
                bounds: vec![],
                supertraits: vec![],
                associated_consts: vec![],
                associated_types: vec![],
                conversion_adapter: None,
                methods: vec![FnDecl {
                    implementation: CallableImplementation::Script,
                    host_policy: None,
                    method_policy: Default::default(),
                    signature: FnSignatureCore {
                        name: "make".into(),
                        generic_params: vec![],
                        bounds: vec![],
                        params: vec![],
                        return_type: Ty::builtin(BuiltinType::I32),
                    },
                }],
            },
        };
        module
            .abi
            .public_items
            .retain(|item| !matches!(item, PublicItem::InherentTable(_)));
        module.abi.trait_contracts.push(contract);
        let function = module
            .functions
            .iter_mut()
            .find(|function| {
                function.instance.declaration.kind() == Some(DefinitionKind::Method)
                    && function.instance.declaration.name() == Some("make")
            })
            .unwrap();
        let old_method = function.instance.declaration.clone();
        function.instance.declaration = method.clone();
        module
            .abi
            .named_declarations
            .iter_mut()
            .find(|record| record.declaration == old_method)
            .unwrap()
            .declaration = method.clone();
        move_authored_method(
            &mut records.update_evidence.publication,
            &old_method,
            &method,
        );
    }
    verify_mir_program(records.clone(), &Default::default()).unwrap();
    let module = records
        .modules
        .iter_mut()
        .find(|module| module.identity == root)
        .unwrap();
    let target = module
        .functions
        .iter()
        .find(|function| {
            function
                .instance
                .declaration
                .name()
                .is_some_and(|name| name == "make")
        })
        .unwrap();
    let initializer = target.id;
    assert!(target.params.is_empty());
    let root_id = DefinitionId::root(module.identity.clone()).unwrap();
    let contract = StaticContract {
        declaration: root_id.child(DefinitionKind::Static, "state", 0).unwrap(),
        supplier: module.identity.clone(),
        name: "state".into(),
        ty: Ty::builtin(BuiltinType::I32),
        mutable: false,
        visibility: Visibility::Private,
    };
    module.module_slots.push(StaticDescriptor {
        contract,
        initializer,
    });
    assert!(verify_mir_program(records, &Default::default()).is_err());
}

#[test]
fn native_inherent_exports_cannot_redefine_registered_signatures() {
    let original = common::mir_ok("pub fn main() -> u64 { \"abc\".len() }")
        .into_unverified(&Default::default())
        .unwrap();
    for corruption in 0..4 {
        let mut forged = original.clone();
        let (module, table) = forged
            .modules
            .iter_mut()
            .find_map(|module| {
                let table = module.abi.public_items.iter().position(|item| {
                    matches!(item, PublicItem::InherentTable(table)
                    if table.for_type == Ty::builtin(BuiltinType::String))
                })?;
                Some((module, table))
            })
            .unwrap();
        let PublicItem::InherentTable(table) = &mut module.abi.public_items[table] else {
            unreachable!()
        };
        let method = table
            .methods
            .iter_mut()
            .find(|method| method.signature.name == "len")
            .unwrap();
        match corruption {
            0 => method.signature.return_type = Ty::builtin(BuiltinType::Bool),
            1 => method.signature.params[0].name = "ordinary_parameter".into(),
            2 => method.signature.params[0].mutable = !method.signature.params[0].mutable,
            _ => module
                .abi
                .native_declarations
                .retain(|declaration| declaration.function.signature.name != "len"),
        }
        assert!(verify_mir_program(forged, &Default::default()).is_err());
    }
}

#[test]
fn same_named_inherent_members_keep_distinct_owners_and_private_changes_stay_private() {
    let source = r#"
        pub struct Left { val value: i32 }
        pub struct Right { val value: bool }
        impl Left { pub fn get(self) -> i32 { self.value } fn private(self) -> i32 { 1 } }
        impl Right { pub fn get(self) -> bool { self.value } }
        pub fn main() -> (i32, bool) { (Left { value: 1 }.get(), Right { value: true }.get()) }
    "#;
    let original = common::compact_ok(source);
    let changed = common::compact_ok(&source.replace(
        "private(self) -> i32 { 1 }",
        "private(self) -> bool { true }",
    ));
    let items = &original.modules[original.root.index()].exports;
    assert_eq!(items, &changed.modules[changed.root.index()].exports);
    let methods = items.iter().filter(|e| e.name == "get").collect::<Vec<_>>();
    assert_eq!(methods.len(), 2);
    assert_ne!(methods[0].target, methods[1].target);
    let mut forged = original.clone();
    forged.modules[forged.root.index()]
        .exports
        .push(methods[0].clone());
    assert!(rejects_after_wire(forged));
}

fn rejects_after_wire(forged: CompactProgram) -> bool {
    let cancel = Default::default();
    let bytes = wire::encode(&forged, &cancel).expect("the forgery keeps bounded wire records");
    let decoded = wire::decode(&bytes, &cancel).expect("the forgery keeps canonical wire shape");
    matches!(
        VerifiedCompactProgram::new(decoded, &cancel),
        Err(VerifyError::InvalidProduct { .. })
    )
}
