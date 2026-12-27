//! Compact type syntax shared by declaration and body owners.

use kagari_base::span::Span;

use crate::hir::{
    ids::{HirOwner, LoweringId, TypeRefId},
    nodes::storage::{Rows, SpanRows, fingerprint::BodyEncoder},
    path::{NameStorage, PathNames, Symbol},
    stmt::{IdRange, LocalSlot},
    ty::{
        LoweredType, LoweredTypeArgument, StoredTypeArgument, TypeArguments, TypeKind, TypeList,
        TypeSlot, TypeView, qualify_type,
    },
};

#[derive(Debug, Clone, Copy)]
enum TypeRef {
    Named(IdRange<Symbol>),
    Generic {
        path: IdRange<Symbol>,
        arguments: IdRange<StoredTypeArgument>,
        callable_syntax: bool,
        // Derived from the owning Name expression, which already fingerprints this edge.
        value_application: bool,
    },
    Projection {
        arguments: IdRange<StoredTypeArgument>,
        receiver: TypeSlot,
        trait_ref: TypeSlot,
        member: Symbol,
    },
    Tuple(IdRange<TypeSlot>),
    Array(TypeSlot),
    Function {
        params: IdRange<TypeSlot>,
        result: TypeSlot,
    },
}

const _: () = assert!(size_of::<TypeRef>() <= 40);

/// Frozen type rows and child pools. The owner supplies the matching names.
#[derive(Debug, Clone, Default)]
pub(in crate::hir::nodes) struct TypeStorage {
    rows: Box<[TypeRef]>,
    children: Box<[TypeSlot]>,
    arguments: Box<[StoredTypeArgument]>,
}

#[derive(Debug, Default)]
pub(in crate::hir::nodes) struct TypeBuilder {
    rows: Rows<TypeRef>,
    children: Vec<TypeSlot>,
    arguments: Vec<StoredTypeArgument>,
}

impl TypeBuilder {
    pub(in crate::hir::nodes) fn alloc(
        &mut self,
        arena: LoweringId,
        owner: HirOwner,
        span: Span,
        input: LoweredType<'_>,
        names: &mut NameStorage,
    ) -> TypeRefId {
        let len = self.rows.nodes().len();
        let slot = |id| checked_slot(arena, owner, len, id);
        let row = match input {
            LoweredType::Named(path) => TypeRef::Named(names.store_path(path)),
            LoweredType::Generic {
                path,
                arguments,
                callable_syntax,
            } => {
                let path = names.store_path(path);
                let arguments = store_arguments(&mut self.arguments, names, arguments, slot);
                TypeRef::Generic {
                    path,
                    arguments,
                    callable_syntax,
                    value_application: false,
                }
            }
            LoweredType::Projection {
                arguments,
                receiver,
                trait_ref,
                member,
            } => TypeRef::Projection {
                receiver: slot(receiver),
                trait_ref: slot(trait_ref),
                arguments: store_arguments(&mut self.arguments, names, arguments, slot),
                member: names.intern(member),
            },
            LoweredType::Tuple(elements) => {
                TypeRef::Tuple(append(&mut self.children, elements.into_iter().map(slot)))
            }
            LoweredType::Array(element) => TypeRef::Array(slot(element)),
            LoweredType::Function { params, result } => TypeRef::Function {
                result: slot(result),
                params: append(&mut self.children, params.into_iter().map(slot)),
            },
        };
        TypeRefId::new(arena, owner, self.rows.push(row, span))
    }

    pub(super) fn mark_value_application(&mut self, slot: TypeSlot) {
        let TypeRef::Generic {
            value_application, ..
        } = self.rows.get_mut(slot.index())
        else {
            unreachable!("applied expression paths own a generic type row");
        };
        *value_application = true;
    }

    pub(in crate::hir::nodes) fn len(&self) -> usize {
        self.rows.nodes().len()
    }

    pub(in crate::hir::nodes) fn freeze(self) -> (TypeStorage, SpanRows) {
        let (rows, spans) = self.rows.freeze();
        (
            TypeStorage {
                rows,
                children: self.children.into_boxed_slice(),
                arguments: self.arguments.into_boxed_slice(),
            },
            spans,
        )
    }
}

impl TypeStorage {
    pub(super) fn encode_fingerprint(&self, e: &mut BodyEncoder<'_, '_>) {
        e.sequence(&self.rows, |e, row| match *row {
            TypeRef::Named(path) => {
                e.tag(0);
                e.path(path);
            }
            TypeRef::Generic {
                path,
                arguments,
                callable_syntax,
                ..
            } => {
                e.tag(1);
                e.path(path);
                e.flag(callable_syntax);
                self.encode_arguments(e, arguments);
            }
            TypeRef::Projection {
                arguments,
                receiver,
                trait_ref,
                member,
            } => {
                e.tag(2);
                e.slot(receiver);
                e.slot(trait_ref);
                e.symbol(member);
                self.encode_arguments(e, arguments);
            }
            TypeRef::Tuple(elements) => {
                e.tag(3);
                e.slots(slice(elements, &self.children));
            }
            TypeRef::Array(element) => {
                e.tag(4);
                e.slot(element);
            }
            TypeRef::Function { params, result } => {
                e.tag(5);
                e.slots(slice(params, &self.children));
                e.slot(result);
            }
        });
    }

    fn encode_arguments(&self, e: &mut BodyEncoder<'_, '_>, range: IdRange<StoredTypeArgument>) {
        e.sequence(slice(range, &self.arguments), |e, argument| {
            let StoredTypeArgument { ty, binding } = *argument;
            e.optional(binding, BodyEncoder::symbol);
            e.slot(ty);
        });
    }

    pub(in crate::hir::nodes) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(in crate::hir::nodes) fn lookup_path<'a>(
        &self,
        id: TypeRefId,
        names: &'a NameStorage,
    ) -> Option<PathNames<'a>> {
        match self.rows[id.index()] {
            TypeRef::Named(path)
            | TypeRef::Generic {
                path,
                value_application: false,
                ..
            } => Some(names.path(path)),
            _ => None,
        }
    }

    pub(in crate::hir::nodes) fn view<'a>(
        &'a self,
        id: TypeRefId,
        names: &'a NameStorage,
    ) -> Option<TypeView<'a>> {
        let row = self.rows.get(id.index())?;
        let path = |range| names.path(range);
        let list = |range| TypeList::new(id, slice(range, &self.children));
        let args = |range| TypeArguments::new(id, slice(range, &self.arguments), names);
        let kind = match *row {
            TypeRef::Named(names) => TypeKind::Named(path(names)),
            TypeRef::Generic {
                path: segments,
                arguments,
                callable_syntax,
                ..
            } => TypeKind::Generic {
                path: path(segments),
                arguments: args(arguments),
                callable_syntax,
            },
            TypeRef::Projection {
                arguments,
                receiver,
                trait_ref,
                member,
            } => TypeKind::Projection {
                arguments: args(arguments),
                receiver: qualify_type(id, receiver),
                trait_ref: qualify_type(id, trait_ref),
                member: names.resolve(member),
            },
            TypeRef::Tuple(elements) => TypeKind::Tuple(list(elements)),
            TypeRef::Array(element) => TypeKind::Array(qualify_type(id, element)),
            TypeRef::Function { params, result } => TypeKind::Function {
                params: list(params),
                result: qualify_type(id, result),
            },
        };
        Some(TypeView { kind })
    }
}

fn store_arguments(
    pool: &mut Vec<StoredTypeArgument>,
    names: &mut NameStorage,
    arguments: impl IntoIterator<IntoIter: ExactSizeIterator, Item = LoweredTypeArgument>,
    slot: impl Fn(TypeRefId) -> TypeSlot,
) -> IdRange<StoredTypeArgument> {
    append(
        pool,
        arguments.into_iter().map(|argument| {
            let (ty, binding) = match argument {
                LoweredTypeArgument::Positional(ty) => (slot(ty), None),
                LoweredTypeArgument::Binding(name, ty) => (slot(ty), Some(names.intern(name))),
            };
            StoredTypeArgument { ty, binding }
        }),
    )
}

pub(super) fn checked_slot(
    arena: LoweringId,
    owner: HirOwner,
    len: usize,
    id: TypeRefId,
) -> TypeSlot {
    assert!(
        id.arena() == arena && id.owner() == owner && id.index() < len,
        "foreign or invalid HIR type child"
    );
    LocalSlot::new(id.index())
}

fn append<T>(pool: &mut Vec<T>, values: impl ExactSizeIterator<Item = T>) -> IdRange<T> {
    let range = IdRange::new(pool.len(), values.len());
    pool.extend(values);
    range
}

fn slice<T>(range: IdRange<T>, pool: &[T]) -> &[T] {
    range.get(pool).expect("invalid HIR type pool range")
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use kagari_base::span::Span;
    use smallvec::smallvec;

    use crate::hir::{
        ids::{BodyOwner, FunctionId, HirOwner, LoweringId, TypeRefId},
        nodes::{BodyRoot, DeclarationTypesBuilder, HirNodes, storage::BodyBuilder},
        ty::{LoweredType, LoweredTypeArgument, TypeArgument, TypeKind},
    };

    #[test]
    fn type_edges_require_the_exact_owner_lowering_and_allocated_slot() {
        let mut nodes = HirNodes::default();
        let function = BodyOwner::Function(FunctionId::new(0));
        let sibling = BodyOwner::Function(FunctionId::new(1));
        let owner = HirOwner::Body(function);
        let arena = nodes.arena();
        let mut body = BodyBuilder::new(arena, function);
        let mut other = BodyBuilder::new(arena, sibling);
        let mut declarations = DeclarationTypesBuilder::default();
        let span = Span::new(4, 12);
        let header_ty = declarations.alloc(arena, span, LoweredType::named("Header"));
        let sibling_ty = other.alloc_type_ref(span, LoweredType::named("Sibling"));
        let local_ty = body.alloc_type_ref(span, LoweredType::named("Local"));
        let foreign_ty = BodyBuilder::new(LoweringId::default(), function)
            .alloc_type_ref(span, LoweredType::named("Foreign"));
        assert_eq!(header_ty.index(), local_ty.index());
        assert_eq!(sibling_ty.index(), local_ty.index());
        assert_eq!(foreign_ty.index(), local_ty.index());

        let absent = TypeRefId::new(nodes.arena(), owner, local_ty.index() + 1);
        let apply = |ty| LoweredType::Generic {
            path: ["api", "Read"].into_iter().collect(),
            arguments: smallvec![LoweredTypeArgument::Binding("Item".into(), ty)],
            callable_syntax: false,
        };
        for input in [
            apply(header_ty),
            LoweredType::Tuple(smallvec![sibling_ty]),
            LoweredType::Array(foreign_ty),
            LoweredType::Function {
                params: smallvec![],
                result: absent,
            },
        ] {
            assert!(catch_unwind(AssertUnwindSafe(|| body.alloc_type_ref(span, input))).is_err());
        }
        assert!(
            catch_unwind(AssertUnwindSafe(|| declarations.alloc(
                arena,
                span,
                apply(local_ty)
            )))
            .is_err()
        );

        let local_app = body.alloc_type_ref(span, apply(local_ty));
        let header_app = declarations.alloc(arena, span, apply(header_ty));
        let root = body.reserve_block(span);
        let sibling_root = other.reserve_block(span);
        nodes.finish_body(body, BodyRoot::Block(root));
        nodes.finish_body(other, BodyRoot::Block(sibling_root));
        nodes.finish_declaration_types(declarations);
        assert!(catch_unwind(|| nodes.type_ref(foreign_ty)).is_err());
        let invalid = TypeRefId::new(arena, owner, absent.index() + 1);
        assert!(catch_unwind(|| nodes.type_ref_span(invalid)).is_err());

        for (id, child) in [(local_app, local_ty), (header_app, header_ty)] {
            assert_eq!(id.index(), child.index() + 1);
            let TypeKind::Generic {
                path, arguments, ..
            } = nodes.type_ref(id).kind
            else {
                panic!("expected type application");
            };
            assert!(path.iter().eq(["api", "Read"]));
            assert!(
                matches!(arguments.entries().next(), Some(TypeArgument::Binding("Item", ty)) if ty == child)
            );
        }
    }
}
