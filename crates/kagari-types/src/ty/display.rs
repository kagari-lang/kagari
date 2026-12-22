//! Diagnostic spelling borrows names from the semantic snapshot that owns the IDs.
use crate::{
    range::RangeKind,
    surface as standard_surface,
    ty::{GenericParam, Ty, TyKind},
};
use kagari_base::identity::definition::DefinitionId;

fn name(id: &DefinitionId) -> &str {
    id.name().expect("named diagnostic identity")
}

impl Ty {
    /// Formats a diagnostic type spelling using borrowed declaration names.
    ///
    /// This is not a unique serialized identity or guaranteed round-trippable source.
    /// Associated members appear in canonical identity order, independent of allocation order.
    ///
    /// # Panics
    ///
    /// Panics if a named type identity instead names a module root.
    pub fn display_name(&self) -> String {
        self.display_with(&|_| None)
    }

    /// Use the owning source headers to spell declared binders when available.
    pub fn display_with<'a>(
        &self,
        binder_name: &impl Fn(&GenericParam) -> Option<&'a str>,
    ) -> String {
        enum Part<'a> {
            Type(&'a Ty),
            Text(&'a str),
        }

        fn sequence<'a>(
            pending: &mut Vec<Part<'a>>,
            args: &'a [Ty],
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
                Part::Type(ty) => match ty.kind() {
                    // Keep the known structure readable without spelling a
                    // recovery hole as a nested type, e.g. Vec<<error>>.
                    TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => output.push('_'),
                    TyKind::Builtin(ty) => output.push_str(
                        standard_surface::builtin_type_spec(*ty)
                            .map_or("<builtin>", |spec| spec.name),
                    ),
                    TyKind::Tuple(items) => sequence(&mut pending, items, "(", ")"),
                    TyKind::Function { params, result } => {
                        pending.push(Part::Type(result));
                        pending.push(Part::Text(" -> "));
                        sequence(&mut pending, params, "fn(", ")");
                    }

                    TyKind::Array(item) => {
                        pending.push(Part::Text("]"));
                        pending.push(Part::Type(item));
                        pending.push(Part::Text("["));
                    }

                    TyKind::Host(nominal)
                    | TyKind::NativeObject(nominal)
                    | TyKind::Struct(nominal)
                    | TyKind::ValueStruct(nominal)
                    | TyKind::Enum(nominal)
                    | TyKind::Trait(nominal) => {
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
                    TyKind::Parameter(parameter) => match binder_name(parameter) {
                        Some(name) => output.push_str(name),
                        None => output.push_str(&format!("#{}", parameter.position)),
                    },
                    TyKind::SelfType(_) => output.push_str("Self"),
                    TyKind::Projection {
                        receiver,
                        interface,
                        member,
                        arguments,
                    } => {
                        output.push_str(&format!(
                            "<{} as {}>::{}",
                            receiver.display_with(binder_name),
                            name(&interface.declaration),
                            name(member)
                        ));
                        if !arguments.is_empty() {
                            output.push('<');
                            output.push_str(
                                &arguments
                                    .iter()
                                    .map(|ty| ty.display_with(binder_name))
                                    .collect::<Vec<_>>()
                                    .join(", "),
                            );
                            output.push('>');
                        }
                    }
                    TyKind::Range(item, kind) => {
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
