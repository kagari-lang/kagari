//! Classify outer attributes before assigning implementation occurrences.

use super::SOURCE_ATTRIBUTES;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::{
    hir::{
        attribute::{AttributeForm, AttributeTarget, AttributeValue},
        item::{Item, Module},
    },
    imports::SourceItem,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::language::Protocol;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeriveRequest {
    pub(crate) owner: SourceItem,
    pub(crate) protocol: Protocol,
    pub(crate) site: Span,
}

#[derive(Debug)]
pub(crate) struct Attributes {
    pub(crate) derives: Arc<[DeriveRequest]>,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

const DERIVABLE: [Protocol; 4] = [
    Protocol::Debug,
    Protocol::PartialEq,
    Protocol::Eq,
    Protocol::Hash,
];

fn invalid(reason: &'static str, site: Span) -> Diagnostic {
    Diagnostic::error(DiagnosticKind::InvalidDerive { reason }).with_span(site)
}

/// Attribute sites and local owners belong to exactly one lowering.
/// Keep authored order in HIR and register only complete lists in canonical order.
pub(crate) fn classify(
    module: &Module,
    cancel: &CancellationToken,
) -> Result<Option<Arc<Attributes>>, Cancelled> {
    let mut derives = Vec::new();
    let mut diagnostics = Vec::new();
    let mut previous = None;
    'attributes: for (attribute, site) in module.attribute_sites() {
        cancel.check()?;
        let kind = match attribute.name.as_str() {
            "derive" => None,
            name if SOURCE_ATTRIBUTES.contains(&name) || name.starts_with("tool::") => continue,
            "reflect" | "requires" | "profile" => Some(DiagnosticKind::UnsupportedAttribute {
                name: attribute.name.clone(),
            }),
            _ => Some(DiagnosticKind::UnknownAttribute {
                name: attribute.name.clone(),
            }),
        };
        if let Some(kind) = kind {
            diagnostics.push(Diagnostic::error(kind).with_span(site.full));
            continue;
        }
        let owner = match attribute.target {
            AttributeTarget::Item(Item::Struct(id)) => SourceItem::Struct(id),
            AttributeTarget::Item(Item::Enum(id)) => SourceItem::Enum(id),
            _ => {
                diagnostics.push(invalid("expected a Script struct or enum", site.full));
                continue;
            }
        };
        // All outer attributes on one declaration precede its members.
        if let Some((target, first, start, gate)) = previous
            && target == owner
        {
            if derives.len() > start {
                derives.truncate(start);
                diagnostics.remove(gate);
            }
            diagnostics.push(invalid("use a single derive list", site.full).with_related(first));
            continue;
        }
        previous = Some((owner, site.full, derives.len(), diagnostics.len()));
        let AttributeForm::Arguments(arguments) = &attribute.form else {
            diagnostics.push(invalid("expected #[derive(...)]", site.full));
            continue;
        };
        if arguments.is_empty() {
            diagnostics.push(invalid("expected at least one protocol", site.full));
            continue;
        }
        let mut names = [None; DERIVABLE.len()];
        // Reject this list as a unit at its first error. A repeated name
        // cannot contribute any more requests or independent obligations.
        for (argument, &span) in arguments.iter().zip(&site.arguments) {
            cancel.check()?;
            let index = match (&argument.name, &argument.value) {
                (None, AttributeValue::Path(name)) => {
                    DERIVABLE.iter().position(|p| p.name() == name)
                }
                _ => None,
            };
            let Some(index) = index else {
                diagnostics.push(invalid("expected Debug, PartialEq, Eq or Hash", span));
                continue 'attributes;
            };
            if let Some(first) = names[index] {
                diagnostics.push(invalid("duplicate protocol", span).with_related(first));
                continue 'attributes;
            }
            names[index] = Some(span);
        }
        // DR07 removes the source gate once every consumer admits these methods.
        diagnostics.push(
            Diagnostic::error(DiagnosticKind::UnknownAttribute {
                name: attribute.name.clone(),
            })
            .with_span(site.full),
        );
        for (protocol, span) in DERIVABLE.into_iter().zip(names) {
            if let Some(site) = span {
                derives.push(DeriveRequest {
                    owner,
                    protocol,
                    site,
                });
            }
        }
    }

    derives.sort_by_key(|request| match request.owner {
        SourceItem::Struct(id) => module.headers.structs[id.index()].name.as_str(),
        SourceItem::Enum(id) => module.headers.enums[id.index()].name.as_str(),
        _ => unreachable!(),
    });
    let facts = Attributes {
        derives: if derives.is_empty() {
            Arc::default()
        } else {
            derives.into()
        },
        diagnostics,
    };
    Ok((!facts.derives.is_empty() || !facts.diagnostics.is_empty()).then(|| Arc::new(facts)))
}
