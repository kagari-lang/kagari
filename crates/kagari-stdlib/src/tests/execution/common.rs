#[cfg(test)]
use crate::tests::support::bytecode::load_bytecode;
use crate::{authored_standard, io, portable};
use kagari_runtime::{
    Runtime, RuntimeConfig,
    host::{HostCallContext, HostError},
    module::{InstalledProgram, VerifiedProgram},
    value::view::ValueView,
};

use kagari_bytecode::{artifact::KbcArtifact, program::BytecodeProgram};
use kagari_compiler::source::lower::instances::MirLoweringOptions;

/// Exercise the actual source-free codec and loader validation on decoded records.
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
    load_bytecode_program_with_runtime(standard_runtime(Default::default()), name, program)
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
    let program = authored_standard::compile("test.kgr", source_text, false, &Default::default());
    let mut runtime = standard_runtime(Default::default());
    let loaded = runtime
        .load_verified_program("test.kgr", VerifiedProgram::from_bytecode(program))
        .expect("test program should load");
    (runtime, loaded)
}

pub fn output_runtime(
    config: RuntimeConfig,
    write: impl for<'call> Fn(
        &mut HostCallContext<'call>,
        &ValueView<'call>,
        &'static str,
    ) -> Result<(), HostError>
    + Send
    + Sync
    + 'static,
) -> Runtime {
    portable::installation(Some(io::legacy_test_bindings(write)), &Default::default())
        .unwrap()
        .runtime(config)
}

/// Compile against `std::io` without giving the receiving Runtime the producer's sink.
pub fn compile_print_test_bytecode(source_text: &str) -> BytecodeProgram {
    authored_standard::compile("test.kgr", source_text, true, &Default::default()).into_unverified()
}

pub fn compile_test_bytecode(source_text: &str) -> BytecodeProgram {
    compile_test_bytecode_with_options(source_text, &Default::default())
}

/// Explicit standard installation for script fixtures and their source-free products.
pub fn standard_runtime(config: RuntimeConfig) -> Runtime {
    authored_standard::STANDARD.runtime(config)
}

pub fn compile_test_bytecode_with_options(
    source_text: &str,
    options: &MirLoweringOptions,
) -> BytecodeProgram {
    authored_standard::compile("test.kgr", source_text, false, options).into_unverified()
}
