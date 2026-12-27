//! Structural context for patterns whose input never produces a value.

use super::Alternatives;
use crate::{
    aggregates::{EnumSignature, StructSignature},
    resolver::resolved::ResolvedName,
    typeck::{body::BodyChecker, generic_match, queries::SemaQueries},
    types::{NamedGenericParam, TyExt, TypeSubstitution},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_hir::{
    collections::HashMap,
    hir::{
        expr::literal::LiteralKind,
        ids::PatternId,
        path::PathNames,
        pattern::{PatternFields, PatternKind, PositionalPatterns},
    },
};
use kagari_source::literal::numeric_literal_parts;
use kagari_types::{
    scalar::BuiltinType,
    surface::builtin_type,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use smallvec::SmallVec;

type Payloads<'a> = SmallVec<[(&'a Ty, PatternId); 1]>;

#[derive(Default)]
struct PayloadHints {
    applications: Vec<(Ty, Ty)>,
    patterns: HashMap<GenericParam, Alternatives>,
}

enum Constructor<'a> {
    Fixed(Ty),
    Struct(&'a StructSignature),
    Enum(&'a EnumSignature),
}

impl BodyChecker<'_> {
    pub(in crate::typeck::body) fn diverging_pattern_context(
        &self,
        pattern: PatternId,
        expected: &Ty,
    ) -> Option<Ty> {
        self.projection_context(&[pattern], expected)
    }

    pub(super) fn projection_context(&self, patterns: &[PatternId], expected: &Ty) -> Option<Ty> {
        if !expected.is_never() {
            return None;
        }
        // An explicit `!` in an alias is not a hole. Default only gaps left
        // after combining the structural evidence from all projections.
        let hint = self.pattern_hint(patterns.iter().rev().copied().collect())?;
        Some(if hint.has_unknown() {
            hint.substitute_once(|part| {
                matches!(part.kind(), TyKind::Unknown).then(|| expected.clone())
            })
        } else {
            hint
        })
    }

    /// Group alternatives at one projection, without expanding their product.
    /// Once the context is fixed, ordinary checking diagnoses incompatible
    /// constructors, aliases or payloads at their original sites.
    fn pattern_hint(&self, mut pending: Alternatives) -> Option<Ty> {
        let mut owner = None;
        let mut payloads = Payloads::new();
        let mut tuples = SmallVec::<[PositionalPatterns<'_>; 1]>::new();
        let mut arity = 0;
        let mut scalar_default = None;
        while let Some(pattern) = pending.pop() {
            self.cancel.check().ok()?;
            let kind = self.lowered.module.pattern(pattern).kind;
            match kind {
                PatternKind::Or(alternatives) => pending.extend(alternatives.iter().rev()),
                PatternKind::Literal(literal) => {
                    // A suffixed alternative can constrain an unsuffixed sibling.
                    // Leave decoding and range checks to the ordinary scalar check.
                    let ty = match literal.value.kind {
                        LiteralKind::Number | LiteralKind::Float => {
                            let (_, suffix) = numeric_literal_parts(&literal.value.text);
                            if let Some(ty) = suffix.and_then(builtin_type) {
                                ty
                            } else {
                                scalar_default =
                                    Some(if literal.value.kind == LiteralKind::Number {
                                        BuiltinType::I32
                                    } else {
                                        BuiltinType::F64
                                    });
                                continue;
                            }
                        }
                        LiteralKind::Char => BuiltinType::Char,
                        LiteralKind::Bool => BuiltinType::Bool,
                        LiteralKind::String => BuiltinType::String,
                        LiteralKind::Byte(_) => BuiltinType::U8,
                    };
                    return Some(Ty::builtin(ty));
                }
                PatternKind::Tuple(elements) => {
                    arity = arity.max(elements.elements.len());
                    tuples.push(elements);
                }
                PatternKind::Name { .. }
                | PatternKind::Struct { .. }
                | PatternKind::EnumVariant { .. } => {
                    let Some(candidate) = self.constructor_hint(pattern, kind, &mut payloads)
                    else {
                        continue;
                    };
                    let fixed = match &candidate {
                        Constructor::Fixed(_) => true,
                        Constructor::Struct(s) => s.generic_params.is_empty(),
                        Constructor::Enum(e) => e.generic_params.is_empty(),
                    };
                    if fixed {
                        owner = Some(candidate);
                        break;
                    }
                    owner.get_or_insert(candidate);
                }
                _ => {}
            }
        }
        if let Some(owner) = owner {
            return Some(match owner {
                Constructor::Fixed(ty) => ty,
                Constructor::Struct(s) => Ty::script_struct(
                    self.application_hint(&s.id, &s.generic_params, payloads)?,
                    s.is_value,
                ),
                Constructor::Enum(e) => {
                    Ty::enumeration(self.application_hint(&e.id, &e.generic_params, payloads)?)
                }
            });
        }
        if tuples.is_empty() {
            return scalar_default.map(Ty::builtin);
        }

        if arity == 0 {
            return Some(Ty::builtin(BuiltinType::Unit));
        }
        // Map both sides of `..` only after seeing the shared arity. An
        // incompatible exact arity is rejected by the ordinary tuple check.
        let mut slots = vec![Alternatives::new(); arity];
        for elements in tuples.into_iter().rev() {
            if let Some(indices) = elements.slots(arity) {
                for (element, slot) in elements.elements.iter().zip(indices) {
                    slots[slot].push(element);
                }
            }
        }
        Some(Ty::tuple(
            slots
                .into_iter()
                .map(|children| self.pattern_hint(children).unwrap_or_else(Ty::unknown))
                .collect(),
        ))
    }

    fn constructor_hint<'a>(
        &'a self,
        pattern: PatternId,
        kind: PatternKind<'_>,
        payloads: &mut Payloads<'a>,
    ) -> Option<Constructor<'a>> {
        let selected = self.names.pattern_constructor(pattern);
        if let Some(ResolvedName::UnitConstructor(id)) = selected {
            return self.queries().struct_signature(id).map(Constructor::Struct);
        }
        let path = match kind {
            PatternKind::Name { local } if selected.is_some() => {
                PathNames::single(self.lowered.module.nodes.local(local).name)
            }
            PatternKind::EnumVariant { path, .. } | PatternKind::Struct { path, .. } => path,
            _ => return None,
        };
        if let Some((owner, _)) = path.owner_and_member()
            && let Some(alias) = self.fixed_pattern_alias(owner)
            && matches!(alias.kind(), TyKind::Enum(_))
        {
            return Some(Constructor::Fixed(alias));
        }
        let Some(variant) = self.pattern_variant_signature(selected, path) else {
            let (None, PatternKind::Struct { fields, .. }) = (selected, kind) else {
                return None;
            };
            if let Some(alias) = self.fixed_pattern_alias(path)
                && matches!(alias.kind(), TyKind::Struct(_) | TyKind::ValueStruct(_))
            {
                return Some(Constructor::Fixed(alias));
            }
            let structure = self
                .queries()
                .struct_signature(&self.resolve_struct_id(path)?)?;
            if !structure.generic_params.is_empty() {
                let members = structure
                    .fields
                    .iter()
                    .filter(|field| {
                        field
                            .visibility
                            .allows(field.owner.module(), self.lowered.source.module_identity())
                    })
                    .map(|field| (field.name.as_str(), &field.ty));
                Self::named_payloads(payloads, fields, members);
            }
            return Some(Constructor::Struct(structure));
        };
        let enumeration = self.queries().enum_signature(&variant.owner)?;
        if !enumeration.generic_params.is_empty() {
            match kind {
                PatternKind::EnumVariant { fields, .. } => {
                    if let Some(slots) = fields.slots(variant.payload.len()) {
                        for (child, slot) in fields.elements.iter().zip(slots) {
                            payloads.push((&variant.payload[slot], child));
                        }
                    }
                }
                PatternKind::Struct { fields, .. } => {
                    if let Some(labels) = variant.shape.labels() {
                        Self::named_payloads(
                            payloads,
                            fields,
                            labels.iter().map(String::as_str).zip(&variant.payload),
                        );
                    }
                }
                _ => {}
            }
        }
        Some(Constructor::Enum(enumeration))
    }

    fn fixed_pattern_alias(&self, path: PathNames<'_>) -> Option<Ty> {
        let alias = self.pattern_alias(path)?;
        alias
            .parameters
            .is_empty()
            .then(|| self.semantic_type(&alias.target))
    }

    fn application_hint(
        &self,
        id: &DefinitionId,
        parameters: &[NamedGenericParam],
        payloads: Payloads<'_>,
    ) -> Option<NominalTy> {
        let mut hints = PayloadHints::default();
        for (template, child) in payloads {
            self.collect_payload(&mut hints, template, child);
        }
        // `(.., x)` supplies only a minimum arity. Project complete alias
        // applications first; ordinary checking then maps x onto the real slot.
        let mut substitution = TypeSubstitution::default();
        for (template, target) in hints.applications {
            self.checked_query(generic_match::infer(
                &template,
                &target,
                parameters,
                &mut substitution,
                self.cancel,
                None,
            ))
            .ok()?;
        }
        Some(NominalTy {
            declaration: id.clone(),
            arguments: parameters
                .iter()
                .map(|param| {
                    substitution
                        .remove(&param.identity)
                        .or_else(|| {
                            let mut children = hints.patterns.remove(&param.identity)?;
                            children.reverse();
                            self.pattern_hint(children)
                        })
                        .unwrap_or_else(Ty::unknown)
                })
                .collect(),
            associated_types: Default::default(),
        })
    }

    // Follow only written projections of the declared template. For example,
    // `Some((.., A))` against `Option<(T, T)>` constrains T via slot 1, not
    // via a guessed one-element tuple. No expansion of unwritten fields.
    fn collect_payload(&self, hints: &mut PayloadHints, template: &Ty, child: PatternId) {
        if !template.contains_parameter() || self.cancel.check().is_err() {
            return;
        }
        let kind = self.lowered.module.pattern(child).kind;
        match (template.kind(), kind) {
            (TyKind::Parameter(param), _) => {
                hints.patterns.entry(param.clone()).or_default().push(child);
            }
            (_, PatternKind::Or(alternatives)) => {
                for alternative in alternatives.iter() {
                    self.collect_payload(hints, template, alternative);
                }
            }
            (TyKind::Tuple(types), PatternKind::Tuple(elements)) => {
                if let Some(slots) = elements.slots(types.len()) {
                    for (element, slot) in elements.elements.iter().zip(slots) {
                        self.collect_payload(hints, &types[slot], element);
                    }
                }
            }
            (TyKind::Struct(owner) | TyKind::ValueStruct(owner) | TyKind::Enum(owner), _) => {
                let mut fields = Payloads::new();
                let parameters = match self.constructor_hint(child, kind, &mut fields) {
                    Some(Constructor::Struct(s)) if s.id == owner.declaration => &s.generic_params,
                    Some(Constructor::Enum(e)) if e.id == owner.declaration => &e.generic_params,
                    Some(Constructor::Fixed(target)) => {
                        hints.applications.push((template.clone(), target));
                        return;
                    }
                    _ => return,
                };
                let substitution = parameters
                    .iter()
                    .cloned()
                    .zip(owner.arguments.iter().cloned())
                    .collect();
                for (field, pattern) in fields {
                    self.collect_payload(hints, &field.substitute(&substitution), pattern);
                }
            }
            _ => {}
        }
    }

    fn named_payloads<'a>(
        payloads: &mut Payloads<'a>,
        fields: PatternFields<'_>,
        members: impl Iterator<Item = (&'a str, &'a Ty)>,
    ) {
        let mut written: HashMap<_, _> = fields
            .iter()
            .map(|field| (field.name, field.pattern))
            .collect();
        for (name, ty) in members {
            if written.is_empty() {
                break;
            }
            if let Some(child) = written.remove(name) {
                payloads.push((ty, child));
            }
        }
    }
}
