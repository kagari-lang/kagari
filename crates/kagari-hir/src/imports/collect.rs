//! Declaration conflict collection over shared import facts.

use crate::{
    collections::HashMap,
    hir::{
        ids::{BodyOwner, FunctionId, HirOwner},
        item::{
            Item,
            function::{FunctionImplementation, FunctionKind},
        },
    },
    imports::{
        BindingOrigin, ModuleImportFacts, NameEntry, catalog::NamespaceCatalog,
        declared::SourceKey, scope::DeclarationNames,
    },
    lower::LoweredModule,
};
use kagari_types::visibility::Visibility;
use smallvec::SmallVec;
use std::sync::Arc;
use {
    kagari_base::{
        cancellation::{CancellationToken, Cancelled},
        span::Span,
    },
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
            let site = lowered.module.item_site(Item::Function(function.id));
            if !function.name.is_empty() {
                local_names
                    .entry((block, &function.name))
                    .and_modify(|&mut first| {
                        diagnostics.push(
                            Diagnostic::error(DiagnosticKind::DuplicateDeclaration {
                                name: function.name.clone(),
                            })
                            .with_span(site.name_or_full())
                            .with_related(first),
                        );
                    })
                    .or_insert(site.name_or_full());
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
                        .with_span(site.full),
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
            let Ok(diagnostic) = binding_conflict(
                lowered,
                &catalog,
                entry,
                DiagnosticKind::DuplicateDeclaration {
                    name: name.as_str().into(),
                },
                cancel,
            ) else {
                break;
            };
            diagnostics.push(diagnostic);
        }
    }
    diagnostics.extend(imports.diagnostics.iter().cloned());
    for enum_def in &lowered.module.headers.enums {
        if cancel.check().is_err() {
            break;
        }
        let mut seen = HashMap::default();
        for variant in &enum_def.variants {
            if cancel.check().is_err() {
                break;
            }
            if !variant.name.is_empty() {
                seen.entry(&variant.name)
                    .and_modify(|&mut first| {
                        let name = |id| lowered.module.variant_site(id).name_or_full();
                        diagnostics.push(
                            Diagnostic::error(DiagnosticKind::DuplicateVariant {
                                enum_name: enum_def.name.clone(),
                                name: variant.name.clone(),
                            })
                            .with_span(name(variant.id))
                            .with_related(name(first)),
                        );
                    })
                    .or_insert(variant.id);
            }
        }
    }

    for item in &lowered.module.headers.traits {
        if cancel.check().is_err() {
            break;
        }
        method_conflicts(
            lowered,
            &item.name,
            item.methods
                .iter()
                .map(|method| (method.name.as_str(), method.function)),
            &mut diagnostics,
            cancel,
        );
    }
    for impl_block in &lowered.module.headers.impls {
        if cancel.check().is_err() {
            break;
        }

        method_conflicts(
            lowered,
            "impl",
            impl_block
                .methods
                .iter()
                .map(|method| (method.name.as_str(), method.function)),
            &mut diagnostics,
            cancel,
        );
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

fn method_conflicts<'a>(
    lowered: &LoweredModule,
    owner: &str,
    methods: impl Iterator<Item = (&'a str, FunctionId)>,
    diagnostics: &mut SmallVec<[Diagnostic; 4]>,
    cancel: &CancellationToken,
) {
    let mut seen = HashMap::default();
    let site = |id| lowered.module.item_site(Item::Function(id)).name_or_full();
    for (name, function) in methods {
        if cancel.check().is_err() {
            break;
        }
        if !name.is_empty() {
            seen.entry(name)
                .and_modify(|&mut first| {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::DuplicateMethod {
                            owner: owner.into(),
                            name: name.into(),
                        })
                        .with_span(site(function))
                        .with_related(site(first)),
                    );
                })
                .or_insert(function);
        }
    }
}

/// Strong bindings are grouped by declaration kind, then by import. Diagnose
/// them in local source order, using the binding's site rather than its target.
pub(super) fn binding_conflict(
    lowered: &LoweredModule,
    catalog: &NamespaceCatalog,
    entry: &NameEntry,
    kind: DiagnosticKind,
    cancel: &CancellationToken,
) -> Result<Diagnostic, Cancelled> {
    let diagnostic = Diagnostic::error(kind);
    let Some(unit) = catalog.unit_for_lowering(lowered) else {
        return Ok(diagnostic);
    };
    let declarations = catalog.source_declarations(&unit);
    let glob = entry.strong.is_empty();
    let candidates = if glob { &entry.globs } else { &entry.strong };
    let mut first = None;
    let mut last = None;
    let mut first_target = None;
    for candidate in candidates {
        cancel.check()?;
        let site = match candidate.origin {
            BindingOrigin::Declaration(source) if source.unit == unit => {
                declarations.and_then(|items| items.origin(source.item))
            }
            BindingOrigin::ModuleDeclaration {
                unit: owner,
                module,
            } if owner == unit => {
                declarations.and_then(|items| items.origin(SourceKey::Module(module)))
            }
            BindingOrigin::NamedImport(id) | BindingOrigin::GlobImport(id) if id.unit == unit => {
                candidate.location
            }
            _ => None,
        };
        let Some(span) = site.and_then(|site| lowered.source.local_range(site)) else {
            continue;
        };
        if glob {
            // Glob candidates follow the written directives. Repeated routes
            // to the same declaration do not introduce a conflict.
            let Some(target) = candidate.resolution.target() else {
                return Ok(diagnostic.with_span(span));
            };
            if first_target == Some(target) {
                continue;
            }
            first_target.get_or_insert(target);
        }
        if first.is_none_or(|previous: Span| span.start < previous.start) {
            first = Some(span);
        }
        if last.is_none_or(|previous: Span| span.start > previous.start) {
            last = Some(span);
        }
    }
    let (Some(first), Some(last)) = (first, last) else {
        return Ok(diagnostic);
    };
    let diagnostic = diagnostic.with_span(last);
    Ok(if first != last {
        diagnostic.with_related(first)
    } else {
        diagnostic
    })
}
