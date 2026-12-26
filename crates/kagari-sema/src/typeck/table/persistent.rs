//! Checked body facts for a trusted local compiler generation. One row per
//! current HIR site rebinds relative slots to the fresh lowering. An exact
//! round trip on save guards all unsupported semantic tables. The caller
//! matches the body key and replays ordered reads before decoding.

mod calls;
mod dictionary;

use self::{
    calls::{Branch, Call},
    dictionary::{Decoder, Dictionary, Encoder, Name, Type},
};
use super::{
    BodyCheckResult, CallFact, CallTarget, EnumConstructor, ResolvedEnumConstructor,
    ResolvedTypeRef, ResolvedTypeTarget,
};
use crate::{
    aggregates::CatalogView,
    declarations::Declarations,
    resolver::resolved::{ResolvedName, ResolvedNames},
    semantic::body_slots::BodyNode,
    typeck::scalar::ScalarValue,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    decode_limits::bounded_vec,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_hir::{
    hir::{
        expr::ExprKind,
        ids::BodyOwner,
        item::function::{Function, FunctionImplementation, FunctionKind},
        pattern::PatternKind,
    },
    lower::LoweredModule,
};
use kagari_types::ty::{Ty, TyKind};
use postcard::{experimental::serialized_size, take_from_bytes, to_slice};
use serde::{Deserialize, Deserializer, Serialize};

const MAX_BYTES: usize = 256 * 1024;
const MAX_ROWS: usize = 2048;
const MAX_ARGUMENTS: usize = 64;

/// Size before allocating. The entire reads + facts record shares one cap.
pub(crate) fn encode_part(value: &impl Serialize, used: usize) -> Option<Vec<u8>> {
    let n = serialized_size(value).ok()?;
    if used.checked_add(n)? > MAX_BYTES {
        return None;
    }
    let mut bytes = vec![0; n];
    (to_slice(value, &mut bytes).ok()?.len() == n).then_some(bytes)
}

pub(crate) fn encode(
    facts: &BodyCheckResult,
    lowered: &LoweredModule,
    owner: BodyOwner,
    aggregates: &CatalogView<'_>,
    cancel: &CancellationToken,
) -> Result<Option<Vec<u8>>, Cancelled> {
    cancel.check()?;
    let bytes = (|| {
        let body = Body::new(lowered, owner, cancel)?;
        let record = body.capture(facts)?;
        // Reject every unsupported side table, coercion or incomplete signature,
        // including facts introduced after this codec was written.
        if body.bind(&record, aggregates)? != *facts {
            return None;
        }
        encode_part(&record, 0)
    })();
    cancel.check()?;
    Ok(bytes)
}

pub(crate) fn decode(
    bytes: &[u8],
    lowered: &LoweredModule,
    owner: BodyOwner,
    names: &ResolvedNames,
    declarations: &Declarations,
    aggregates: &CatalogView<'_>,
    cancel: &CancellationToken,
) -> Result<Option<BodyCheckResult>, Cancelled> {
    cancel.check()?;
    let facts = (|| {
        if bytes.len() > MAX_BYTES {
            return None;
        }
        let body = Body::new(lowered, owner, cancel)?;
        let (record, tail) = take_from_bytes(bytes).ok()?;
        if !tail.is_empty() {
            return None;
        }
        let facts = body.bind(&record, aggregates)?;
        body.check_bindings(&facts, names, declarations)?;
        let canonical = encode_part(&body.capture(&facts)?, 0)?;
        (canonical == bytes).then_some(facts)
    })();
    cancel.check()?;
    Ok(facts)
}

fn rows<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    bounded_vec(d, MAX_ROWS, "body rows")
}

fn arguments<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    bounded_vec(d, MAX_ARGUMENTS, "body arguments")
}

fn project<A, B>(value: Option<A>, convert: impl FnOnce(A) -> Option<B>) -> Option<Option<B>> {
    match value {
        None => Some(None),
        Some(value) => convert(value).map(Some),
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    dictionary: Dictionary,
    owner: Name,
    #[serde(deserialize_with = "rows")]
    expressions: Vec<Expression>,
    #[serde(deserialize_with = "rows")]
    patterns: Vec<Pattern>,
    #[serde(deserialize_with = "rows")]
    places: Vec<Place>,
    #[serde(deserialize_with = "rows")]
    references: Vec<Option<(Type, Option<Name>)>>,
}

#[derive(Serialize, Deserialize)]
struct Expression {
    ty: Option<Type>,
    call: Option<Box<Call>>,
    protocol_receiver: Option<Type>,
    field: Option<Name>,
    variant: Option<(Name, Name)>,
    branch: Option<Branch>,
}

#[derive(Serialize, Deserialize)]
struct Pattern {
    ty: Option<Type>,
    local: Option<Type>,
    variant: Option<Name>,
    slots: Option<Slots>,
}

// A unit variant can select an empty payload. Absence means that no
// positional pattern mapping was selected at this site.
#[derive(Serialize, Deserialize)]
struct Slots(#[serde(deserialize_with = "arguments")] Vec<u32>);

#[derive(Serialize, Deserialize)]
struct Place {
    ty: Option<Type>,
    field: Option<Name>,
}

pub(crate) fn eligible(function: &Function) -> bool {
    function.kind == FunctionKind::User
        && !function.is_async
        && function.implementation == FunctionImplementation::Script
}

struct Body<'a> {
    lowered: &'a LoweredModule,
    function: &'a Function,
    owner: BodyOwner,
    id: DefinitionId,
    cancel: &'a CancellationToken,
}

impl<'a> Body<'a> {
    fn new(
        lowered: &'a LoweredModule,
        owner: BodyOwner,
        cancel: &'a CancellationToken,
    ) -> Option<Self> {
        let BodyOwner::Function(slot) = owner else {
            return None;
        };
        let function = lowered.module.headers.functions.get(slot.index())?;
        if function.id != slot || !eligible(function) {
            return None;
        }
        let id = DefinitionId::root(lowered.source.module_identity().clone())
            .ok()?
            .child(DefinitionKind::Function, &function.name, 0)
            .ok()?;
        Some(Self {
            lowered,
            function,
            owner,
            id,
            cancel,
        })
    }

    fn capture(&self, facts: &BodyCheckResult) -> Option<Record> {
        if !facts.is_valid() || !facts.diagnostics().is_empty() {
            return None;
        }
        let mut out = Encoder::default();
        let owner = out.name(&self.id)?;
        let module = &self.lowered.module;
        let mut expressions = Vec::new();
        for (expr, _) in module.nodes.body_expression_sites(self.owner) {
            self.cancel.check().ok()?;
            if expressions.len() == MAX_ROWS || expressions.len() != expr.index() {
                return None;
            }
            let slot = expr.relative();
            expressions.push(Expression {
                ty: project(facts.exprs.get(expr.index()), |ty| out.ty(ty))?,
                call: project(facts.calls.get(&slot), |call| {
                    Call::capture(call.selected()?, &mut out).map(Box::new)
                })?,
                protocol_receiver: project(facts.protocol_receivers.get(&slot), |ty| out.ty(ty))?,
                field: project(facts.expr_fields.get(&slot), |id| out.name(id))?,
                variant: project(facts.enum_constructors.get(&slot), |item| {
                    let EnumConstructor::Resolved(item) = item else {
                        return None;
                    };
                    Some((
                        out.name(&item.enumeration)?,
                        out.name(item.variant.as_ref()?)?,
                    ))
                })?,
                branch: project(facts.propagations.get(&slot), |item| {
                    Branch::capture(item, &mut out)
                })?,
            });
        }
        let mut patterns = Vec::new();
        for (id, _) in module.nodes.body_pattern_sites(self.owner) {
            self.cancel.check().ok()?;
            if patterns.len() == MAX_ROWS {
                return None;
            }
            let local = match module.pattern(id).kind {
                PatternKind::Name { local } => facts.locals.get(local.index()),
                _ => None,
            };
            patterns.push(Pattern {
                ty: project(facts.pattern_types.get(id.index()), |ty| out.ty(ty))?,
                local: project(local, |ty| out.ty(ty))?,
                variant: project(facts.pattern_variants.get(&id.relative()), |id| {
                    out.name(id)
                })?,
                slots: project(facts.pattern_slots.get(&id.relative()), |slots| {
                    if slots.len() > MAX_ARGUMENTS {
                        return None;
                    }
                    Some(Slots(
                        slots
                            .iter()
                            .map(|slot| (*slot).try_into().ok())
                            .collect::<Option<_>>()?,
                    ))
                })?,
            });
        }
        let mut places = Vec::new();
        for (id, _) in module.nodes.body_place_sites(self.owner) {
            self.cancel.check().ok()?;
            if places.len() == MAX_ROWS {
                return None;
            }
            places.push(Place {
                ty: project(facts.places.get(id.index()), |ty| out.ty(ty))?,
                field: project(facts.place_fields.get(&id.relative()), |id| out.name(id))?,
            });
        }
        let mut references = Vec::new();
        for (id, _) in module.nodes.body_type_ref_sites(self.owner) {
            self.cancel.check().ok()?;
            if references.len() == MAX_ROWS {
                return None;
            }
            references.push(project(facts.type_refs.get(id.index()), |item| {
                let target = project(item.target.as_ref(), |target| match target {
                    ResolvedTypeTarget::Source(id) => out.name(id),
                    _ => None,
                })?;
                Some((out.ty(&item.ty)?, target))
            })?);
        }
        Some(Record {
            dictionary: out.finish()?,
            owner,
            expressions,
            patterns,
            places,
            references,
        })
    }

    fn check_bindings(
        &self,
        facts: &BodyCheckResult,
        names: &ResolvedNames,
        declarations: &Declarations,
    ) -> Option<()> {
        if declarations.definition(ResolvedName::Function(self.function.id))? != &self.id {
            return None;
        }
        let module = &self.lowered.module;
        for (expr, _) in module.nodes.body_expression_sites(self.owner) {
            self.cancel.check().ok()?;
            match module.expr(expr).kind {
                ExprKind::Call { callee, .. }
                    if !facts.enum_constructors.contains_key(&expr.relative()) =>
                {
                    let call = facts.calls.get(&expr.relative())?.selected()?;
                    if let ExprKind::Field { receiver, name } = module.expr(callee).kind {
                        let method = match &call.target {
                            CallTarget::Function(id) | CallTarget::SourceFunction(id) => id,
                            CallTarget::TraitMethod { method, .. } => method,
                            _ => return None,
                        };
                        if call.receiver != Some(receiver.relative()) || method.name() != Some(name)
                        {
                            return None;
                        }
                        continue;
                    }
                    match (&call.target, names.expr_resolution(callee)?) {
                        (CallTarget::Function(id), ResolvedName::Function(slot))
                            if declarations.definition(ResolvedName::Function(slot))? == id => {}
                        (CallTarget::SourceFunction(id), ResolvedName::Definition(imported))
                            if *id == imported => {}
                        _ => return None,
                    }
                }
                ExprKind::Name { .. }
                    if facts.exprs.get(expr.index()).is_some()
                        && !facts.enum_constructors.contains_key(&expr.relative()) =>
                {
                    match names.expr_resolution(expr)? {
                        ResolvedName::Local(local)
                            if facts.locals.get(local.index())?
                                == facts.exprs.get(expr.index())? => {}
                        ResolvedName::Param(_)
                        | ResolvedName::Static(_)
                        | ResolvedName::Const(_) => {}
                        ResolvedName::Definition(id)
                            if matches!(
                                id.kind()?,
                                DefinitionKind::Static | DefinitionKind::Const
                            ) => {}
                        _ => return None,
                    }
                }
                _ => {}
            }
        }
        Some(())
    }

    fn bind(&self, record: &Record, aggregates: &CatalogView<'_>) -> Option<BodyCheckResult> {
        let input = record.dictionary.bind(self, aggregates)?;
        if input.name(record.owner)? != self.id {
            return None;
        }
        let module = &self.lowered.module;
        let body_span = module.block_span(module.function_body(self.function.id)?);
        let text = self.lowered.source.text();
        if text.get(body_span.start..body_span.end)?.len() > MAX_BYTES {
            return None;
        }
        let mut sites = Vec::with_capacity(record.expressions.len());
        for (id, span) in module.nodes.body_expression_sites(self.owner) {
            self.cancel.check().ok()?;
            if sites.len() >= record.expressions.len()
                || id.index() != sites.len()
                || span.start < body_span.start
                || span.end > body_span.end
                || text.get(span.start..span.end)?.is_empty()
            {
                return None;
            }
            sites.push(id);
        }
        if sites.len() != record.expressions.len() {
            return None;
        }
        let mut facts = BodyCheckResult {
            valid: true,
            ..BodyCheckResult::default()
        };
        for (&id, row) in sites.iter().zip(&record.expressions) {
            self.cancel.check().ok()?;
            let slot = id.relative();
            if let Some(ty) = row.ty {
                facts.exprs.insert(id.index(), input.ty(ty)?);
            }
            if let ExprKind::Literal(literal) = module.expr(id).kind {
                let TyKind::Builtin(kind) = facts.exprs.get(id.index())?.kind() else {
                    return None;
                };
                let value = ScalarValue::parse_expected(literal, Some(*kind), false).ok()?;
                if value.ty() != Ty::builtin(*kind) {
                    return None;
                }
                facts.scalars.insert(slot, value);
            }
            if let Some(call) = &row.call {
                facts
                    .calls
                    .insert(slot, CallFact::Selected(call.bind(&input, &sites)?));
            }
            if let Some(ty) = row.protocol_receiver {
                facts.protocol_receivers.insert(slot, input.ty(ty)?);
            }
            if let Some(name) = row.field {
                facts.expr_fields.insert(slot, input.name(name)?);
            }
            if let Some((owner, variant)) = row.variant {
                facts.enum_constructors.insert(
                    slot,
                    EnumConstructor::Resolved(ResolvedEnumConstructor {
                        enumeration: input.name(owner)?,
                        variant: Some(input.name(variant)?),
                        field_slots: None,
                    }),
                );
            }
            if let Some(branch) = &row.branch {
                facts.propagations.insert(slot, branch.bind(&input)?);
            }
        }
        self.bind_patterns(record, &input, &mut facts)?;
        let mut places = record.places.iter();
        for (id, _) in module.nodes.body_place_sites(self.owner) {
            self.cancel.check().ok()?;
            let row = places.next()?;
            if let Some(ty) = row.ty {
                facts.places.insert(id.index(), input.ty(ty)?);
            }
            if let Some(name) = row.field {
                facts.place_fields.insert(id.relative(), input.name(name)?);
            }
        }
        let mut references = record.references.iter();
        for (id, _) in module.nodes.body_type_ref_sites(self.owner) {
            self.cancel.check().ok()?;
            if let Some((ty, target)) = references.next()? {
                facts.type_refs.insert(
                    id.index(),
                    ResolvedTypeRef {
                        ty: input.ty(*ty)?,
                        target: project(*target, |id| {
                            input.name(id).map(ResolvedTypeTarget::Source)
                        })?,
                    },
                );
            }
        }
        (places.next().is_none() && references.next().is_none()).then_some(facts)
    }

    fn bind_patterns(
        &self,
        record: &Record,
        input: &Decoder,
        facts: &mut BodyCheckResult,
    ) -> Option<()> {
        let module = &self.lowered.module;
        let mut rows = record.patterns.iter();
        for (id, _) in module.nodes.body_pattern_sites(self.owner) {
            self.cancel.check().ok()?;
            let row = rows.next()?;
            let pattern = module.pattern(id);
            if let Some(ty) = row.ty {
                let ty = input.ty(ty)?;
                if let PatternKind::Literal(literal) = pattern.kind {
                    let TyKind::Builtin(kind) = ty.kind() else {
                        return None;
                    };
                    let value =
                        ScalarValue::parse_expected(&literal.value, Some(*kind), literal.negative)
                            .ok()?;
                    facts.pattern_scalars.insert(id.relative(), value);
                }
                facts.pattern_types.insert(id.index(), ty);
            }
            if let Some(ty) = row.local {
                let PatternKind::Name { local } = pattern.kind else {
                    return None;
                };
                facts.locals.insert(local.index(), input.ty(ty)?);
            }
            if let Some(name) = row.variant {
                facts
                    .pattern_variants
                    .insert(id.relative(), input.name(name)?);
            }
            if let Some(Slots(slots)) = &row.slots {
                facts.pattern_slots.insert(
                    id.relative(),
                    slots.iter().map(|slot| *slot as usize).collect(),
                );
            }
        }
        rows.next().is_none().then_some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{analyze_with_foundation, analyze_with_standard};
    use kagari_source::source::SourceFile;

    const PRINT: &str = include_str!("../../../tests/fixtures/typeck/user-print.kgr");

    #[test]
    fn retains_installed_addition_and_formatting_protocols() {
        let source = PRINT.replace("print(4)", r#"val n = print(4) + 1; val text = "n={n}"; n"#);
        let module = analyze_with_standard(&SourceFile::new("unit.kgr", source))
            .unwrap()
            .into_checked()
            .unwrap();
        let owner = BodyOwner::Function(module.lowered.module.headers.functions[1].id);
        let facts = module.typed.body(owner).unwrap();
        assert_eq!(
            facts
                .calls
                .values()
                .filter_map(CallFact::selected)
                .filter(|call| matches!(call.target, CallTarget::TraitMethod { .. }))
                .count(),
            2
        );
        let cancel = CancellationToken::default();
        let bytes = encode(
            facts,
            &module.lowered,
            owner,
            &module.aggregates.scope(&cancel).unwrap(),
            &cancel,
        )
        .unwrap()
        .unwrap();
        let rebound = decode(
            &bytes,
            &module.lowered,
            owner,
            &module.names,
            &module.declarations,
            &module.aggregates.scope(&cancel).unwrap(),
            &cancel,
        )
        .unwrap();
        assert_eq!(rebound.as_ref(), Some(facts));
    }

    #[test]
    fn rebinds_branch_place_and_method_facts_after_an_origin_shift() {
        let source = include_str!("../../../tests/fixtures/typeck/body-record.kgr");
        let analyze = |text: &str| {
            analyze_with_foundation(&SourceFile::new("unit.kgr", text))
                .unwrap()
                .into_checked()
                .unwrap()
        };
        let before = analyze(source);
        let shifted = analyze(&format!("// shifted\n\n{source}"));
        let owner = BodyOwner::Function(before.lowered.module.headers.functions.last().unwrap().id);
        let facts = before.typed.body(owner).unwrap();
        assert_eq!(facts.propagations.len(), 1);
        assert_eq!(facts.pattern_variants.len(), 2);
        assert!(facts.pattern_slots.values().any(Vec::is_empty));
        assert_eq!(facts.place_fields.len(), 1);
        assert!(
            facts
                .calls
                .values()
                .filter_map(CallFact::selected)
                .any(|call| {
                    matches!(&call.target, CallTarget::Function(id) if id.name() == Some("deposit"))
                })
        );
        let cancel = CancellationToken::default();
        let bytes = encode(
            facts,
            &before.lowered,
            owner,
            &before.aggregates.scope(&cancel).unwrap(),
            &cancel,
        )
        .unwrap()
        .unwrap();
        let moved =
            BodyOwner::Function(shifted.lowered.module.headers.functions.last().unwrap().id);
        let actual = decode(
            &bytes,
            &shifted.lowered,
            moved,
            &shifted.names,
            &shifted.declarations,
            &shifted.aggregates.scope(&cancel).unwrap(),
            &cancel,
        )
        .unwrap()
        .unwrap();
        assert_eq!(&actual, shifted.typed.body(moved).unwrap());
    }

    #[test]
    fn rebinds_complete_facts_and_rejects_a_different_same_shape_target() {
        let source = PRINT
            .replace("print(value: i32) -> i32", "print<T>(value: T) -> T")
            .replace("print(4)", "val n = print(4); n + 1");
        let analyze = |text| {
            analyze_with_foundation(&SourceFile::new("unit.kgr", text))
                .unwrap()
                .into_checked()
                .unwrap()
        };
        let before = analyze(source.clone());
        // Shift both owners and their spans, retaining an equally applicable
        // target so a check for mere membership would pass.
        let mut shifted = source;
        shifted.insert_str(0, "fn other<T>(value: T) -> T { value }\n");
        let after = analyze(shifted);
        let cancel = CancellationToken::default();
        let original = before.aggregates.scope(&cancel).unwrap();
        let current = after.aggregates.scope(&cancel).unwrap();
        for (index, function) in before.lowered.module.headers.functions.iter().enumerate() {
            let owner = BodyOwner::Function(function.id);
            let facts = before.typed.body(owner).unwrap();
            let bytes = encode(facts, &before.lowered, owner, &original, &cancel)
                .unwrap()
                .unwrap();
            let shifted = BodyOwner::Function(after.lowered.module.headers.functions[index + 1].id);
            let read = |bytes: &[u8]| {
                decode(
                    bytes,
                    &after.lowered,
                    shifted,
                    &after.names,
                    &after.declarations,
                    &current,
                    &cancel,
                )
            };
            assert_ne!(owner, shifted);
            assert_eq!(read(&bytes).unwrap().as_ref(), after.typed.body(shifted));
            assert!(read(&bytes[1..]).unwrap().is_none());
            if function.name == "main" {
                let mut incomplete = facts.clone();
                incomplete.scalars.clear();
                assert!(
                    encode(&incomplete, &before.lowered, owner, &original, &cancel)
                        .unwrap()
                        .is_none()
                );
                let mut wrong = facts.clone();
                let other = after.lowered.module.headers.functions[0].id;
                let target = after
                    .declarations
                    .definition(ResolvedName::Function(other))
                    .unwrap();
                let slot = *wrong
                    .calls
                    .iter()
                    .find(|(_, fact)| {
                        matches!(
                            fact.selected().map(|call| &call.target),
                            Some(CallTarget::Function(_))
                        )
                    })
                    .unwrap()
                    .0;
                let CallFact::Selected(selected) = wrong.calls.get_mut(&slot).unwrap() else {
                    unreachable!()
                };
                selected.target = CallTarget::Function(target.clone());
                let signature = selected.signature.clone().unwrap();
                let redirected = encode(&wrong, &before.lowered, owner, &original, &cancel)
                    .unwrap()
                    .unwrap();
                assert!(read(&redirected).unwrap().is_none());
                wrong.calls.insert(
                    slot,
                    CallFact::Template {
                        method: target.clone(),
                        signature,
                    },
                );
                assert!(
                    encode(&wrong, &before.lowered, owner, &original, &cancel)
                        .unwrap()
                        .is_none()
                );
                cancel.cancel();
                assert!(matches!(read(&bytes), Err(Cancelled)));
            }
        }
    }
}
