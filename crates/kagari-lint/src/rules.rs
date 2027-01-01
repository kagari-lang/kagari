//! Rule predicates use syntax spelling and checked semantic facts.

mod patterns;

use crate::{
    Finding, FindingKind, LintError,
    registry::LintId,
    usage::{self, BindingKind},
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::hir::item::Item;
use kagari_sema::{
    AnalyzedModule,
    db::{ModuleView, ProjectView},
};
use kagari_source::{
    identity::FileSpan,
    presentation::{DiagnosticLabel, LabelStyle},
};
use kagari_syntax::ast::{borrow::Ast, misc::ParamList, selection::test_only, visit::NodeRef};
use kagari_types::language::Protocol;
use std::collections::HashSet;

pub(crate) fn collect(
    snapshot: &ProjectView,
    file: &ModuleView<'_>,
    out: &mut Vec<Finding>,
    cancel: &CancellationToken,
) -> Result<(), LintError> {
    let facts = file.analyze(cancel)?.facts();
    let exempt: Vec<_> = facts
        .lowered
        .module
        .headers
        .impls
        .iter()
        .filter(|implementation| implementation.trait_ref.is_some())
        .flat_map(|implementation| &implementation.methods)
        .filter_map(|method| {
            facts
                .lowered
                .module
                .item_site(Item::Function(method.function))
                .name
        })
        .collect();
    let declarations_eligible = file.declarations_eligible(cancel)?;
    if declarations_eligible {
        derived_hash(snapshot, facts, out, cancel)?;
    }
    let mut shorthand = HashSet::new();
    let mut check_node = |node: NodeRef<'_>| {
        // Inline bodies belong to their own logical modules.
        if matches!(node, NodeRef::ModuleBody(_)) || cancel.check().is_err() {
            return false;
        }
        if declarations_eligible {
            match node {
                NodeRef::PatternField(field) if field.is_shorthand() => {
                    if let Some(name) = field.name() {
                        shorthand.insert(name.body_span().start);
                    }
                }
                NodeRef::FnDef(function) if function.body().is_none() => {
                    declaration_parameters(file, function.param_list(), out)
                }
                NodeRef::MethodDef(method) if method.body().is_none() => {
                    declaration_parameters(file, method.param_list(), out)
                }
                _ => {}
            }
        }
        let name = match node {
            NodeRef::GenericParam(parameter) => parameter.name(),
            _ => node.declaration_name(),
        };
        let Some(name) = name else {
            return true;
        };
        let span = name.body_span();
        let id = match node {
            NodeRef::StructDef(_)
            | NodeRef::EnumDef(_)
            | NodeRef::TraitDef(_)
            | NodeRef::TypeAlias(_)
            | NodeRef::GenericParam(_)
            | NodeRef::Variant(_)
            | NodeRef::AssociatedType(_)
            | NodeRef::NativeTypeDef(_) => LintId::NonUpperCamelCase,
            NodeRef::ConstDef(_) | NodeRef::StaticDef(_) => LintId::NonUpperCaseGlobals,
            NodeRef::FnDef(_)
            | NodeRef::MethodDef(_)
            | NodeRef::ModuleDef(_)
            | NodeRef::Field(_)
                if declarations_eligible && !exempt.contains(&span) =>
            {
                LintId::NonSnakeCase
            }
            _ => return true,
        };
        if let Some(location) = file.source().span(span) {
            naming(id, name.source_text(), location, out);
        }
        true
    };
    for item in file.syntax().items() {
        cancel.check()?;
        if facts.lowered.test || !test_only(item) {
            NodeRef::from(item).visit(&mut check_node);
        }
    }
    cancel.check()?;

    if !declarations_eligible {
        return Ok(());
    }
    patterns::collect(facts, &shorthand, out, cancel)?;
    for binding in usage::binding_usage(facts, cancel)? {
        cancel.check()?;
        let name = &binding.declaration.name;
        let Some(location) = binding.declaration.source_location() else {
            continue;
        };
        naming(LintId::NonSnakeCase, name, location, out);
        if binding.reads == 0 && !name.starts_with('_') && name != "self" {
            let id = match binding.kind {
                BindingKind::Local => LintId::UnusedBinding,
                BindingKind::Parameter => LintId::UnusedParameter,
            };
            push(id, location, format!("`{name}` is never read"), out);
        }
        if binding.kind == BindingKind::Local
            && binding.mutable
            && binding.initialized
            && binding.writes == 0
            && !binding.captured
        {
            push(
                LintId::UnnecessaryVar,
                location,
                format!("`{name}` is never rebound; use `val`"),
                out,
            );
        }
    }
    Ok(())
}

fn derived_hash(
    snapshot: &ProjectView,
    facts: &AnalyzedModule,
    out: &mut Vec<Finding>,
    cancel: &CancellationToken,
) -> Result<(), LintError> {
    let mut requests = facts.declarations.derived_impls().peekable();
    if requests.peek().is_none() {
        return Ok(());
    }
    let catalog = facts.aggregates.scope(cancel)?;
    let Some(eq) = catalog.language_trait(Protocol::PartialEq) else {
        return Ok(());
    };
    for (id, request) in requests {
        cancel.check()?;
        if request.protocol != Protocol::Hash {
            continue;
        }
        let Some(hash) = catalog.implementation_signature(id) else {
            continue;
        };
        let Some(span) = facts.lowered.source.span(request.site) else {
            continue;
        };
        let mut labels = Vec::new();
        for candidate in
            catalog.implementations_overlapping_receiver(&eq.declaration, &hash.for_type, cancel)
        {
            let manual = &candidate?.id;
            if manual.module().package() == id.module().package()
                && let Some(owner) = snapshot.module_by_identity(manual.module())
                && owner.declarations().impl_target(manual).is_some()
                && let Some(span) = owner.implementation_location(manual)
            {
                labels.push(DiagnosticLabel {
                    span,
                    style: LabelStyle::Secondary,
                    message: "handwritten `PartialEq` implementation".into(),
                });
            }
        }
        if !labels.is_empty() {
            let rule = LintId::DerivedHashWithManualEq.rule();
            out.push(Finding {
                kind: FindingKind::Rule {
                    rule,
                    source: None,
                    unfulfilled: None,
                },
                span: Some(span),
                message: rule.rationale.into(),
                labels,
            });
        }
    }
    Ok(())
}

fn declaration_parameters(
    file: &ModuleView<'_>,
    parameters: Ast<'_, ParamList>,
    out: &mut Vec<Finding>,
) {
    for parameter in parameters.params() {
        if let Some(name) = parameter.name()
            && let Some(location) = file.source().span(name.body_span())
        {
            naming(LintId::NonSnakeCase, name.source_text(), location, out);
        }
    }
}

fn naming(id: LintId, name: &str, location: FileSpan, out: &mut Vec<Finding>) {
    let spelling = name.trim_start_matches('_');
    if spelling.is_empty() {
        return;
    }
    let valid = match id {
        LintId::NonSnakeCase => !spelling.chars().any(char::is_uppercase),
        LintId::NonUpperCamelCase => {
            spelling.starts_with(char::is_uppercase) && !spelling.contains('_')
        }
        LintId::NonUpperCaseGlobals => !spelling.chars().any(char::is_lowercase),
        _ => unreachable!("naming rule"),
    };
    if !valid {
        push(
            id,
            location,
            format!(
                "`{name}` does not follow {}",
                id.rule().name.trim_start_matches("non_")
            ),
            out,
        );
    }
}

fn push(id: LintId, span: FileSpan, message: String, out: &mut Vec<Finding>) {
    out.push(Finding {
        kind: FindingKind::Rule {
            rule: id.rule(),
            source: None,
            unfulfilled: None,
        },
        span: Some(span),
        message,
        labels: Vec::new(),
    });
}
