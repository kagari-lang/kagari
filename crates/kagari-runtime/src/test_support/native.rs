// Shared instruction/native fixtures exercise Runtime and its host boundary.
#[path = "../../tests/support/native/invoke.rs"]
pub(crate) mod invoke;
#[path = "../../tests/support/native/program.rs"]
pub(crate) mod program;

use crate::native::module::NativeModule;
use kagari_common::{cancellation::CancellationToken, identity::metadata::DefinitionMetadata};
use kagari_hir::{compile_input::program::CheckedCompilation, program::CheckedProgram};
use kagari_types::declaration::executable::ExecutableModule;

/// Admit a rendered callable-only fixture with evidence from its registered provider.
pub(crate) fn admit_rendered_callables<'a>(
    checked: &'a CheckedProgram,
    provider: &NativeModule,
    cancel: &CancellationToken,
) -> CheckedCompilation<'a> {
    let module = provider.declaration();
    assert!(module.types.is_empty() && module.paths.is_empty());
    let definitions = provider.definitions();
    let evidence = DefinitionMetadata::checked(
        definitions.clone(),
        ExecutableModule {
            identity: module.identity.clone(),
            native_declarations: module.native_declarations(definitions).unwrap(),
            native_storage: vec![],
            host_schemas: vec![],
            host_paths: vec![],
        },
        cancel,
    )
    .unwrap();
    let owner = checked
        .root()
        .definitions()
        .lookup_module(&module.identity)
        .unwrap();
    CheckedCompilation::from_program_with_provider_evidence(checked, &[(owner, &evidence)], cancel)
        .unwrap()
}
