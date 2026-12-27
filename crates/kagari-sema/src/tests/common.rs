use crate::semantic::selection::BodySelection;
use crate::{
    AnalysisResult, DiagnosticBuffer,
    aggregates::CatalogBuilder,
    declarations::Declarations,
    resolver::resolved::ResolvedNames,
    semantic::body::ModuleFacts,
    typeck::{
        BodyInputs,
        applications::validate_signatures,
        check::{check_bodies_controlled, check_signatures, prepare_body_signatures},
        definition_registration,
    },
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_hir::{
    imports::scope::DeclarationNames,
    lower::{LoweredModule, lower_module_controlled},
};
use kagari_source::source::SourceFile;
use kagari_syntax::parser::{ParseOptions, parse};
use std::sync::Arc;

pub fn lower_ok(text: &str) -> LoweredModule {
    let source = SourceFile::new("test.kg", text);
    let parsed = parse(&source, ParseOptions::default(), &Default::default())
        .expect("fresh cancellation token");
    assert!(
        parsed.diagnostics().is_empty(),
        "{:?}",
        parsed.diagnostics()
    );
    lower_module_controlled(
        Arc::new(source),
        &parsed.module(),
        false,
        &Default::default(),
    )
}

pub fn definition(
    declarations: &Declarations,
    lowered: &LoweredModule,
    kind: DefinitionKind,
    name: &str,
) -> DefinitionId {
    declarations
        .top_level(lowered.source.module_identity(), kind, name)
        .unwrap()
        .clone()
}

/// Check a source fixture using the exact declaration records owned by its graph.
pub fn check_module(lowered: &LoweredModule, names: &ResolvedNames) -> AnalysisResult<ModuleFacts> {
    let names = names.clone();
    let mut declarations = Declarations::new(
        &DeclarationNames {
            catalog: names.catalog.clone(),
            items: names.items.clone(),
            imports: names.imports.clone(),
        },
        lowered,
        None,
        &Default::default(),
    )
    .unwrap();
    let mut signatures =
        check_signatures(lowered, &declarations, None, &Default::default()).unwrap();
    definition_registration::implementation_members(
        lowered,
        &mut declarations,
        signatures.facts(),
        &Default::default(),
    )
    .unwrap();
    let mut builder = CatalogBuilder::default();
    builder
        .add_module(
            lowered,
            &declarations,
            &signatures,
            false,
            &Default::default(),
        )
        .unwrap();
    let catalog = builder.finish_standalone(&Default::default()).unwrap();
    let aggregates = catalog.scope(&Default::default()).unwrap();
    let mut diagnostics = DiagnosticBuffer::new();
    validate_signatures(
        lowered,
        &declarations,
        signatures.facts(),
        &aggregates,
        &mut diagnostics,
        &Default::default(),
    );
    signatures.diagnostics.extend(diagnostics);
    let declarations = declarations.with_bindings(lowered, &names, &Default::default());
    check_bodies_controlled(
        lowered,
        &names,
        &declarations,
        BodyInputs {
            prior: None,
            const_limits: Default::default(),
            selection: BodySelection::All,
            signatures: &signatures,
            body_signatures: &prepare_body_signatures(
                signatures.facts(),
                &declarations,
                &aggregates,
                &Default::default(),
            )
            .unwrap(),
            imported_functions: &Default::default(),
            imported_statics: &Default::default(),
            imported_constants: &Default::default(),
            constants: None,
            body_reuse: None,
            aggregates: &aggregates,
        },
        &Default::default(),
    )
    .unwrap()
}
