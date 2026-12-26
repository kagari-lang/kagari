//! Diagnostic spelling borrows names from the semantic snapshot that owns the IDs.
use crate::{
    language::constructors::NativeTypeConstructor,
    range::RangeKind,
    surface as standard_surface,
    ty::{DisplayTarget, GenericParam, NominalTy, Ty, TyKind},
};
use kagari_base::{identity::definition::DefinitionId, span::Span};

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
        self.display_with_names(binder_name, |_, _| {})
    }

    /// Render the same diagnostic spelling, emitting UTF-8 byte ranges and
    /// identities for the names in display order. Punctuation, scalars and
    /// synthetic binder placeholders have no source name.
    pub fn display_with_names<'a>(
        &self,
        binder_name: &impl Fn(&GenericParam) -> Option<&'a str>,
        mut named: impl FnMut(Span, DisplayTarget<'_>),
    ) -> String {
        enum Part<'a> {
            Type(&'a Ty),
            Nominal(&'a NominalTy),
            Text(&'a str),
            Name(&'a str, DisplayTarget<'a>),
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
                Part::Name(text, target) => {
                    let start = output.len();
                    output.push_str(text);
                    named(Span::new(start, output.len()), target);
                }
                Part::Nominal(nominal) => {
                    if !nominal.arguments.is_empty() || !nominal.associated_types.is_empty() {
                        pending.push(Part::Text(">"));
                        let members = &nominal.associated_types;
                        for (index, (member, ty)) in members.iter().enumerate().rev() {
                            pending.push(Part::Type(ty));
                            pending.push(Part::Text(" = "));
                            pending
                                .push(Part::Name(name(member), DisplayTarget::Definition(member)));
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
                    pending.push(Part::Name(
                        name(&nominal.declaration),
                        DisplayTarget::Definition(&nominal.declaration),
                    ));
                }
                Part::Type(ty) => match ty.kind() {
                    // Keep the known structure readable without spelling a
                    // recovery hole as a nested type, e.g. Vec<<error>>.
                    TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => output.push('_'),
                    TyKind::Builtin(builtin) => {
                        let name = standard_surface::builtin_type_spec(*builtin)
                            .map_or("<builtin>", |spec| spec.name);
                        if let Some(native) = NativeTypeConstructor::from_receiver(ty) {
                            pending.push(Part::Name(name, DisplayTarget::Native(native)));
                        } else {
                            output.push_str(name);
                        }
                    }
                    TyKind::Tuple(items) => {
                        let close = if items.len() == 1 { ",)" } else { ")" };
                        sequence(&mut pending, items, "(", close)
                    }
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
                    | TyKind::Trait(nominal) => pending.push(Part::Nominal(nominal)),
                    TyKind::Parameter(parameter) => match binder_name(parameter) {
                        Some(name) => {
                            pending.push(Part::Name(name, DisplayTarget::Parameter(parameter)))
                        }
                        None => output.push_str(&format!("#{}", parameter.position)),
                    },
                    TyKind::SelfType(id) => {
                        pending.push(Part::Name("Self", DisplayTarget::Definition(id)))
                    }
                    TyKind::Projection {
                        receiver,
                        interface,
                        member,
                        arguments,
                    } => {
                        if !arguments.is_empty() {
                            sequence(&mut pending, arguments, "<", ">");
                        }
                        pending.push(Part::Name(name(member), DisplayTarget::Definition(member)));
                        pending.push(Part::Text(">::"));
                        pending.push(Part::Nominal(interface));
                        pending.push(Part::Text(" as "));
                        pending.push(Part::Type(receiver));
                        pending.push(Part::Text("<"));
                    }
                    TyKind::Range(item, kind) => {
                        if *kind != RangeKind::Full {
                            pending.push(Part::Text(">"));
                            pending.push(Part::Type(item));
                            pending.push(Part::Text("<"));
                        }
                        pending.push(Part::Name(
                            kind.name(),
                            DisplayTarget::Native(NativeTypeConstructor::Range(*kind)),
                        ));
                    }
                },
            }
        }
        output
    }
}
