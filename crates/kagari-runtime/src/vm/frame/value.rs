//! Complete values at a frame transfer. These small snapshots are not GC
//! roots. Keep the supplying frame, staged area or registered owner alive
//! until the whole destination has been written.
use crate::{
    heap::{GcHeap, GcSlot},
    vm::{Fault, scratch::Registers},
};
use kagari_bytecode::verify::frame::Home;
use kagari_exec::{
    abi::representation::valid_scalar_bits,
    layout::{
        frame::{Case, Layout, Offset, Part, WORDS, Width},
        transport::GroupLayout,
    },
};

#[derive(Clone, Copy)]
pub(in crate::vm) struct Value {
    pub(in crate::vm) roots: [GcSlot; WORDS],
    pub(in crate::vm) scalars: [u64; WORDS],
}

impl Value {
    pub(in crate::vm) const EMPTY: Self = Self {
        roots: [GcSlot::NULL; WORDS],
        scalars: [0; WORDS],
    };

    #[inline]
    pub(in crate::vm) fn load(
        start: Offset,
        width: Width,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Self {
        let mut value = Self::EMPTY;
        let end = start.plus(width);
        value.roots[..usize::from(width.roots)].copy_from_slice(&refs[start.roots..end.roots]);
        value.scalars[..usize::from(width.scalars)]
            .copy_from_slice(&scalars[start.scalars..end.scalars]);
        value
    }

    #[inline]
    pub(in crate::vm) fn store(self, start: Offset, width: Width, to: &mut Registers<'_>) {
        let end = start.plus(width);
        to.refs[start.roots..end.roots].copy_from_slice(&self.roots[..usize::from(width.roots)]);
        to.scalars[start.scalars..end.scalars]
            .copy_from_slice(&self.scalars[..usize::from(width.scalars)]);
    }

    pub(super) fn field(&self, first: Width, width: Width) -> Self {
        Self::load(
            Offset::default().plus(first),
            width,
            &self.roots,
            &self.scalars,
        )
    }

    pub(super) fn insert(&mut self, first: Width, width: Width, value: Self) {
        value.store(
            Offset::default().plus(first),
            width,
            &mut Registers {
                refs: &mut self.roots,
                scalars: &mut self.scalars,
            },
        );
    }

    /// Keep the old home intact through every fallible read. A simple
    /// tail can then move straight from the rooted owner to both banks.
    pub(super) fn unpack_into(
        heap: &GcHeap,
        home: &Home,
        root: GcSlot,
        to: &mut Registers<'_>,
    ) -> Result<(), Fault> {
        let mut inline = None;
        let tail = Tail::read(heap, &home.layout, root, &mut inline)?;
        if let Some(first) = tail.case.copy_at {
            let dst = to.prepare_copy(home, tail.tag, first, tail.case.tail);
            let end = dst.plus(tail.case.tail);
            to.refs[dst.roots..end.roots].copy_from_slice(tail.roots);
            to.scalars[dst.scalars..end.scalars].copy_from_slice(tail.scalars);
        } else {
            let value = tail.gather(heap, &home.layout)?;
            value.store(home.start, home.layout.width, to);
        }
        Ok(())
    }

    fn selected(self, layout: &Layout) -> Result<(u16, &Case), Fault> {
        let tag = if layout.tagged() {
            u16::try_from(self.scalars[0]).map_err(|_| Fault::InvalidAggregateLayout)?
        } else {
            0
        };
        Ok((tag, layout.case(tag).ok_or(Fault::InvalidAggregateLayout)?))
    }

    /// Count the complete materialization and require only the selected
    /// case's edges. A parked watch may have lost one to Host retention.
    pub(in crate::vm) fn charge(self, heap: &GcHeap, layout: &Layout) -> Result<usize, Fault> {
        let (_, case) = self.selected(layout)?;
        if layout.tagged() && case.fields.is_empty() && usize::BITS == 64 {
            return Ok(0);
        }
        let mut bytes =
            heap.upcoming_tail_bytes(usize::from(case.tail.roots), usize::from(case.tail.scalars))?;
        // The entire scalar product is already the owner's physical tail.
        // Part::Value denotes an edge only in the ordinary tuple/enum mapping.
        if layout.product() {
            return Ok(bytes);
        }
        for field in &case.fields {
            match &field.part {
                Part::Value(child) => {
                    bytes = bytes
                        .checked_add(self.field(field.first, child.width).charge(heap, child)?)
                        .ok_or(Fault::InvalidAggregateLayout)?;
                }
                Part::Root if self.roots[usize::from(field.first.roots)].is_null() => {
                    return Err(Fault::InvalidAggregateLayout);
                }
                Part::Root | Part::Scalar(_) => {}
            }
        }
        Ok(bytes)
    }

    /// The outer owner remains rooted until the result reaches its new
    /// owner. Do not insert a poll between recursive allocations.
    pub(in crate::vm) fn pack(
        self,
        heap: &mut GcHeap,
        layout: &Layout,
        epoch: u64,
    ) -> Result<GcSlot, Fault> {
        let (tag, case) = self.selected(layout)?;
        if layout.tagged()
            && case.fields.is_empty()
            && let Some(immediate) = GcSlot::inline_enum(tag, None)
        {
            return Ok(immediate);
        }
        if layout.product() {
            let words = &self.scalars[..usize::from(case.tail.scalars)];
            // SAFETY: storage binding proved that this tail has no edges.
            return Ok(unsafe { heap.alloc_struct(epoch, &[], words) }?);
        }
        let mut tail = Self::EMPTY;
        for field in &case.fields {
            let r = usize::from(field.argument.roots);
            match &field.part {
                Part::Scalar(_) => {
                    tail.scalars[usize::from(field.argument.scalars)] =
                        self.scalars[usize::from(field.first.scalars)];
                }
                Part::Root => {
                    let value = self.roots[usize::from(field.first.roots)];
                    if value.is_null() {
                        return Err(Fault::InvalidAggregateLayout);
                    }
                    tail.roots[r] = value;
                }
                Part::Value(child) => {
                    tail.roots[r] = self
                        .field(field.first, child.width)
                        .pack(heap, child, epoch)?;
                }
            }
        }
        let refs = &tail.roots[..usize::from(case.tail.roots)];
        let scalars = &tail.scalars[..usize::from(case.tail.scalars)];
        // SAFETY: original edges are live in the supplying bank or debugger
        // root. No collection has intervened since producing any child.
        Ok(unsafe {
            if layout.tagged() {
                heap.alloc(tag, refs, scalars)
            } else {
                heap.alloc_tuple(refs, scalars)
            }
        }?)
    }
}

/// A borrowed, validated outer tail. Its owner stays rooted while
/// nested children are checked and gathered into an unpublished value.
struct Tail<'a> {
    tag: u16,
    case: &'a Case,
    roots: &'a [GcSlot],
    scalars: &'a [u64],
}

impl<'a> Tail<'a> {
    fn read(
        heap: &'a GcHeap,
        layout: &'a Layout,
        root: GcSlot,
        inline: &'a mut Option<u64>,
    ) -> Result<Self, Fault> {
        // SAFETY: the input stays live in its owner throughout these
        // non-collecting reads, including every recursive descent.
        let (tag, roots, scalars) = unsafe {
            if layout.tagged() {
                heap.enum_tail(root, inline)?
                    .ok_or(Fault::InvalidAggregateLayout)?
            } else {
                let refs = if layout.product() {
                    heap.struct_tag(root).ok_or(Fault::InvalidAggregateLayout)?;
                    heap.refs(root)?
                } else {
                    heap.tuple_refs(root).ok_or(Fault::InvalidAggregateLayout)?
                };
                (0, refs, heap.scalars(root)?)
            }
        };
        let Some(case) = layout.case(tag) else {
            return Err(Fault::InvalidAggregateLayout);
        };
        if roots.len() != usize::from(case.tail.roots)
            || scalars.len() != usize::from(case.tail.scalars)
        {
            return Err(Fault::InvalidAggregateLayout);
        }
        let valid = if let Some(GroupLayout::Product(types)) = layout.transport {
            types
                .as_slice()
                .iter()
                .zip(scalars)
                .all(|(&ty, &bits)| valid_scalar_bits(ty, bits))
        } else {
            case.fields.iter().all(|field| match &field.part {
                Part::Root => !roots[usize::from(field.argument.roots)].is_null(),
                Part::Scalar(ty) => {
                    valid_scalar_bits(*ty, scalars[usize::from(field.argument.scalars)])
                }
                Part::Value(_) => true,
            })
        };
        if !valid {
            return Err(Fault::InvalidAggregateLayout);
        }
        Ok(Self {
            tag,
            case,
            roots,
            scalars,
        })
    }

    fn gather(self, heap: &GcHeap, layout: &Layout) -> Result<Value, Fault> {
        if layout.product() {
            return Ok(Value::load(
                Offset::default(),
                layout.width,
                self.roots,
                self.scalars,
            ));
        }
        let mut value = Value::EMPTY;
        if layout.tagged() {
            value.scalars[0] = u64::from(self.tag);
        }
        for field in &self.case.fields {
            let index = usize::from(field.argument.roots);
            match &field.part {
                Part::Root => value.roots[usize::from(field.first.roots)] = self.roots[index],
                Part::Scalar(_) => {
                    value.scalars[usize::from(field.first.scalars)] =
                        self.scalars[usize::from(field.argument.scalars)];
                }
                Part::Value(child) => {
                    let mut inline = None;
                    let nested = Tail::read(heap, child, self.roots[index], &mut inline)?;
                    value.insert(field.first, child.width, nested.gather(heap, child)?);
                }
            }
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::{Fault, GcHeap, GcSlot, Registers, Value};
    use crate::code::tests::{add_body, emit, empty_product, verify};
    use kagari_base::{
        cancellation::{CancellationToken, Cancelled},
        identity::{DefinitionKind, definition::DefinitionId},
    };
    use kagari_bytecode::{
        program::contract::{Layout, Shape},
        word::{Opcode, Operands},
    };
    use kagari_exec::{
        abi::representation::SlotType,
        ids::FunctionRef,
        layout::{
            StructFieldLayout, StructLayout,
            transport::{GroupLayout, ScalarGroup},
        },
    };
    use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

    #[test]
    fn inline_product_charges_only_physical_edges_and_validates_before_commit() {
        let mut program = empty_product("nested-frame.kgr");
        let module = &mut program.modules[0];
        let root = DefinitionId::root(module.identity.clone()).unwrap();
        let mut product = |name, fields: Vec<Ty>| {
            let declaration = root.child(DefinitionKind::Struct, name, 0).unwrap();
            let fields = fields
                .into_iter()
                .enumerate()
                .map(|(i, ty)| {
                    let name = format!("f{i}");
                    StructFieldLayout {
                        declaration: declaration.child(DefinitionKind::Field, &name, 0).unwrap(),
                        name,
                        ty,
                        mutable: false,
                        visibility: Visibility::Public,
                    }
                })
                .collect();
            let layout = StructLayout {
                declaration,
                is_value: true,
                arguments: vec![],
                fields,
            };
            let ty = layout.application();
            module.structures.push(ty.clone());
            module.layouts.push(Layout {
                access: Visibility::Public,
                shape: Shape::Structure(layout),
            });
            ty
        };
        let flag = product("Flag", vec![Ty::builtin(BuiltinType::Bool)]);
        let wrapped = product("Wrapped", vec![flag, Ty::builtin(BuiltinType::I32)]);
        let tuple = Ty::tuple(vec![wrapped.clone(), Ty::builtin(BuiltinType::U64)]);
        // A Unit leaf needs a word but has zero stride. Its containing
        // product has no element recipe and remains a real edge in Mixed.
        let unit = product("UnitLeaf", vec![Ty::builtin(BuiltinType::Unit)]);
        let child = product("Child", vec![unit.clone(), Ty::builtin(BuiltinType::Bool)]);
        let mixed = product("Mixed", vec![child, unit]);
        let id = add_body(&mut program, "identity", wrapped.clone());
        let body = &mut program.functions[id];
        body.signature.params = vec![wrapped, tuple, mixed];
        body.refs = body
            .signature
            .params
            .iter()
            .cloned()
            .map(SlotType::Value)
            .collect();
        emit(body, Opcode::ReturnRef, Operands::A { a: 0 });
        let (parts, ()) = verify(program)
            .prepare_for_link(
                false,
                &Default::default(),
                false,
                &Default::default(),
                &CancellationToken::default(),
                |_| Ok::<_, Cancelled>(()),
            )
            .unwrap();
        let frame = &parts.frames[&FunctionRef::new(id)];
        let wrapped = frame.home(0).unwrap();
        let tuple = frame.home(1).unwrap();
        assert_eq!(
            wrapped.layout.transport,
            Some(GroupLayout::Product(ScalarGroup::Two([
                BuiltinType::Bool,
                BuiltinType::I32
            ])))
        );
        assert_eq!(parts.layouts[0].structures[4].counts, [1, 1]);
        assert!(frame.home(2).is_none());

        let mut heap = GcHeap::with_limit(1024);
        let value = Value {
            scalars: [1, -7i64 as u64, 42],
            ..Value::EMPTY
        };
        let product_bytes = heap.upcoming_tail_bytes(0, 2).unwrap();
        assert_eq!(value.charge(&heap, &wrapped.layout).unwrap(), product_bytes);
        let charge = product_bytes + heap.upcoming_tail_bytes(1, 1).unwrap();
        assert_eq!(value.charge(&heap, &tuple.layout).unwrap(), charge);
        let slot = value.pack(&mut heap, &tuple.layout, 1).unwrap();
        assert_eq!(heap.live_bytes(), charge);
        // SAFETY: no collection between construction and these reads.
        unsafe {
            let &[edge] = heap.tuple_refs(slot).unwrap() else {
                panic!()
            };
            assert!(heap.refs(edge).unwrap().is_empty());
            assert_eq!(heap.scalars(edge).unwrap(), [1, -7i64 as u64]);
        }
        let mut refs = vec![GcSlot::NULL; frame.extent[0]];
        let mut scalars = vec![99; frame.extent[1]];
        let mut regs = Registers {
            refs: &mut refs,
            scalars: &mut scalars,
        };
        Value::unpack_into(&heap, tuple, slot, &mut regs).unwrap();
        assert_eq!(regs.value(tuple).scalars, value.scalars);
        // SAFETY: a deliberately invalid Bool in a root-free, correctly sized tail.
        let invalid = unsafe { heap.alloc_struct(1, &[], &[2, 8]) }.unwrap();
        assert!(matches!(
            Value::unpack_into(&heap, wrapped, invalid, &mut regs),
            Err(Fault::InvalidAggregateLayout)
        ));
        assert_eq!(regs.value(wrapped).scalars[..2], [99, 99]);
    }
}
