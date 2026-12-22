//! Stable names and body-local type sharing. Aggregate payloads hold only
//! leaves, so a short or damaged record cannot expand a recursive type DAG.

use super::{Body, MAX_ARGUMENTS, MAX_ROWS, arguments, rows};
use crate::aggregates::CatalogView;
use kagari_base::identity::{
    DefinitionKind,
    definition::DefinitionId,
    wire::{PortableDefinitionRef, PortableDefinitionTable},
};
use kagari_hir::collections::HashMap;
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Name(u16);

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Type(u16);

#[derive(Serialize, Deserialize)]
enum Atom {
    Builtin(BuiltinType),
    Parameter(u32),
    Named(Name),
}

#[derive(Serialize, Deserialize)]
enum Shape {
    Leaf(Atom),
    Applied(Name, #[serde(deserialize_with = "arguments")] Vec<Atom>),
    Tuple(#[serde(deserialize_with = "arguments")] Vec<Atom>),
    Array(Atom),
}

#[derive(Serialize, Deserialize)]
pub(super) struct Dictionary {
    definitions: PortableDefinitionTable,
    // Stable HIR traversal assigns first-use ordinals before the portable
    // encoder puts ancestors and definitions in canonical order.
    #[serde(deserialize_with = "rows")]
    names: Vec<PortableDefinitionRef>,
    #[serde(deserialize_with = "rows")]
    types: Vec<Shape>,
}

#[derive(Default)]
pub(super) struct Encoder {
    names: HashMap<DefinitionId, Name>,
    types: HashMap<Ty, Type>,
    shapes: Vec<Shape>,
}

impl Encoder {
    pub(super) fn name(&mut self, id: &DefinitionId) -> Option<Name> {
        if let Some(index) = self.names.get(id) {
            return Some(*index);
        }
        if self.names.len() >= MAX_ROWS {
            return None;
        }
        let index = Name(self.names.len().try_into().ok()?);
        self.names.insert(id.clone(), index);
        Some(index)
    }

    fn atom(&mut self, ty: &Ty) -> Option<Atom> {
        match ty.kind() {
            TyKind::Builtin(kind) => Some(Atom::Builtin(*kind)),
            TyKind::Parameter(param) => Some(Atom::Parameter(param.position.try_into().ok()?)),
            TyKind::Struct(item)
            | TyKind::ValueStruct(item)
            | TyKind::Enum(item)
            | TyKind::NativeObject(item)
            | TyKind::Trait(item)
                if item.arguments.is_empty() && item.associated_types.is_empty() =>
            {
                Some(Atom::Named(self.name(&item.declaration)?))
            }
            _ => None,
        }
    }

    fn atoms(&mut self, types: &[Ty]) -> Option<Vec<Atom>> {
        if types.len() > MAX_ARGUMENTS {
            return None;
        }
        types.iter().map(|ty| self.atom(ty)).collect()
    }

    pub(super) fn ty(&mut self, ty: &Ty) -> Option<Type> {
        if let Some(index) = self.types.get(ty) {
            return Some(*index);
        }
        if self.shapes.len() >= MAX_ROWS {
            return None;
        }
        let shape = match ty.kind() {
            TyKind::Struct(item)
            | TyKind::ValueStruct(item)
            | TyKind::Enum(item)
            | TyKind::NativeObject(item)
            | TyKind::Trait(item)
                if !item.arguments.is_empty() && item.associated_types.is_empty() =>
            {
                Shape::Applied(self.name(&item.declaration)?, self.atoms(&item.arguments)?)
            }
            TyKind::Tuple(items) => Shape::Tuple(self.atoms(items)?),
            TyKind::Array(child) => Shape::Array(self.atom(child)?),
            _ => Shape::Leaf(self.atom(ty)?),
        };
        let index = Type(self.shapes.len().try_into().ok()?);
        self.shapes.push(shape);
        self.types.insert(ty.clone(), index);
        Some(index)
    }

    pub(super) fn types(&mut self, items: &[Ty]) -> Option<Vec<Type>> {
        if items.len() > MAX_ARGUMENTS {
            return None;
        }
        items.iter().map(|ty| self.ty(ty)).collect()
    }

    pub(super) fn finish(self) -> Option<Dictionary> {
        let ids = PortableDefinitionTable::encode(self.names.keys()).ok()?;
        let mut ordered: Vec<_> = self.names.into_iter().collect();
        ordered.sort_unstable_by_key(|(_, name)| name.0);
        let names = ordered
            .iter()
            .map(|(id, _)| ids.reference(id).ok())
            .collect::<Option<_>>()?;
        Some(Dictionary {
            definitions: ids.table,
            names,
            types: self.shapes,
        })
    }
}

pub(super) struct Decoder {
    names: Vec<DefinitionId>,
    types: Vec<Ty>,
}

impl Dictionary {
    pub(super) fn bind(&self, body: &Body<'_>, aggregates: &CatalogView<'_>) -> Option<Decoder> {
        let definitions = self.definitions.decode(body.cancel).ok()?;
        let names = self
            .names
            .iter()
            .map(|id| definitions.resolve(*id).ok())
            .collect::<Option<_>>()?;
        let mut decoder = Decoder {
            names,
            types: Vec::new(),
        };
        let bind = |atom: &Atom| match *atom {
            Atom::Builtin(kind) => Some(Ty::builtin(kind)),
            Atom::Parameter(ordinal) => {
                let position = ordinal as usize;
                body.function.generic_params.get(position)?;
                Some(Ty::parameter(GenericParam {
                    owner: (&body.id).into(),
                    position,
                }))
            }
            Atom::Named(name) => decoder.nominal(name, Vec::new(), aggregates),
        };
        let list = |atoms: &[Atom]| atoms.iter().map(bind).collect::<Option<Vec<_>>>();
        let mut types = Vec::with_capacity(self.types.len());
        for shape in &self.types {
            body.cancel.check().ok()?;
            types.push(match shape {
                Shape::Leaf(atom) => bind(atom)?,
                Shape::Applied(name, args) => decoder.nominal(*name, list(args)?, aggregates)?,
                Shape::Tuple(items) => Ty::tuple(list(items)?),
                Shape::Array(item) => Ty::array(Box::new(bind(item)?)),
            });
        }
        decoder.types = types;
        Some(decoder)
    }
}

impl Decoder {
    pub(super) fn name(&self, index: Name) -> Option<DefinitionId> {
        self.names.get(index.0 as usize).cloned()
    }

    pub(super) fn ty(&self, index: Type) -> Option<Ty> {
        self.types.get(index.0 as usize).cloned()
    }

    pub(super) fn types(&self, items: &[Type]) -> Option<Vec<Ty>> {
        items.iter().map(|index| self.ty(*index)).collect()
    }

    fn nominal(&self, name: Name, arguments: Vec<Ty>, aggregates: &CatalogView<'_>) -> Option<Ty> {
        let declaration = self.name(name)?;
        let kind = declaration.kind()?;
        let item = NominalTy {
            declaration,
            arguments,
            associated_types: Default::default(),
        };
        Some(match kind {
            // Ordered reads and the body key already match this catalog.
            // The declaration supplies the category for every application.
            DefinitionKind::Struct => {
                let is_value = aggregates.structure(&item.declaration)?.is_value;
                Ty::script_struct(item, is_value)
            }
            DefinitionKind::Enum => Ty::enumeration(item),
            DefinitionKind::NativeType => Ty::native_object(item),
            DefinitionKind::Trait => Ty::interface(item),
            _ => return None,
        })
    }
}
