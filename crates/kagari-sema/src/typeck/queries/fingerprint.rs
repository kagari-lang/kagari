//! Hash prepared query answers, never source sites, lowering slots or the
//! process-local Hash implementations on Ty and DefinitionId.

use super::{Answer, BorrowedSema, Kind, Query, SemaQueries};
use crate::{
    aggregates::{
        FieldSignature, InherentMethodSignature, VariantSignature,
        traits::{MethodSignature, TraitSignature},
    },
    db::semantic_cache::SemanticHash,
    resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
    typeck::{GenericBounds, TypeIndexes, scalar::ScalarValue},
    types::NamedGenericParam,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::ty::{NominalTy, Ty, TyKind};

/// This bounds additional cache work for an entire body, including expansion
/// of shared type nodes. Declining reuse never changes type-checking limits.
#[derive(Default)]
pub(super) struct Budget(usize);

impl Budget {
    pub(super) fn used(&self) -> usize {
        self.0
    }

    pub(super) fn charge(&mut self, nodes: usize) -> Option<()> {
        self.0 = self.0.checked_add(nodes)?;
        (self.0 <= 16_384).then_some(())
    }

    pub(super) fn answer(
        &mut self,
        query: &Query<DefinitionId>,
        inputs: TypeIndexes<'_>,
    ) -> Option<Answer> {
        let mut result = Digest {
            hash: SemanticHash::new("kagari sema query answer v1"),
            budget: self,
            cancel: inputs.cancel,
            depth: 0,
        };
        let catalog = inputs.aggregates;
        match query {
            Query::Definition(kind, id) => {
                let view = BorrowedSema {
                    inputs,
                    recorder: None,
                };
                if !result.named(view, *kind, id)? {
                    return Some(Answer::Absent);
                }
            }
            // Hash the full visible bucket, including hidden and wildcard
            // declarations, even if the caller stops after its first match.
            Query::Methods(head) => {
                for candidate in catalog.methods_for_head(head.clone(), inputs.cancel) {
                    result.inherent(candidate.ok()?)?;
                }
            }
            Query::Constants(head) => {
                for candidate in catalog.consts_for_head(head.clone(), inputs.cancel) {
                    let (id, item) = candidate.ok()?;
                    result.id(id)?;
                    result.hash.number(item.visibility as usize);
                    result.ty(&item.owner)?;
                    result.generics(&item.generic_params, &item.bounds)?;
                    result.ty(&item.ty)?;
                }
            }
        }
        Some(Answer::Present(result.hash.finish_digest()))
    }
}

struct Digest<'a> {
    hash: SemanticHash,
    budget: &'a mut Budget,
    cancel: &'a CancellationToken,
    depth: usize,
}

impl Digest<'_> {
    fn charge(&mut self) -> Option<()> {
        self.cancel.check().ok()?;
        self.budget.charge(1)
    }

    fn id(&mut self, id: &DefinitionId) -> Option<()> {
        self.charge()?;
        self.hash.definition(id);
        Some(())
    }

    // None means unsupported, Some(false) is a genuine negative lookup.
    fn named(&mut self, view: BorrowedSema<'_>, kind: Kind, id: &DefinitionId) -> Option<bool> {
        let inputs = view.inputs;
        match kind {
            Kind::Function => self.found(view.fn_signature(id), Self::function),
            Kind::ImportedFunction => self.found(
                inputs
                    .imported_functions
                    .target(id)
                    .map(|item| &item.signature),
                Self::function,
            ),
            Kind::InherentMethod => self.found(view.inherent_method_by_id(id), Self::inherent),
            Kind::Constant => self.found(view.const_value(id), Self::scalar),
            Kind::ImportedConstant => self.found(view.imported_constant(id), Self::scalar),
            Kind::ConstantType => {
                let Some(ResolvedName::Const(slot)) = inputs.declarations.definition_target(id)
                else {
                    return Some(false);
                };
                self.found(view.constant_type(slot), Self::ty)
            }
            Kind::StaticType => {
                let Some(ResolvedName::Static(slot)) = inputs.declarations.definition_target(id)
                else {
                    return Some(false);
                };
                self.found(view.static_type(slot), Self::ty)
            }
            Kind::ImportedStatic => self.found(
                inputs.top_level_index.imported_statics.get(id),
                |hash, item| {
                    hash.hash.number(item.writeability as usize);
                    hash.ty(&item.ty)
                },
            ),
            Kind::Structure => self.found(view.struct_signature(id), |hash, item| {
                hash.hash.number(item.is_value as usize);
                hash.generics(&item.generic_params, &item.bounds)?;
                hash.list(&item.fields, Self::field)
            }),
            Kind::NativeType => self.found(view.native_type(id), |hash, item| {
                hash.hash.number(item.is_host as usize);
                hash.generics(&item.generic_params, &item.bounds)?;
                hash.list(&item.fields, Self::field)
            }),
            Kind::Field => self.found(view.field(id), Self::field),
            Kind::Enumeration => self.found(view.enum_signature(id), |hash, item| {
                hash.generics(&item.generic_params, &item.bounds)?;
                hash.list(&item.variants, Self::variant)
            }),
            Kind::Variant => self.found(view.variant(id), Self::variant),
            Kind::Trait => self.found(view.trait_signature(id), Self::contract),
            Kind::TraitMethod => self.found(view.trait_method(id), Self::method),
        }
    }

    fn found<T>(
        &mut self,
        value: Option<&T>,
        visit: impl FnOnce(&mut Self, &T) -> Option<()>,
    ) -> Option<bool> {
        if let Some(value) = value {
            visit(self, value)?;
        }
        Some(value.is_some())
    }

    fn list<T>(&mut self, items: &[T], visit: impl Fn(&mut Self, &T) -> Option<()>) -> Option<()> {
        self.hash.number(items.len());
        for item in items {
            visit(self, item)?;
        }
        Some(())
    }

    fn scalar(&mut self, scalar: &ScalarValue) -> Option<()> {
        self.ty(&scalar.ty())?;
        match scalar {
            ScalarValue::Unit => {}
            ScalarValue::Bool(b) => self.hash.number(*b as usize),
            ScalarValue::Integer { value, .. } => self.hash.text(&value.to_string()),
            ScalarValue::F32(value) => self.hash.number(value.to_bits() as usize),
            ScalarValue::F64(value) => self.hash.text(&value.to_bits().to_string()),
            ScalarValue::Char(value) => self.hash.number(*value as usize),
            ScalarValue::String(value) => self.hash.text(value),
        }
        Some(())
    }

    fn inherent(&mut self, item: &InherentMethodSignature) -> Option<()> {
        self.id(&item.declaration)?;
        self.hash.number(item.visibility as usize);
        self.ty(&item.owner)?;
        self.function(&item.function)
    }

    fn function(&mut self, item: &TypedFunction) -> Option<()> {
        self.hash.number(item.implementation as usize);
        self.hash.text(&item.name);
        self.generics(&item.generic_params, &item.bounds)?;
        self.list(&item.params, |hash, param| {
            hash.hash.text(&param.name);
            hash.hash.number(param.writeability as usize);
            hash.ty(&param.ty)
        })?;
        self.ty(&item.return_type)
    }

    fn field(&mut self, field: &FieldSignature) -> Option<()> {
        self.id(&field.owner)?;
        self.id(&field.id)?;
        self.hash.number(field.slot);
        self.hash.text(&field.name);
        self.hash.number(field.visibility as usize);
        self.hash.number(field.writeability as usize);
        self.ty(&field.ty)
    }

    fn variant(&mut self, variant: &VariantSignature) -> Option<()> {
        self.id(&variant.owner)?;
        self.id(&variant.id)?;
        self.hash.number(variant.slot);
        self.hash.text(&variant.name);
        self.hash.number(variant.shape.labels().is_some() as usize);
        if let Some(labels) = variant.shape.labels() {
            self.list(labels, |hash, name| {
                hash.charge()?;
                hash.hash.text(name);
                Some(())
            })?;
        }
        self.list(&variant.payload, Self::ty)
    }

    fn method(&mut self, method: &MethodSignature) -> Option<()> {
        self.id(&method.id)?;
        self.id(&method.owner)?;
        self.hash.number(method.slot);
        self.hash
            .number(method.default.map_or(0, |kind| 1 + kind as usize));
        self.hash.text(&method.name);
        self.generics(&method.generic_params, &method.bounds)?;
        self.list(&method.params, |hash, param| {
            hash.hash.text(&param.name);
            hash.hash.number(param.writeability as usize);
            hash.ty(&param.ty)
        })?;
        self.ty(&method.return_type)
    }

    fn contract(&mut self, contract: &TraitSignature) -> Option<()> {
        self.generics(&contract.generic_params, &contract.bounds)?;
        self.list(&contract.supertraits, Self::nominal)?;
        self.list(&contract.methods, Self::method)?;
        self.hash.number(contract.associated_consts.len());
        for (id, item) in &contract.associated_consts {
            self.id(id)?;
            self.ty(&item.ty)?;
            self.hash.number(item.initializer.is_some() as usize);
            if let Some(value) = &item.initializer {
                self.id(value)?;
            }
        }
        self.hash.number(contract.associated_types.len());
        for (id, bounds) in &contract.associated_types {
            self.id(id)?;
            self.list(bounds, Self::nominal)?;
        }
        self.hash.number(contract.associated_type_parameters.len());
        for (id, binders) in &contract.associated_type_parameters {
            self.id(id)?;
            self.generics(&binders.parameters, &binders.bounds)?;
        }
        self.hash
            .number(contract.conversion_adapter.is_some() as usize);
        if let Some(adapter) = &contract.conversion_adapter {
            self.id(&adapter.method)?;
            self.id(&adapter.error)?;
            self.id(&adapter.result)?;
        }
        Some(())
    }

    fn generics(&mut self, params: &[NamedGenericParam], bounds: &GenericBounds) -> Option<()> {
        self.list(params, |hash, param| {
            hash.hash.text(&param.name);
            hash.id(param.owner.authored()?)?;
            hash.hash.number(param.position);
            Some(())
        })?;
        self.hash.number(bounds.len());
        if !bounds.is_empty() {
            // GenericBounds is a hash map. Sort independently encoded entries,
            // avoiding process-local hashes and recursive type comparisons.
            let mut digests = Vec::new();
            for (subject, requirements) in bounds {
                let mut entry = Digest {
                    hash: SemanticHash::new("kagari sema bound v1"),
                    budget: self.budget,
                    cancel: self.cancel,
                    depth: 0,
                };
                entry.ty(subject)?;
                entry.list(requirements, Digest::nominal)?;
                digests.push(entry.hash.finish_digest());
            }
            digests.sort_unstable();
            for digest in digests {
                self.hash.digest(&digest);
            }
        }
        Some(())
    }

    fn nominal(&mut self, nominal: &NominalTy) -> Option<()> {
        self.id(&nominal.declaration)?;
        self.list(&nominal.arguments, Self::ty)?;
        self.hash.number(nominal.associated_types.len());
        for (id, ty) in &nominal.associated_types {
            self.id(id)?;
            self.ty(ty)?;
        }
        Some(())
    }

    fn ty(&mut self, ty: &Ty) -> Option<()> {
        self.charge()?;
        if self.depth >= 48 {
            return None;
        }
        self.depth += 1;
        match ty.kind() {
            TyKind::Builtin(kind) => {
                self.hash.number(0);
                self.hash.number(*kind as usize);
            }
            TyKind::Host(item) => {
                self.hash.number(1);
                self.nominal(item)?;
            }
            TyKind::SelfType(id) => {
                self.hash.number(2);
                self.id(id)?;
            }
            TyKind::Parameter(param) => {
                self.hash.number(3);
                self.id(param.owner.authored()?)?;
                self.hash.number(param.position);
            }
            TyKind::Tuple(items) => {
                self.hash.number(4);
                self.list(items, Self::ty)?;
            }
            TyKind::Function { params, result } => {
                self.hash.number(5);
                self.list(params, Self::ty)?;
                self.ty(result)?;
            }
            TyKind::Range(item, kind) => {
                self.hash.number(6);
                self.hash.number(*kind as usize);
                self.ty(item)?;
            }
            TyKind::Array(item) => {
                self.hash.number(7);
                self.ty(item)?;
            }
            TyKind::Struct(item) => {
                self.hash.number(8);
                self.nominal(item)?;
            }
            TyKind::ValueStruct(item) => {
                self.hash.number(13);
                self.nominal(item)?;
            }
            TyKind::NativeObject(item) => {
                self.hash.number(9);
                self.nominal(item)?;
            }
            TyKind::Enum(item) => {
                self.hash.number(10);
                self.nominal(item)?;
            }
            TyKind::Trait(item) => {
                self.hash.number(11);
                self.nominal(item)?;
            }
            TyKind::Projection {
                receiver,
                interface,
                member,
                arguments,
            } => {
                self.hash.number(12);
                self.ty(receiver)?;
                self.nominal(interface)?;
                self.id(member)?;
                self.list(arguments, Self::ty)?;
            }
            TyKind::Unknown | TyKind::Error | TyKind::Infer(_) => return None,
        }
        self.depth -= 1;
        Some(())
    }
}
