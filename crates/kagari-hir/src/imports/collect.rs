//! Declaration conflict collection over shared import facts.

use crate::{
    collections::{HashMap, HashSet},
    hir::{
        ids::{BodyOwner, HirOwner},
        item::{
            Item,
            function::{FunctionImplementation, FunctionKind},
        },
    },
    imports::{
        BindingOrigin, ModuleImportFacts, catalog::NamespaceCatalog, scope::DeclarationNames,
    },
    lower::LoweredModule,
};
use kagari_types::visibility::Visibility;
use smallvec::SmallVec;
use std::sync::Arc;
use {
    kagari_base::{cancellation::CancellationToken, span::Span},
    kagari_source::diagnostic::{Diagnostic, DiagnosticKind},
};

/// Shares the graph's exact scope table and adds declaration conflicts without traversing bodies.
pub fn collect_declarations(
    lowered: &LoweredModule,
    imports: Arc<ModuleImportFacts>,
    catalog: Arc<NamespaceCatalog>,
    cancel: &CancellationToken,
) -> (DeclarationNames, SmallVec<[Diagnostic; 4]>) {
    let names = imports.scope.clone();
    let mut diagnostics = SmallVec::<[Diagnostic; 4]>::new();

    let mut local_names = HashMap::default();
    for function in &lowered.module.headers.functions {
        if cancel.check().is_err() {
            break;
        }
        if let FunctionKind::Local { block } = function.kind {
            let span = lowered.module.item_site(Item::Function(function.id)).full;
            let names = local_names.entry(block).or_insert_with(HashSet::default);
            if !function.name.is_empty() && !names.insert(&function.name) {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::DuplicateDeclaration {
                        name: function.name.clone(),
                    })
                    .with_span(span),
                );
            }
            let unsupported = if function.visibility != Visibility::Private {
                Some("visibility on a local function")
            } else if matches!(block.owner(), HirOwner::Body(BodyOwner::Const(_))) {
                Some("function declarations in constant initializers")
            } else if function.implementation != FunctionImplementation::Script {
                Some("local functions without a body")
            } else {
                None
            };
            if let Some(feature) = unsupported {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::UnsupportedSyntax { feature })
                        .with_span(span),
                );
            }
        }
        if function.name.is_empty() {
            diagnostics.push(Diagnostic::error(DiagnosticKind::MissingFunctionName));
        }
    }
    // Declaration conflicts belong to declaration diagnostics, not graph import failure.
    for (name, entry) in names
        .entries
        .iter()
        .flat_map(|(name, slots)| slots.iter().map(move |(_, entry)| (name, entry)))
    {
        if cancel.check().is_err() {
            break;
        }
        if entry.strong.len() > 1
            && !entry
                .strong
                .iter()
                .any(|candidate| matches!(candidate.origin, BindingOrigin::NamedImport(_)))
        {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::DuplicateDeclaration {
                    name: name.as_str().into(),
                })
                .with_span(
                    entry
                        .strong
                        .last()
                        .and_then(|candidate| candidate.location)
                        .map_or(Span::default(), |span| span.range),
                ),
            );
        }
    }
    diagnostics.extend(imports.diagnostics.iter().cloned());
    for enum_def in &lowered.module.headers.enums {
        if cancel.check().is_err() {
            break;
        }
        let mut seen = HashSet::default();
        for variant in &enum_def.variants {
            if cancel.check().is_err() {
                break;
            }
            if !variant.name.is_empty() && !seen.insert(&variant.name) {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::DuplicateVariant {
                        enum_name: enum_def.name.clone(),
                        name: variant.name.clone(),
                    })
                    .with_span(lowered.module.variant_site(variant.id).name_or_full()),
                );
            }
        }
    }

    for item in &lowered.module.headers.traits {
        if cancel.check().is_err() {
            break;
        }
        let mut seen = HashSet::default();
        for method in &item.methods {
            if cancel.check().is_err() {
                break;
            }
            if !method.name.is_empty() && !seen.insert(&method.name) {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::DuplicateMethod {
                        owner: item.name.clone(),
                        name: method.name.clone(),
                    })
                    .with_span(
                        lowered
                            .module
                            .item_site(Item::Function(method.function))
                            .full,
                    ),
                );
            }
        }
    }
    for impl_block in &lowered.module.headers.impls {
        if cancel.check().is_err() {
            break;
        }

        let mut seen = HashSet::default();
        for method in &impl_block.methods {
            if cancel.check().is_err() {
                break;
            }
            if !method.name.is_empty() && !seen.insert(&method.name) {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::DuplicateMethod {
                        owner: "impl".into(),
                        name: method.name.clone(),
                    })
                    .with_span(
                        lowered
                            .module
                            .item_site(Item::Function(method.function))
                            .full,
                    ),
                );
            }
        }
    }

    (
        DeclarationNames {
            items: names,
            catalog,
            imports,
        },
        diagnostics,
    )
}
