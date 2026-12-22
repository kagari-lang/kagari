//! Structural type walks shared by source analysis and executable consumers.
use crate::{
    scalar::BuiltinType,
    surface as standard_surface,
    ty::{NominalTy, Ty, TyKind},
};
use kagari_base::identity::definition::DefinitionId;
use std::sync::Arc;

impl NominalTy {
    fn map_arguments(&self, mut map: impl FnMut(&Ty) -> Ty) -> Self {
        Self {
            declaration: self.declaration.clone(),
            associated_types: self
                .associated_types
                .iter()
                .map(|(id, ty)| (id.clone(), map(ty)))
                .collect(),
            arguments: self.arguments.iter().map(&mut map).collect(),
        }
    }
}

impl Ty {
    /// Borrows the element type of a builtin array; other types return `None`.
    pub fn array_element(&self) -> Option<&Ty> {
        if let TyKind::Array(element) = self.kind() {
            Some(element)
        } else {
            None
        }
    }

    /// Returns whether this is the intrinsic diverging `never` type.
    pub fn is_never(&self) -> bool {
        matches!(self.kind(), TyKind::Builtin(BuiltinType::Never))
    }

    /// Visit direct type children. Projection normalization uses a separately
    /// bounded walk; ordinary substitution remains iterative.
    pub fn map_children(&self, mut map: impl FnMut(&Ty) -> Ty) -> Self {
        match self.kind() {
            TyKind::Tuple(items) => Self::tuple(items.iter().map(map).collect()),

            TyKind::Range(ty, kind) => Self::range(Box::new(map(ty)), *kind),
            TyKind::Array(ty) => Self::array(Box::new(map(ty))),

            TyKind::Function { params, result } => Self::new(TyKind::Function {
                params: params.iter().map(&mut map).collect(),
                result: Box::new(map(result)),
            }),
            TyKind::Host(ty) => Self::new(TyKind::Host(ty.map_arguments(map))),
            TyKind::NativeObject(ty) => Self::native_object(ty.map_arguments(map)),
            TyKind::Struct(ty) => Self::structure(ty.map_arguments(map)),
            TyKind::ValueStruct(ty) => Self::value_struct(ty.map_arguments(map)),
            TyKind::Enum(ty) => Self::enumeration(ty.map_arguments(map)),
            TyKind::Trait(ty) => Self::interface(ty.map_arguments(map)),

            TyKind::Projection {
                receiver,
                interface,
                member,
                arguments,
            } => Self::new(TyKind::Projection {
                arguments: arguments.iter().map(&mut map).collect(),
                receiver: Box::new(map(receiver)),
                interface: Box::new(interface.map_arguments(map)),
                member: member.clone(),
            }),
            _ => self.clone(),
        }
    }

    /// Test this type and its children without recursing on the Rust stack.
    pub fn any_component(&self, mut test: impl FnMut(&Self) -> bool) -> bool {
        let mut pending = vec![self];
        while let Some(ty) = pending.pop() {
            if test(ty) {
                return true;
            }
            ty.for_each_child(|child| pending.push(child));
        }
        false
    }

    /// Substitute one layer without descending into replacements.
    pub fn substitute_once(&self, mut replacement: impl FnMut(&Self) -> Option<Self>) -> Self {
        enum Step<'a> {
            Visit(&'a Ty),
            Finish(&'a Ty, usize),
        }

        let mut pending = vec![Step::Visit(self)];
        let mut output = Vec::new();
        while let Some(step) = pending.pop() {
            match step {
                Step::Visit(ty) => {
                    if let Some(value) = replacement(ty) {
                        output.push(value);
                        continue;
                    }
                    let start = pending.len();
                    pending.push(Step::Finish(ty, output.len()));
                    ty.for_each_child(|child| pending.push(Step::Visit(child)));
                    if pending.len() == start + 1 {
                        pending.pop();
                        output.push(ty.clone());
                    } else {
                        pending[start + 1..].reverse();
                    }
                }
                Step::Finish(ty, start) => {
                    let mut changed = false;
                    let mut results = output[start..].iter();
                    ty.for_each_child(|child| {
                        changed |= !Arc::ptr_eq(&child.0, &results.next().expect("child result").0);
                    });
                    if !changed {
                        output.truncate(start);
                        output.push(ty.clone());
                        continue;
                    }
                    let mut children = output.drain(start..);
                    let result =
                        ty.map_children(|_| children.next().expect("one result per child"));
                    drop(children);
                    output.push(result);
                }
            }
        }
        output.pop().expect("root result")
    }

    /// Borrows direct children in the same order as [`Self::map_children`],
    /// without rebuilding this type or descending into the children.
    pub fn for_each_child<'a>(&'a self, mut visit: impl FnMut(&'a Ty)) {
        fn nominal<'a>(ty: &'a NominalTy, visit: &mut impl FnMut(&'a Ty)) {
            ty.associated_types.values().for_each(&mut *visit);
            ty.arguments.iter().for_each(visit);
        }

        match self.kind() {
            TyKind::Tuple(items) => items.iter().for_each(visit),
            TyKind::Array(item) | TyKind::Range(item, _) => visit(item),
            TyKind::Function { params, result } => {
                params.iter().for_each(&mut visit);
                visit(result);
            }
            TyKind::Host(ty)
            | TyKind::NativeObject(ty)
            | TyKind::Struct(ty)
            | TyKind::ValueStruct(ty)
            | TyKind::Enum(ty)
            | TyKind::Trait(ty) => nominal(ty, &mut visit),
            TyKind::Projection {
                arguments,
                receiver,
                interface,
                ..
            } => {
                arguments.iter().for_each(&mut visit);
                visit(receiver);
                nominal(interface, &mut visit);
            }
            _ => {}
        }
    }

    /// Replaces `Self` occurrences belonging to the specified owner, leaving other owners unchanged.
    pub fn with_self(&self, owner: &DefinitionId, replacement: &Ty) -> Ty {
        if !self.contains_self_type() {
            return self.clone();
        }
        self.substitute_once(|ty| match ty.kind() {
            TyKind::SelfType(id) if id == owner => Some(replacement.clone()),
            _ => None,
        })
    }

    /// Returns whether this is one of the intrinsic signed/unsigned integer types.
    pub fn is_integer(&self) -> bool {
        matches!(
            self.kind(),
            TyKind::Builtin(
                BuiltinType::I8
                    | BuiltinType::I16
                    | BuiltinType::I32
                    | BuiltinType::I64
                    | BuiltinType::U8
                    | BuiltinType::U16
                    | BuiltinType::U32
                    | BuiltinType::U64
            )
        )
    }

    /// Recognizes an intrinsic type spelling; nominal/imported names require declaration lookup.
    pub fn from_name(name: &str) -> Option<Self> {
        standard_surface::builtin_type(name).map(Self::builtin)
    }

    /// Classifies representation conservatively; unresolved states return false and generic/aggregate shapes true.
    pub fn is_heap_backed(&self) -> bool {
        match self.kind() {
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => false,
            TyKind::Builtin(ty) => {
                standard_surface::builtin_type_spec(*ty).is_some_and(|spec| spec.heap_backed)
            }
            TyKind::Tuple(_)
            | TyKind::Function { .. }
            | TyKind::Range(_, _)
            | TyKind::Array(_)
            | TyKind::NativeObject(_)
            | TyKind::Struct(_)
            | TyKind::ValueStruct(_)
            | TyKind::Enum(_)
            | TyKind::Trait(_)
            | TyKind::Host(_)
            | TyKind::Parameter(_)
            | TyKind::SelfType(_)
            | TyKind::Projection { .. } => true,
        }
    }
}
