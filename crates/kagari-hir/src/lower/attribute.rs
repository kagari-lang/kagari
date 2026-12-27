//! Attribute payload parsing and attachment to already-known declaration identities.

use crate::{
    hir::{
        attribute::{
            AttributeArgument, AttributeFact, AttributeForm, AttributePayload, AttributeTarget,
            AttributeValue,
        },
        item::source_map::AttributeSite,
    },
    lower::context::{Lowerer, token_span},
};
use kagari_base::span::Span;
use kagari_syntax::ast::{
    borrow::{Ast, AttributeOwner, NodeData},
    item::{
        Attribute, AttributeArg, AttributePayload as AstAttributePayload,
        AttributeValue as AstAttributeValue,
    },
    misc::Path,
    site::{Required, SeparatedList},
};

impl Lowerer {
    pub(crate) fn attach_attributes<T: AttributeOwner + NodeData>(
        &mut self,
        owner: Ast<'_, T>,
        target: AttributeTarget,
    ) {
        for attribute in owner.attributes() {
            if self.cancel.check().is_err() {
                break;
            }
            let name = attribute.name_text().unwrap_or_default();
            // Selection has already consumed the condition. Only the marker
            // is needed later to collect the checked case inventory.
            if name == "cfg" {
                continue;
            }
            let (form, arguments) = attribute_form(attribute);
            self.attributes.push((
                AttributeFact { target, name, form },
                AttributeSite {
                    full: token_span(&attribute),
                    arguments,
                },
            ));
        }
    }
}

fn attribute_argument(arg: Ast<'_, AttributeArg>) -> AttributeArgument {
    let value = match arg.value() {
        Some(value) => attribute_value(value),
        None => AttributeValue::Missing,
    };
    AttributeArgument {
        name: arg.name_text(),
        value,
    }
}

fn attribute_value(value: Ast<'_, AstAttributeValue>) -> AttributeValue {
    match value.data() {
        AstAttributeValue::Literal(_) => AttributeValue::Literal(value.source_text().to_owned()),
        AstAttributeValue::Path(path) if attribute_path_is_complete(path) => {
            AttributeValue::Path(value.source_text().to_owned())
        }
        AstAttributeValue::List(list)
            if list.close.as_ref().is_some()
                && value.unexpected().next().is_none()
                && attribute_separators_are_present(&list.elements) =>
        {
            AttributeValue::List(attribute_arguments(&list.elements, value.elements(), None))
        }
        AstAttributeValue::Path(_) | AstAttributeValue::List(_) | AstAttributeValue::Error(_) => {
            AttributeValue::Malformed
        }
    }
}

fn attribute_path_is_complete(path: &Path) -> bool {
    match path {
        Path::Single(_) => true,
        Path::Segmented(path) => path
            .rest
            .iter()
            .all(|segment| segment.name.as_ref().is_some()),
    }
}

fn attribute_separators_are_present(list: &SeparatedList<AttributeArg>) -> bool {
    list.entries
        .iter()
        .all(|entry| !matches!(entry.separator, Some(Required::Missing { .. })))
}

fn attribute_arguments<'a>(
    list: &SeparatedList<AttributeArg>,
    mut arguments: impl Iterator<Item = Ast<'a, AttributeArg>>,
    mut sites: Option<&mut Vec<Span>>,
) -> Vec<AttributeArgument> {
    // Typed iterators omit missing entries; retain their original list positions.
    list.entries
        .iter()
        .map(|entry| match entry.element {
            Required::Present(_) => {
                let argument = arguments.next().expect("present argument");
                if let Some(sites) = &mut sites {
                    sites.push(token_span(&argument));
                }
                attribute_argument(argument)
            }
            Required::Missing { at } => {
                if let Some(sites) = &mut sites {
                    sites.push(Span::new(at as usize, at as usize));
                }
                AttributeArgument {
                    name: None,
                    value: AttributeValue::Missing,
                }
            }
        })
        .collect()
}

fn attribute_form(attribute: Ast<'_, Attribute>) -> (AttributeForm, Box<[Span]>) {
    let data = attribute.data();
    let mut sites = Vec::new();
    let mut malformed = data.open.as_ref().is_none()
        || data.close.as_ref().is_none()
        || !data.path.as_ref().is_some_and(attribute_path_is_complete)
        || attribute.unexpected().next().is_some();
    // Dispatch on the raw payload: a written `=` with no value is not bare syntax.
    let payload = match &data.payload {
        None => AttributePayload::Bare,
        Some(AstAttributePayload::Value { value, .. }) => AttributePayload::Value(match value {
            Required::Missing { .. } => AttributeValue::Missing,
            Required::Present(_) => {
                attribute_value(attribute.value().expect("present assigned value"))
            }
        }),
        Some(AstAttributePayload::Arguments(args)) => {
            let view = attribute.args().expect("argument payload");
            malformed |= args.close.as_ref().is_none()
                || view.unexpected().next().is_some()
                || !attribute_separators_are_present(&args.arguments);
            sites.reserve_exact(args.arguments.entries.len());
            AttributePayload::Arguments(attribute_arguments(
                &args.arguments,
                view.arguments(),
                Some(&mut sites),
            ))
        }
    };
    let form = if malformed {
        AttributeForm::Malformed {
            recovered: Some(payload),
        }
    } else {
        match payload {
            AttributePayload::Bare => AttributeForm::Bare,
            AttributePayload::Value(value) => AttributeForm::Value(value),
            AttributePayload::Arguments(arguments) => AttributeForm::Arguments(arguments),
        }
    };
    (form, sites.into_boxed_slice())
}
