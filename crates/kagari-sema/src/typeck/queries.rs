//! Borrowed semantic inputs, separate from caller-owned selection and checking state.

use self::fingerprint::Budget;
use crate::{
    aggregates::{
        EnumSignature, FieldSignature, InherentConstSignature, InherentMethodSignature,
        NativeTypeSignature, StructSignature, VariantSignature,
        candidates::{TypeHead, type_head},
        traits::{MethodSignature, TraitSignature},
    },
    db::semantic_cache::Fingerprint,
    resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
    typeck::{TypeIndexes, scalar::ScalarValue},
    typed_imports::{functions::SourceFunction, statics::ImportedStatic},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    decode_limits::bounded_vec,
    identity::{
        definition::DefinitionId,
        wire::{PortableDefinitionError, PortableDefinitionRef, PortableDefinitionTable},
    },
    observe,
};
use kagari_hir::{
    collections::HashSet,
    hir::ids::{ConstId, FunctionId, StaticId},
};
use kagari_types::ty::Ty;
use postcard::experimental::serialized_size;
use serde::{Deserialize, Deserializer, Serialize};
use std::cell::RefCell;

mod fingerprint;
#[cfg(test)]
mod tests;

/// Read contracts from a prepared module view without searching or choosing an implementation.
/// The catalog already scopes reachability; callers own lexical imports, visibility checks,
/// substitution, bounds, search budgets and cancellation.
pub(super) trait SemaQueries<'a>: Copy {
    fn fn_signature(self, id: &DefinitionId) -> Option<&'a TypedFunction>;

    fn const_value(self, id: &DefinitionId) -> Option<&'a ScalarValue>;

    fn struct_signature(self, id: &DefinitionId) -> Option<&'a StructSignature>;

    fn enum_signature(self, id: &DefinitionId) -> Option<&'a EnumSignature>;

    fn trait_signature(self, id: &DefinitionId) -> Option<&'a TraitSignature>;

    fn inherent_methods(
        self,
        receiver: &Ty,
        cancel: &'a CancellationToken,
    ) -> impl Iterator<Item = Result<&'a InherentMethodSignature, Cancelled>>;

    fn inherent_consts(
        self,
        receiver: &Ty,
        cancel: &'a CancellationToken,
    ) -> impl Iterator<Item = Result<(&'a DefinitionId, &'a InherentConstSignature), Cancelled>>;
}

#[derive(Clone, Copy)]
pub(super) struct BorrowedSema<'a> {
    pub(super) inputs: TypeIndexes<'a>,
    pub(super) recorder: Option<&'a Recorder>,
}

impl<'a> BorrowedSema<'a> {
    fn observe(self, kind: Kind, id: &DefinitionId) {
        if let Some(recorder) = self.recorder {
            recorder.record(Query::Definition(kind, id.clone()), self.inputs);
        }
    }

    fn observe_local(self, kind: Kind, name: ResolvedName) {
        if let Some(recorder) = self.recorder {
            match self.inputs.declarations.definition(name) {
                Some(id) => self.observe(kind, id),
                None => recorder.discard(),
            }
        }
    }

    pub(super) fn local_function(self, slot: FunctionId) -> Option<&'a TypedFunction> {
        self.observe_local(Kind::Function, ResolvedName::Function(slot));
        self.inputs.signatures.function(slot)
    }

    pub(super) fn local_constant(self, slot: ConstId) -> Option<&'a ScalarValue> {
        self.observe_local(Kind::Constant, ResolvedName::Const(slot));
        self.inputs.const_values?.get(&slot)
    }

    pub(super) fn constant_type(self, slot: ConstId) -> Option<&'a Ty> {
        self.observe_local(Kind::ConstantType, ResolvedName::Const(slot));
        self.inputs.top_level_index.consts.get(&slot)
    }

    pub(super) fn static_type(self, slot: StaticId) -> Option<&'a Ty> {
        self.observe_local(Kind::StaticType, ResolvedName::Static(slot));
        self.inputs.signatures.static_type(slot)
    }

    pub(super) fn imported_constant(self, id: &DefinitionId) -> Option<&'a ScalarValue> {
        self.observe(Kind::ImportedConstant, id);
        self.inputs
            .top_level_index
            .imported_constants
            .get(id)
            .map(|item| &item.value)
    }

    pub(super) fn imported_static(self, id: &DefinitionId) -> Option<&'a ImportedStatic> {
        self.observe(Kind::ImportedStatic, id);
        self.inputs.top_level_index.imported_statics.get(id)
    }

    pub(super) fn source_function(self, id: &DefinitionId) -> Option<SourceFunction<'a>> {
        self.observe(Kind::ImportedFunction, id);
        self.inputs
            .imported_functions
            .target(id)
            .map(SourceFunction::from)
            .or_else(|| self.inherent_method_by_id(id).map(SourceFunction::from))
    }

    pub(super) fn inherent_method_by_id(
        self,
        id: &DefinitionId,
    ) -> Option<&'a InherentMethodSignature> {
        self.observe(Kind::InherentMethod, id);
        self.inputs.aggregates.inherent_method_by_id(id)
    }

    pub(super) fn native_type(self, id: &DefinitionId) -> Option<&'a NativeTypeSignature> {
        self.observe(Kind::NativeType, id);
        self.inputs.aggregates.native_type(id)
    }

    pub(super) fn field(self, id: &DefinitionId) -> Option<&'a FieldSignature> {
        self.observe(Kind::Field, id);
        self.inputs.aggregates.field(id)
    }

    pub(super) fn variant(self, id: &DefinitionId) -> Option<&'a VariantSignature> {
        self.observe(Kind::Variant, id);
        self.inputs.aggregates.variant(id)
    }

    pub(super) fn trait_method(self, id: &DefinitionId) -> Option<&'a MethodSignature> {
        self.observe(Kind::TraitMethod, id);
        self.inputs.aggregates.trait_method(id)
    }
}

impl<'a> SemaQueries<'a> for BorrowedSema<'a> {
    fn fn_signature(self, id: &DefinitionId) -> Option<&'a TypedFunction> {
        self.observe(Kind::Function, id);
        if let Some(ResolvedName::Function(slot)) = self.inputs.declarations.definition_target(id) {
            return self.inputs.signatures.function(slot);
        }
        self.source_function(id).map(|item| item.signature)
    }

    fn const_value(self, id: &DefinitionId) -> Option<&'a ScalarValue> {
        self.observe(Kind::Constant, id);
        if let Some(ResolvedName::Const(slot)) = self.inputs.declarations.definition_target(id) {
            return self.inputs.const_values?.get(&slot);
        }
        self.imported_constant(id)
    }

    fn struct_signature(self, id: &DefinitionId) -> Option<&'a StructSignature> {
        self.observe(Kind::Structure, id);
        self.inputs.aggregates.structure(id)
    }

    fn enum_signature(self, id: &DefinitionId) -> Option<&'a EnumSignature> {
        self.observe(Kind::Enumeration, id);
        self.inputs.aggregates.enumeration(id)
    }

    fn trait_signature(self, id: &DefinitionId) -> Option<&'a TraitSignature> {
        self.observe(Kind::Trait, id);
        self.inputs.aggregates.trait_(id)
    }

    /// Receiver buckets preserve open/recovery heads; selection is still checked by the caller.
    fn inherent_methods(
        self,
        receiver: &Ty,
        cancel: &'a CancellationToken,
    ) -> impl Iterator<Item = Result<&'a InherentMethodSignature, Cancelled>> {
        if let Some(recorder) = self.recorder {
            recorder.record(Query::Methods(type_head(receiver)), self.inputs);
        }
        self.inputs
            .aggregates
            .inherent_methods_for(receiver, cancel)
    }

    /// Includes hidden candidates so the checker can distinguish missing from inaccessible.
    /// No visibility or bound proof is inferred from occurrence in this iterator.
    fn inherent_consts(
        self,
        receiver: &Ty,
        cancel: &'a CancellationToken,
    ) -> impl Iterator<Item = Result<(&'a DefinitionId, &'a InherentConstSignature), Cancelled>>
    {
        if let Some(recorder) = self.recorder {
            recorder.record(Query::Constants(type_head(receiver)), self.inputs);
        }
        self.inputs.aggregates.inherent_consts_for(receiver, cancel)
    }
}

// These records supplement the workspace and constant keys. In particular,
// protocol selection, name resolution and trait solver proofs still rely on
// those conservative inputs. Neither source addresses nor local slots survive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Kind {
    Function,
    ImportedFunction,
    InherentMethod,
    Constant,
    ImportedConstant,
    ConstantType,
    StaticType,
    ImportedStatic,
    Structure,
    NativeType,
    Field,
    Enumeration,
    Variant,
    Trait,
    TraitMethod,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Query<Name> {
    Definition(Kind, Name),
    Methods(Option<TypeHead<Name>>),
    Constants(Option<TypeHead<Name>>),
}

impl<Name> Query<Name> {
    fn owner(&self) -> Option<&Name> {
        match self {
            Self::Definition(_, id)
            | Self::Methods(Some(TypeHead::Nominal(id)))
            | Self::Constants(Some(TypeHead::Nominal(id))) => Some(id),
            _ => None,
        }
    }

    fn map<T>(&self, resolve: impl Fn(&Name) -> Option<T>) -> Option<Query<T>> {
        let head = |head: &Option<TypeHead<Name>>| {
            Some(match head {
                None => None,
                Some(TypeHead::Nominal(id)) => Some(TypeHead::Nominal(resolve(id)?)),
                Some(TypeHead::Builtin(ty)) => Some(TypeHead::Builtin(*ty)),
                Some(TypeHead::Array) => Some(TypeHead::Array),
                Some(TypeHead::Tuple(n)) => Some(TypeHead::Tuple(*n)),
                Some(TypeHead::Function(n)) => Some(TypeHead::Function(*n)),
                Some(TypeHead::Range(range)) => Some(TypeHead::Range(*range)),
            })
        };
        Some(match self {
            Self::Definition(kind, id) => Query::Definition(*kind, resolve(id)?),
            Self::Methods(key) => Query::Methods(head(key)?),
            Self::Constants(key) => Query::Constants(head(key)?),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Answer {
    Absent,
    Present(Fingerprint),
}

const MAX_READS: usize = 4096;
const MAX_NAME_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
struct Recording {
    seen: HashSet<Query<DefinitionId>>,
    reads: Vec<(Query<DefinitionId>, Answer)>,
    budget: Budget,
}

/// One immutable body environment. Repeated reads of the same query, including
/// speculative direct checks, retain their first position in the dependency order.
pub(crate) struct Recorder(RefCell<Option<Recording>>);

impl Default for Recorder {
    fn default() -> Self {
        Self(RefCell::new(Some(Recording::default())))
    }
}

impl Recorder {
    fn discard(&self) {
        self.0.replace(None);
    }

    fn record(&self, query: Query<DefinitionId>, inputs: TypeIndexes<'_>) {
        let mut state = self.0.borrow_mut();
        let Some(recording) = state.as_mut() else {
            return;
        };
        if !recording.seen.insert(query.clone()) {
            return;
        }
        if recording.reads.len() < MAX_READS
            && let Some(answer) = recording.budget.answer(&query, inputs)
        {
            recording.reads.push((query, answer));
        } else {
            *state = None;
        }
    }

    pub(crate) fn finish(self) -> Option<Reads> {
        let recording = self.0.into_inner()?;
        let owners = recording
            .reads
            .iter()
            .filter_map(|(query, _)| query.owner());
        let definitions = PortableDefinitionTable::encode(owners).ok()?;
        let entries = recording
            .reads
            .iter()
            .map(|(query, answer)| Some((query.map(|id| definitions.reference(id).ok())?, *answer)))
            .collect::<Option<_>>()?;
        Some(Reads {
            definitions: definitions.table,
            entries,
        })
    }
}

type Entry = (Query<PortableDefinitionRef>, Answer);

fn entries<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Entry>, D::Error> {
    bounded_vec(deserializer, MAX_READS, "body query read")
}

/// Only reusable alongside an exact body, enclosing context and workspace key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Reads {
    definitions: PortableDefinitionTable,
    #[serde(deserialize_with = "entries")]
    entries: Vec<Entry>,
}

impl Reads {
    pub(crate) fn validate(&self, inputs: TypeIndexes<'_>) -> Result<bool, Cancelled> {
        inputs.cancel.check()?;
        let _stage = observe::span("sema.validate_reads");
        let Ok(bytes) = serialized_size(&self.definitions) else {
            return Ok(false);
        };
        if bytes > MAX_NAME_BYTES {
            return Ok(false);
        }
        let definitions = match self.definitions.decode(inputs.cancel) {
            Ok(definitions) => definitions,
            Err(PortableDefinitionError::Cancelled) => return Err(Cancelled),
            Err(_) => return Ok(false),
        };
        let mut budget = Budget::default();
        for (query, expected) in &self.entries {
            inputs.cancel.check()?;
            let Some(query) = query.map(|id| definitions.resolve(*id).ok()) else {
                return Ok(false);
            };
            observe::count("sema.read_probes", 1);
            let answer = budget.answer(&query, inputs);
            inputs.cancel.check()?;
            if answer != Some(*expected) {
                observe::count("sema.read_mismatches", 1);
                return Ok(false);
            }
        }
        Ok(true)
    }
}
