#[cfg(test)]
use crate::test_support::bytecode::load_bytecode;
use crate::test_support::native::program::ProgramFixture;
use crate::{
    Runtime, RuntimeConfig,
    module::{InstalledProgram, VerifiedProgram},
};
use kagari_bytecode::{
    artifact::KbcArtifact,
    instruction::{BytecodeInstruction, ConstantOperand},
    module::{BytecodeFunction, BytecodeModule, FunctionMetadata, FunctionRecord, RootSlotLayout},
    program::{BytecodeProgram, ModuleRef, verified::VerifiedBytecodeProgram},
};
use kagari_exec::abi::representation::ValueType;

use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_exec::ids::FunctionRef;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use std::iter;

pub fn load_bytecode_module(name: &str, bytecode: BytecodeModule) -> (Runtime, InstalledProgram) {
    load_bytecode_module_with_runtime(test_runtime(Default::default()), name, bytecode)
}

pub fn load_bytecode_module_with_runtime(
    mut runtime: Runtime,
    name: &str,
    bytecode: BytecodeModule,
) -> (Runtime, InstalledProgram) {
    let loaded = load_bytecode(&mut runtime, name, module_program(bytecode))
        .expect("test module should load");
    (runtime, loaded)
}

/// Author one source-free program around a module fixture.
pub fn module_program(module: BytecodeModule) -> BytecodeProgram {
    ProgramFixture {
        exports: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![module],
    }
    .build()
}

/// Exercise the actual source-free codec and loader validation on the decoded plain records.
pub fn round_trip_bytecode(program: BytecodeProgram) -> BytecodeProgram {
    let artifact =
        KbcArtifact::from_program(program, Default::default(), &Default::default()).unwrap();
    let decoded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    decoded
        .validate_for_loader(&Default::default(), &Default::default())
        .unwrap();
    decoded.program
}

pub fn load_bytecode_program(name: &str, program: BytecodeProgram) -> (Runtime, InstalledProgram) {
    load_bytecode_program_with_runtime(test_runtime(Default::default()), name, program)
}

pub fn load_bytecode_program_with_runtime(
    mut runtime: Runtime,
    name: &str,
    program: BytecodeProgram,
) -> (Runtime, InstalledProgram) {
    let loaded = load_bytecode(&mut runtime, name, program).expect("test program should load");
    (runtime, loaded)
}

pub fn load_test_module(source_text: &str) -> (Runtime, InstalledProgram) {
    let program = compile(source_text, &Default::default());
    let mut runtime = test_runtime(Default::default());
    let loaded = runtime
        .load_verified_program("test.kgr", VerifiedProgram::from_bytecode(program))
        .expect("test program should load");
    (runtime, loaded)
}

pub fn compile_test_bytecode(source_text: &str) -> BytecodeProgram {
    compile_test_bytecode_with_options(source_text, &Default::default())
}

pub fn compile_test_bytecode_with_options(
    source_text: &str,
    options: &MirLoweringOptions,
) -> BytecodeProgram {
    compile(source_text, options).into_unverified()
}

fn compile(source_text: &str, options: &MirLoweringOptions) -> VerifiedBytecodeProgram {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("test.kgr", source_text.into(), SourceLayer::Base)
        .unwrap();
    let mut analysis = SemanticDb::default();
    let snapshot = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .expect("analysis snapshot should succeed");
    let checked = snapshot
        .check_program(root, &Default::default())
        .expect("program analysis should succeed");
    let ir = lower_program_with_demands(
        &CheckedCompilation::from_program(&checked, &Default::default()).unwrap(),
        options,
        None,
    )
    .expect("program MIR lowering should succeed");
    lower_program_to_bytecode(&ir, &Default::default())
        .expect("program bytecode lowering should succeed")
}

pub fn test_function_module(
    name: &str,
    instructions: Vec<BytecodeInstruction>,
    return_type: ValueType,
    registers: Vec<ValueType>,
    constants: Vec<ConstantOperand>,
) -> BytecodeModule {
    let metadata = FunctionMetadata {
        roots: RootSlotLayout::from_types(&[registers.to_vec(), [].to_vec()].concat()),
        return_type,
        slots: registers,
        ..FunctionMetadata::default()
    };
    BytecodeModule {
        constants,
        types: unique_types(
            iter::once(ValueType::Unit)
                .chain(iter::once(metadata.return_type))
                .chain(metadata.slots.iter().copied()),
        ),
        function_table: vec![FunctionRecord {
            id: FunctionRef::new(0),
            identity: None,
            name: name.to_owned(),
            params: metadata.params.clone(),
            return_type: metadata.return_type,
            effects: metadata.effects,
        }],
        functions: vec![{
            let fixture_instructions = instructions;
            let mut fixture_metadata: kagari_bytecode::module::FunctionMetadata = metadata;

            if fixture_metadata.origins.is_empty() {
                fixture_metadata.origins = (0..fixture_instructions.len())
                    .map(|instruction| kagari_bytecode::module::InstructionOrigin {
                        span: Default::default(),
                        line: None,
                        column: None,
                        instruction,
                    })
                    .collect();
            }
            BytecodeFunction {
                id: FunctionRef::new(0),
                identity: None,
                name: name.to_owned(),
                parameter_count: 0,
                slot_count: u32::try_from(fixture_metadata.slots.len()).unwrap(),
                metadata: fixture_metadata,
                instructions: fixture_instructions,
            }
        }],
        ..BytecodeModule::default()
    }
}

pub fn unique_types(types: impl IntoIterator<Item = ValueType>) -> Vec<ValueType> {
    let mut unique = Vec::new();
    for ty in types {
        if !unique.contains(&ty) {
            unique.push(ty);
        }
    }
    unique
}

/// Empty Runtime for generic execution fixtures; providers are explicit per case.
pub fn test_runtime(config: RuntimeConfig) -> Runtime {
    Runtime::new(config)
}
