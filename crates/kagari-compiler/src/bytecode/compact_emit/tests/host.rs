use super::source::function_index;
use crate::{
    bytecode::compact_emit::emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
    tests::provider,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::compact::{
    program::SlotType,
    verify::VerifiedCompactProgram,
    wire,
    word::{Opcode, Operands, decode_at},
};
use kagari_exec::{
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    exec_types::PublicItem,
    exports::TypeExport,
    updates::{CallRequirement, UnknownReason},
};
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::SourceDatabase;
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::slice;

const CLIENT: &str = include_str!("../../../../tests/fixtures/compact-host.kgr");
const PROVIDER: &str = include_str!("../../../../tests/fixtures/compact-host-provider.kgr");

#[test]
fn source_free_host_field_operands_resolve_exact_schema_and_exports() {
    let cancel = CancellationToken::default();
    let client = ModuleIdentity::root("client");
    let owner = ModuleIdentity::new("game", ["actors"]).unwrap();
    let mut sources = SourceDatabase::default();
    let root = provider::document(&mut sources, "compact-host.kgr", &client, CLIENT);
    provider::document(&mut sources, "compact-host-provider.kgr", &owner, PROVIDER);
    let source = provider::with_dependency(sources.snapshot(), &client, "game", &owner);
    let checked = SemanticDb::default()
        .snapshot(source, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let declaration = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Player", 0)
        .unwrap();
    let member = |name| {
        HostFieldRef::new(declaration.child(DefinitionKind::Field, name, 0).unwrap()).unwrap()
    };
    let hp = member("hp");
    let samples = member("samples");
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let fields = [
        ("hp", i32_ty.clone(), true),
        ("samples", Ty::array(Box::new(i32_ty.clone())), true),
        ("unused", i32_ty, false),
    ]
    .into_iter()
    .map(|(name, ty, mutable)| FieldDef {
        name: name.into(),
        ty,
        mutable,
        visibility: Visibility::Public,
        host_policy: Some(HostFieldPolicy { readable: true }),
    })
    .collect();
    let schema = TypeDeclaration {
        declaration: declaration.clone(),
        definition: TypeDef {
            name: "Player".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields,
            variants: vec![],
        },
    };
    let provider = ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_schemas: vec![schema.clone()],
        host_fields: vec![hp.clone(), samples.clone(), member("unused")],
    };
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&owner, &provider)],
        &cancel,
    )
    .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let compact = emit(&mir, &cancel).unwrap();
    let bytes = wire::encode(&compact, &cancel).unwrap();
    let program = wire::decode(&bytes, &cancel).unwrap();
    let module = &program.modules[program.root.index()];
    let supplier = program
        .modules
        .iter()
        .find(|module| module.identity == owner)
        .unwrap();
    assert_eq!(module.external_types, slice::from_ref(&schema));
    assert!(
        supplier
            .contract
            .public_items
            .contains(&PublicItem::Type(schema.definition.clone()))
    );
    assert_eq!(module.host_fields.len(), 2);
    assert!(supplier.host_fields.is_empty());
    let exports = &program.exports.namespaces[&client];
    assert_eq!(
        exports.types["Actor"],
        TypeExport::Declaration(declaration.clone())
    );
    let host = Ty::host(declaration);
    assert_eq!(exports.types["Handle"], TypeExport::Closed(host.clone()));

    let body = &program.functions[function_index(&program.functions, "update")];
    let mut ops = Vec::new();
    let mut pc = 0;
    while pc < body.words.len() {
        let op = decode_at(&body.words, pc).unwrap();
        pc = op.next_pc;
        if let Operands::Field {
            receiver,
            value,
            field,
        } = op.operands
        {
            let field = &module.host_fields[field as usize];
            assert_eq!(body.refs[receiver as usize], SlotType::Value(host.clone()));
            let slots = match op.opcode {
                Opcode::HostGetFieldRef | Opcode::HostSetFieldRef => &body.refs,
                Opcode::HostGetFieldScalar | Opcode::HostSetFieldScalar => &body.scalars,
                opcode => panic!("unexpected field opcode {opcode:?}"),
            };
            let definition = field.resolve(&schema).unwrap();
            assert!(definition.mutable);
            assert_eq!(
                slots[value as usize],
                SlotType::Value(definition.ty.clone())
            );
            ops.push((op.opcode, field));
        }
    }
    assert_eq!(
        ops,
        [
            (Opcode::HostSetFieldRef, &samples),
            (Opcode::HostGetFieldScalar, &hp),
            (Opcode::HostSetFieldScalar, &hp),
            (Opcode::HostGetFieldRef, &samples),
        ]
    );
    assert!(program.update_evidence.bodies.iter().any(|record| {
        record.requirement.origin == body.identity
            && record
                .requirement
                .calls
                .contains(&CallRequirement::Unknown(UnknownReason::NativeReentry))
    }));
    VerifiedCompactProgram::new(program, &cancel).unwrap();
}
