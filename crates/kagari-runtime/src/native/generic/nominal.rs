//! Prepare only the nominal layouts explicitly admitted by a scoped adapter.

use std::{
    any::TypeId,
    collections::{HashMap, HashSet},
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::SlotBank;
use kagari_types::{
    ty::{Ty, TyKind},
    visibility::Visibility,
};

use crate::{
    code::aggregate::{AggregateContracts, field_position},
    native::binding::{NativeLinkFault, storage::ManagedStorage},
};

use super::{GenericAdapter, GenericParam, GenericResult, PreparedValue, poll};

pub(crate) type Nominals = HashMap<TypeId, Aggregate>;

#[derive(Debug)]
pub(crate) struct Aggregate {
    pub(crate) owner: PreparedValue,
    pub(crate) shape: Shape,
}

#[derive(Debug)]
pub(crate) enum Shape {
    Enum(Vec<Variant>),
    Struct(Vec<(String, PreparedValue)>),
}

#[derive(Debug)]
pub(crate) struct Variant {
    pub(crate) name: String,
    pub(crate) reports_failure: bool,
    pub(crate) fields: Vec<Field>,
}

#[derive(Debug)]
pub(crate) struct Field {
    pub(crate) value: PreparedValue,
    pub(crate) bank: SlotBank,
    pub(crate) offset: usize,
}

impl GenericAdapter {
    /// An opaque type parameter never grants structural access. Start at
    /// explicit nominal carriers, including exact callback arguments/results.
    pub(super) fn nominals(
        &self,
        params: &[Ty],
        result: &Ty,
        storage: &mut ManagedStorage,
        layouts: &AggregateContracts,
        cancel: &CancellationToken,
    ) -> Result<Nominals, NativeLinkFault> {
        let mut pending = Vec::new();
        for (param, actual) in self.params.iter().zip(params) {
            collect_roots(*param, actual, &mut pending);
        }
        if let GenericResult::Value(schema) | GenericResult::Option(schema) = self.result {
            collect_roots(schema, result, &mut pending);
        }
        // Rust identities select prepared plans only inside this linked call.
        // Every edge still requires an exact script type and an admitted layout.
        let mut nested = HashMap::new();
        for schema in self.nested {
            poll(cancel)?;
            let GenericParam::Exact { ty, carrier } = *schema else {
                return Err(NativeLinkFault::Mismatch);
            };
            let ty = ty();
            if !matches!(ty.kind(), TyKind::Enum(_) | TyKind::Struct(_))
                || pending.iter().any(|(root, _)| *root == carrier)
                || nested.insert(ty, carrier).is_some()
            {
                return Err(NativeLinkFault::Mismatch);
            }
        }
        let mut plans = HashMap::new();
        let mut seen = HashSet::new();
        let mut carriers = Vec::new();
        while let Some((carrier, ty)) = pending.pop() {
            poll(cancel)?;
            if plans.contains_key(&carrier) {
                continue;
            }
            let mut field = |ty| {
                poll(cancel)?;
                carriers.push(ty);
                storage.prepare_carriers(&mut carriers, &mut seen, cancel)?;
                if let Some(child) = nested.remove(ty) {
                    pending.push((child, ty.clone()));
                }
                PreparedValue::prepare(ty, storage).ok_or(NativeLinkFault::Mismatch)
            };
            let shape = match ty.kind() {
                TyKind::Enum(_) => {
                    let mut variants = Vec::new();
                    for variant in layouts.variants(&ty)? {
                        poll(cancel)?;
                        let mut counts = [0; 2];
                        let mut fields = Vec::new();
                        for ty in &variant.payload {
                            let (bank, offset) = field_position(&mut counts, ty);
                            fields.push(Field {
                                value: field(ty)?,
                                bank,
                                offset,
                            });
                        }
                        let name = variant
                            .declaration
                            .name()
                            .ok_or(NativeLinkFault::Mismatch)?;
                        variants.push(Variant {
                            name: name.to_owned(),
                            reports_failure: variant.reports_failure,
                            fields,
                        });
                    }
                    Shape::Enum(variants)
                }
                TyKind::Struct(nominal) => {
                    let fields = layouts
                        .struct_fields(nominal)
                        .ok_or(NativeLinkFault::Mismatch)?;
                    // A private field makes the entire record opaque.
                    if fields.iter().any(|f| f.visibility != Visibility::Public) {
                        continue;
                    }
                    let mut members = Vec::new();
                    for f in fields {
                        members.push((f.name.clone(), field(&f.ty)?));
                    }
                    Shape::Struct(members)
                }
                _ => continue,
            };
            let owner = PreparedValue::prepare(&ty, storage).ok_or(NativeLinkFault::Mismatch)?;
            plans.insert(carrier, Aggregate { owner, shape });
        }
        if !nested.is_empty() || !self.nested.iter().all(|schema| {
            matches!(schema, GenericParam::Exact { carrier, .. } if plans.contains_key(carrier))
        }) {
            return Err(NativeLinkFault::Mismatch);
        }
        Ok(plans)
    }
}

// Use the authenticated import, never a second evaluation of the Rust type provider.
fn collect_roots(schema: GenericParam, actual: &Ty, pending: &mut Vec<(TypeId, Ty)>) {
    match (schema, actual.kind()) {
        (GenericParam::Exact { carrier, .. }, TyKind::Struct(_) | TyKind::Enum(_)) => {
            pending.push((carrier, actual.clone()));
        }
        (
            GenericParam::Function { params, result },
            TyKind::Function {
                params: args,
                result: output,
            },
        ) => {
            for (param, arg) in params.iter().zip(args) {
                collect_roots(*param, arg, pending);
            }
            collect_roots(*result, output, pending);
        }
        _ => {}
    }
}
