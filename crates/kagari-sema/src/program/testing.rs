//! Test-only entry selection from a fully checked source closure.

use super::{CheckedProgram, ProgramCheckError, ProgramDiagnostic};
use crate::{
    resolver::resolved::ResolvedName,
    semantic::signatures::{FunctionImplementation, TypedFunction},
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
use kagari_hir::hir::{
    attribute::AttributeTarget,
    item::{Item, function::Function},
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{scalar::BuiltinType, ty::TyKind};

/// Checked test entries and the exact source closure that owns them.
#[derive(Debug)]
pub struct TestInventory {
    program: CheckedProgram,
    cases: Vec<TestDeclaration>,
}

impl TestInventory {
    /// Source of the checked declarations and their executable bodies.
    pub fn program(&self) -> &CheckedProgram {
        &self.program
    }

    /// Every marked declaration once, ordered by module segments and function name.
    pub fn cases(&self) -> &[TestDeclaration] {
        &self.cases
    }
}

/// One marked module function in the selected package.
#[derive(Debug)]
pub struct TestDeclaration {
    declaration: DefinitionId,
    name: String,
    source_name: String,
    span: Span,
}

impl TestDeclaration {
    /// Canonical identity within the inventory's checked program.
    pub fn declaration(&self) -> &DefinitionId {
        &self.declaration
    }

    /// Package-qualified authored name for filters and reports.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Physical source containing this declaration, including for inline modules.
    pub fn source_name(&self) -> &str {
        &self.source_name
    }

    /// Identifier byte range in the physical source.
    pub fn span(&self) -> Span {
        self.span
    }
}

impl CheckedProgram {
    /// Validate every test in the selected root before applying any case filter.
    /// The manifest name is for display only. Package ownership follows the
    /// checked module identity, which can contain an opaque package ID.
    ///
    /// Returns an error on cancellation, a non-test root or invalid declarations.
    pub fn test_inventory(
        self,
        package_name: &str,
        cancel: &CancellationToken,
    ) -> Result<TestInventory, ProgramCheckError> {
        let mut cases = self.check_tests(Some(package_name), cancel)?;
        // Free function IDs order by module path, then declaration name.
        cases.sort_unstable_by(|a, b| a.declaration.cmp(&b.declaration));
        cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
        Ok(TestInventory {
            program: self,
            cases,
        })
    }

    /// Check eligibility without allocating or ordering entries for a runner.
    pub fn validate_tests(&self, cancel: &CancellationToken) -> Result<(), ProgramCheckError> {
        self.check_tests(None, cancel).map(drop)
    }

    fn check_tests(
        &self,
        collect_for: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Vec<TestDeclaration>, ProgramCheckError> {
        let root = &self.root().lowered;
        if !root.test {
            return Err(ProgramCheckError::Exports("expected a test root".into()));
        }
        let mut cases = Vec::new();
        let mut diagnostics = Vec::new();
        for module in self.modules() {
            cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
            let source = &module.lowered.source;
            let identity = source.module_identity();
            if identity.package() != root.source.module_identity().package() {
                continue;
            }
            let hir = &module.lowered.module;
            for (attribute, site) in hir.attribute_sites() {
                cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
                if attribute.name != "test" {
                    continue;
                }
                // The parser has already checked placement and uniqueness.
                let AttributeTarget::Item(Item::Function(id)) = attribute.target else {
                    return Err(ProgramCheckError::InvalidSourceUnit(source.id()));
                };
                let signature = module
                    .typed
                    .signatures()
                    .function(id)
                    .ok_or(ProgramCheckError::InvalidSourceUnit(source.id()))?;
                let function = &hir.headers.functions[id.index()];
                if let Some(reason) = invalid_test(function, signature, source.id() == self.root) {
                    diagnostics.push(ProgramDiagnostic {
                        file: source.id(),
                        revision: source.revision(),
                        diagnostic: Diagnostic::error(DiagnosticKind::InvalidTestDeclaration {
                            reason,
                        })
                        .with_span(site.full),
                    });
                    continue;
                }
                let Some(package_name) = collect_for else {
                    continue;
                };
                let declaration = module
                    .declarations
                    .definition(ResolvedName::Function(id))
                    .ok_or(ProgramCheckError::InvalidSourceUnit(source.id()))?;
                let mut name = package_name.to_owned();
                for segment in identity.segments().chain([signature.name.as_str()]) {
                    name.push_str("::");
                    name.push_str(segment);
                }
                cases.push(TestDeclaration {
                    declaration: declaration.clone(),
                    name,
                    source_name: source.name().to_owned(),
                    span: hir.item_site(Item::Function(id)).name_or_full(),
                });
            }
        }
        if !diagnostics.is_empty() {
            return Err(ProgramCheckError::Diagnostics(diagnostics));
        }
        Ok(cases)
    }
}

fn invalid_test(
    function: &Function,
    signature: &TypedFunction,
    root: bool,
) -> Option<&'static str> {
    if root && signature.name == "main" {
        Some("the package entry `main` cannot be a test")
    } else if signature.implementation != FunctionImplementation::Script {
        Some("a test requires a Script body")
    } else if function.is_async {
        Some("a test must be synchronous")
    } else if !signature.generic_params.is_empty() {
        Some("a test cannot have generic parameters")
    } else if !signature.params.is_empty() {
        Some("a test cannot have parameters")
    } else if !matches!(
        signature.return_type.kind(),
        TyKind::Builtin(BuiltinType::Unit)
    ) {
        Some("a test must return unit")
    } else {
        None
    }
}
