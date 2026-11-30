use crate::tests::support::authored;
use kagari_bytecode::program::BytecodeProgram;
use kagari_common::identity::metadata::DefinitionMetadata;

#[path = "../../../../kagari-runtime/tests/support/update_publication.rs"]
pub(super) mod update_publication;

/// Compile against ordinary fixture source; registrations supply executable facts only.
pub(super) fn compile_program(
    providers: &[authored::ProviderSource<'_>],
    source_name: &str,
    source: &str,
) -> DefinitionMetadata<BytecodeProgram> {
    authored::compile(source_name, source, providers).into_unverified()
}
