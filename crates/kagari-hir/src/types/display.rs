//! Diagnostic spelling borrows names from the semantic snapshot that owns the IDs.
use crate::types::TypeId;
use kagari_common::identity::definition::DefinitionId;
use kagari_types::{range::RangeKind, surface as standard_surface};

fn name(id: &DefinitionId) -> &str {
    id.name().expect("named diagnostic identity")
}

impl TypeId {
    /// Formats a diagnostic type spelling using borrowed declaration names.
    ///
    /// This is not a unique serialized identity or guaranteed round-trippable source.
    /// Associated members appear in canonical identity order, independent of allocation order.
    ///
    /// # Panics
    ///
    /// Panics if a named type identity instead names a module root.
    pub fn display_name(&self) -> String {
        enum Part<'a> {
            Type(&'a TypeId),
            Text(&'a str),
        }

        fn sequence<'a>(
            pending: &mut Vec<Part<'a>>,
            args: &'a [TypeId],
            open: &'a str,
            close: &'a str,
        ) {
            pending.push(Part::Text(close));
            for (index, ty) in args.iter().enumerate().rev() {
                pending.push(Part::Type(ty));
                if index > 0 {
                    pending.push(Part::Text(", "));
                }
            }
            pending.push(Part::Text(open));
        }

        let mut output = String::new();
        let mut pending = vec![Part::Type(self)];
        while let Some(part) = pending.pop() {
            match part {
                Part::Text(text) => output.push_str(text),
                Part::Type(ty) => match ty {
                    Self::Inference(_) => output.push('_'),
                    Self::Unknown => output.push_str("<unknown>"),
                    Self::Error => output.push_str("<error>"),
                    Self::Host(id) => output.push_str(name(id)),
                    Self::Builtin(ty) => output.push_str(
                        standard_surface::builtin_type_spec(*ty)
                            .map_or("<builtin>", |spec| spec.name),
                    ),
                    Self::Tuple(items) => sequence(&mut pending, items, "(", ")"),
                    Self::Function { params, result } => {
                        pending.push(Part::Type(result));
                        pending.push(Part::Text(" -> "));
                        sequence(&mut pending, params, "fn(", ")");
                    }

                    Self::Array(item) => {
                        pending.push(Part::Text("]"));
                        pending.push(Part::Type(item));
                        pending.push(Part::Text("["));
                    }

                    Self::NativeObject(nominal)
                    | Self::Struct(nominal)
                    | Self::Enum(nominal)
                    | Self::Trait(nominal) => {
                        if !nominal.arguments.is_empty() || !nominal.associated_types.is_empty() {
                            pending.push(Part::Text(">"));
                            let members = &nominal.associated_types;
                            for (index, (member, ty)) in members.iter().enumerate().rev() {
                                pending.push(Part::Type(ty));
                                pending.push(Part::Text(" = "));
                                pending.push(Part::Text(name(member)));
                                if index > 0 || !nominal.arguments.is_empty() {
                                    pending.push(Part::Text(", "));
                                }
                            }
                            for (index, ty) in nominal.arguments.iter().enumerate().rev() {
                                pending.push(Part::Type(ty));
                                if index > 0 {
                                    pending.push(Part::Text(", "));
                                }
                            }
                            pending.push(Part::Text("<"));
                        }
                        pending.push(Part::Text(name(&nominal.declaration)));
                    }
                    Self::Generic(parameter) => output.push_str(&parameter.name),
                    Self::SelfType(_) => output.push_str("Self"),
                    Self::Projection {
                        receiver,
                        interface,
                        member,
                        arguments,
                    } => {
                        output.push_str(&format!(
                            "<{} as {}>::{}",
                            receiver.display_name(),
                            name(&interface.declaration),
                            name(member)
                        ));
                        if !arguments.is_empty() {
                            output.push('<');
                            output.push_str(
                                &arguments
                                    .iter()
                                    .map(|ty| ty.display_name())
                                    .collect::<Vec<_>>()
                                    .join(", "),
                            );
                            output.push('>');
                        }
                    }
                    Self::Range(item, kind) => {
                        if *kind != RangeKind::Full {
                            pending.push(Part::Text(">"));
                            pending.push(Part::Type(item));
                            pending.push(Part::Text("<"));
                        }
                        pending.push(Part::Text(kind.name()));
                    }
                },
            }
        }
        output
    }
}
