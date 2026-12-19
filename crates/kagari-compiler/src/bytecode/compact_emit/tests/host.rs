use super::source::function_index;
use crate::{
    bytecode::compact_emit::emit_with_level,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
    tests::{common::source_free_product, provider},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    program::contract::{ExportTarget, ServiceRole, Shape},
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, decode_at},
};
use kagari_exec::{
    abi::representation::SlotType,
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    ids::FunctionRef,
};
use kagari_mir::passes::OptLevel;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::SourceDatabase;
use kagari_types::{language::Protocol, scalar::BuiltinType, ty::Ty, visibility::Visibility};

const CLIENT: &str = include_str!("../../../../tests/fixtures/compact-host.kgr");
const DEAD_HOST: &str = include_str!("../../../../tests/fixtures/compact-dead-host.kgr");
const PROVIDER: &str = include_str!("../../../../tests/fixtures/compact-host-provider.kgr");

fn compile_host(
    source_text: &str,
    level: OptLevel,
    cancel: &CancellationToken,
) -> (VerifiedCompactProgram, TypeDeclaration) {
    let client = ModuleIdentity::root("client");
    let owner = ModuleIdentity::new("game", ["actors"]).unwrap();
    let mut sources = SourceDatabase::default();
    let root = provider::document(&mut sources, "client.kgr", &client, source_text);
    provider::document(&mut sources, "compact-host-provider.kgr", &owner, PROVIDER);
    let source = provider::with_dependency(sources.snapshot(), &client, "game", &owner);
    let checked = SemanticDb::default()
        .snapshot(source, cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let declaration = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Player", 0)
        .unwrap();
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
        host_fields: ["hp", "samples", "unused"]
            .map(|name| host_field(&declaration, name))
            .into(),
    };
    let input =
        CheckedCompilation::from_exact_provider_evidence(&checked, [(&owner, &provider)], cancel)
            .unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = level;
    let mir = lower_program_with_demands(&input, &options, None).unwrap();
    let compact = emit_with_level(&mir, level, cancel).unwrap();
    (source_free_product(compact, cancel), schema)
}

fn host_field(declaration: &DefinitionId, name: &str) -> HostFieldRef {
    HostFieldRef::new(declaration.child(DefinitionKind::Field, name, 0).unwrap()).unwrap()
}

#[test]
fn source_free_host_field_operands_resolve_exact_schema_and_exports() {
    let cancel = CancellationToken::default();
    let (verified, schema) = compile_host(CLIENT, OptLevel::None, &cancel);
    let program = verified.program();
    let declaration = &schema.declaration;
    let hp = host_field(declaration, "hp");
    let samples = host_field(declaration, "samples");
    let module = &program.modules[program.root.index()];
    let supplier = program
        .modules
        .iter()
        .find(|module| &module.identity == declaration.module())
        .unwrap();
    assert_eq!(module.host_fields.len(), 2);
    assert!(supplier.host_fields.is_empty());
    let host = Ty::host(declaration.clone());
    assert!(
        supplier
            .layouts
            .iter()
            .any(|l| matches!(&l.shape,Shape::Service{role:ServiceRole::Host,ty,..} if *ty==host))
    );
    for name in ["Actor", "Handle"] {
        assert!(module.exports.iter().any(|e|e.name==name && matches!(&e.target,ExportTarget::Type{ty,inputs} if *ty==host && inputs.is_empty())));
    }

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
            assert_eq!(field.owner, host);
            assert!(field.read && field.write);
            let field = host_field(declaration, &field.binding);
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
            (Opcode::HostSetFieldRef, samples.clone()),
            (Opcode::HostGetFieldScalar, hp.clone()),
            (Opcode::HostSetFieldScalar, hp.clone()),
            (Opcode::HostGetFieldRef, samples.clone()),
        ]
    );
}

#[test]
fn release_derives_host_read_demand_from_executable_descriptors() {
    let cancel = CancellationToken::default();
    let (verified, schema) = compile_host(DEAD_HOST, OptLevel::Release, &cancel);
    let program = verified.program();
    assert!(
        program
            .modules
            .iter()
            .flat_map(|m| &m.layouts)
            .any(|l| l.declaration() == Some(&schema.declaration))
    );
    let display = Protocol::Display.definition();
    assert!(program.modules.iter().all(|module| {
        &module.identity != display.module()
            && module.host_fields.is_empty()
            && module.native_imports.is_empty()
    }));

    let id = function_index(&program.functions, "dead_host_read");
    let code = verified.instructions(FunctionRef::new(id)).unwrap();
    assert!(code.iter().all(|op| !matches!(
        op.opcode,
        Opcode::HostGetFieldScalar
            | Opcode::HostGetFieldRef
            | Opcode::HostSetFieldScalar
            | Opcode::HostSetFieldRef
    )));
}
