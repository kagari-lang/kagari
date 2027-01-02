//! Read only while borrowing the executing actor. Flattened homes use their
//! verified case/part maps; inline scalar products never need a heap box.

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::layout::{StoredField, field_position, stored_field};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    layout::{
        frame::{Layout, Offset, Part},
        storage::ArrayStorage,
    },
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

use super::{Path, Result, label};
use crate::{
    code::{
        Descriptors,
        aggregate::{EnumContract, FieldTag},
    },
    debugger::{DebugError, InspectPolicy, MAX_TEXT},
    heap::GcSlot,
    host::{HostFault, HostHandle, HostRefValue},
    vm::{
        CallFrame, Execution, Returned,
        aggregate::{enum_tag, read_field},
        arrays::load_array_element,
        text::write_scalar,
    },
};
use DebugError::Unavailable;

const MAX_WORDS: usize = MAX_TEXT / size_of::<u64>();

#[derive(Clone, Copy)]
pub(super) enum Place {
    Scalar(usize),
    Ref(usize),
    Cell(GcSlot),
    Field(GcSlot, usize),
    Element(GcSlot, usize, ArrayStorage),
}

pub(super) enum Data {
    Scalar(u64),
    Ref(GcSlot),
    Flat(Offset, Arc<Layout>),
    Words(Vec<u64>),
    Host(HostHandle),
    Text(String),
    Missing(&'static str),
}

impl Data {
    fn returned(value: Returned) -> Result<Self> {
        match value {
            Returned::Ref(slot) if !slot.is_null() => Ok(Self::Ref(slot)),
            Returned::Scalar(bits) => Ok(Self::Scalar(bits)),
            _ => Err(Unavailable),
        }
    }

    fn words(words: &[u64]) -> Result<Self> {
        if words.len() > MAX_WORDS {
            return Err(DebugError::Budget);
        }
        Ok(Self::Words(words.to_vec()))
    }

    fn host_error(error: HostFault) -> Self {
        Self::Missing(match error {
            HostFault::BorrowConflict => "<unavailable: borrowed>",
            HostFault::StaleHandle => "<unavailable: revoked>",
            _ => "<unavailable: host>",
        })
    }
}

pub(super) struct Node {
    pub(super) ty: Ty,
    pub(super) data: Data,
    pub(super) place: Option<Place>,
}

pub(super) struct View<'a, 'vm> {
    exec: &'a Execution<'vm>,
    active: Option<CallFrame>,
    descriptors: &'a Descriptors,
    policy: InspectPolicy,
    interrupt: &'a CancellationToken,
}

impl<'a, 'vm> View<'a, 'vm> {
    pub(super) fn new(
        exec: &'a Execution<'vm>,
        frame: CallFrame,
        policy: InspectPolicy,
        interrupt: &'a CancellationToken,
    ) -> Self {
        Self {
            exec,
            active: Some(frame),
            descriptors: exec.resolved(frame).descriptors,
            policy,
            interrupt,
        }
    }

    pub(super) fn parked(
        exec: &'a Execution<'vm>,
        descriptors: &'a Descriptors,
        policy: InspectPolicy,
        interrupt: &'a CancellationToken,
    ) -> Self {
        Self {
            exec,
            active: None,
            descriptors,
            policy: InspectPolicy {
                host_getters: false,
                ..policy
            },
            interrupt,
        }
    }

    pub(super) fn saved(&self, storage: &SlotType, data: Data) -> Result<Node> {
        let ty = storage.semantic_type();
        let data = match (storage, data) {
            (SlotType::Cell(_), Data::Ref(cell)) => self.cell(cell, ty)?,
            (_, data) => data,
        };
        self.node(ty, data, None)
    }

    pub(super) fn resolve(&self, path: &Path, getters: bool) -> Result<Node> {
        self.descendant(self.local(path)?, path, getters)
    }

    pub(super) fn descendant(&self, mut node: Node, path: &Path, getters: bool) -> Result<Node> {
        for &index in &path.children {
            self.interrupt.check().map_err(|_| DebugError::StaleStop)?;
            node = self.child(&node, index, getters)?.1;
        }
        Ok(node)
    }

    fn node(&self, ty: &Ty, data: Data, place: Option<Place>) -> Result<Node> {
        let data = match (ty.kind(), data) {
            // A parked path cannot borrow the running execution's Host authority,
            // even when a mutable Script alias now points at a Host proxy.
            (TyKind::Host(_), _) if self.active.is_none() => Data::Missing("<unavailable: host>"),
            (TyKind::Host(_), Data::Ref(proxy)) => {
                // SAFETY: the admitted binding or checked field keeps this proxy live.
                let handle = unsafe { self.exec.heap.host_handle(proxy) }.ok_or(Unavailable)?;
                self.host(handle, ty)
            }
            (TyKind::Host(_), Data::Host(handle)) => self.host(handle, ty),
            (_, data) => data,
        };
        let editable = matches!(ty.kind(), TyKind::Builtin(kind) if !matches!(kind, BuiltinType::Never | BuiltinType::Unit))
            || matches!(ty.kind(), TyKind::Struct(_) | TyKind::Array(_));
        Ok(Node {
            ty: ty.clone(),
            data,
            place: place.filter(|_| editable),
        })
    }

    fn host(&self, handle: HostHandle, ty: &Ty) -> Data {
        let check = self
            .exec
            .host
            .as_ref()
            .ok_or(HostFault::MissingSchema)
            .and_then(|access| access.inspect_access(handle, ty));
        match check {
            Ok(()) => Data::Host(handle),
            Err(error) => Data::host_error(error),
        }
    }

    pub(super) fn local(&self, path: &Path) -> Result<Node> {
        let frame = self.active.ok_or(Unavailable)?;
        let body = self.exec.body(frame);
        let local = body.debug_locals().get(path.record).ok_or(Unavailable)?;
        if !local.pcs.contains(&(body.word_pc(frame.pc) as u32)) {
            return Err(Unavailable);
        }
        let grant = body.debug_local_type(path.record);
        let ty = grant.storage.semantic_type();
        let slot = usize::from(local.slot);
        let scratch = &self.exec.scratch;
        let writable = path.depth == 0 && grant.editable && local.mutable;
        let (data, place) = match local.bank {
            SlotBank::Scalar => {
                let at = frame.scalar_base as usize + slot;
                (Data::Scalar(scratch.scalars[at]), Place::Scalar(at))
            }
            SlotBank::Ref => {
                let at = frame.ref_base as usize + slot;
                if matches!(grant.storage, SlotType::Cell(_)) {
                    let cell = scratch.refs[at];
                    (self.cell(cell, ty)?, Place::Cell(cell))
                } else if let Some(home) = body.values.as_ref().and_then(|map| map.home(slot)) {
                    return self.node(
                        ty,
                        Data::Flat(frame.absolute(home.start), home.layout.clone()),
                        None,
                    );
                } else {
                    let root = scratch.refs[at];
                    if root.is_null() {
                        return Err(Unavailable);
                    }
                    (Data::Ref(root), Place::Ref(at))
                }
            }
        };
        self.node(ty, data, writable.then_some(place))
    }

    fn cell(&self, cell: GcSlot, ty: &Ty) -> Result<Data> {
        if cell.is_null() {
            return Err(Unavailable);
        }
        // SAFETY: only a verified Cell home reaches this path. A scalarized
        // aggregate Cell stores words instead of a managed payload edge.
        let refs = unsafe { self.exec.heap.refs(cell) }.map_err(|_| Unavailable)?;
        if let [slot] = refs {
            return Data::returned(Returned::Ref(*slot));
        }
        let words = unsafe { self.exec.heap.scalars(cell) }.map_err(|_| Unavailable)?;
        if SlotBank::for_value(ty) == SlotBank::Scalar {
            return Ok(Data::Scalar(*words.first().ok_or(Unavailable)?));
        }
        Data::words(words)
    }

    fn variant(&self, node: &Node) -> Result<(&EnumContract, u16)> {
        let layout = self
            .descriptors
            .aggregates
            .enumeration(&node.ty)
            .map_err(|_| Unavailable)?;
        let tag = match &node.data {
            Data::Ref(slot) => {
                // SAFETY: the supplying frame owns the exact enum representation.
                unsafe { enum_tag(self.exec.heap, *slot, layout.storage.direct_tag()) }
                    .map_err(|_| Unavailable)?
            }
            Data::Flat(at, map) if map.tagged() => {
                u16::try_from(self.exec.scratch.scalars[at.scalars]).map_err(|_| Unavailable)?
            }
            Data::Words(words) => {
                u16::try_from(*words.first().ok_or(Unavailable)?).map_err(|_| Unavailable)?
            }
            _ => return Err(Unavailable),
        };
        layout.variants.get(usize::from(tag)).ok_or(Unavailable)?;
        Ok((layout, tag))
    }

    pub(super) fn count(&self, node: &Node) -> Result<usize> {
        if matches!(node.data, Data::Missing(_)) {
            return Ok(0);
        }
        Ok(match node.ty.kind() {
            TyKind::Array(_) => {
                let Data::Ref(slot) = node.data else {
                    return Err(Unavailable);
                };
                // SAFETY: the exact array is reachable from this published frame.
                unsafe { self.exec.heap.array_len(slot) }.map_err(|_| Unavailable)?
            }
            TyKind::Tuple(items) => items.len(),
            TyKind::Enum(_) => {
                let (layout, tag) = self.variant(node)?;
                layout.variants[usize::from(tag)].payload.len()
            }
            TyKind::Struct(n) | TyKind::ValueStruct(n) => self
                .descriptors
                .aggregates
                .struct_fields(n)
                .unwrap_or_default()
                .iter()
                .filter(|field| {
                    self.policy.private_script_fields || field.visibility == Visibility::Public
                })
                .count(),
            TyKind::Host(n) if self.policy.host_getters => self
                .exec
                .image
                .host_bindings()
                .ok_or(Unavailable)?
                .inspect_fields(&n.declaration)
                .map_err(|_| Unavailable)?
                .count(),
            _ => 0,
        })
    }

    pub(super) fn child(
        &self,
        parent: &Node,
        index: usize,
        getters: bool,
    ) -> Result<(String, Node)> {
        let writable = parent.place.is_some();
        let indexed = || format!("[{index}]");
        match parent.ty.kind() {
            TyKind::Array(ty) => {
                let Data::Ref(slot) = parent.data else {
                    return Err(Unavailable);
                };
                let layouts = &self.descriptors.storage_layouts;
                let storage = layouts.array(ty);
                // SAFETY: the exact element layout comes from the selected image;
                // all three readers check bounds without allocating a managed box.
                let data = unsafe {
                    if let Some(plan) = layouts.product(storage) {
                        if plan.words() > MAX_WORDS {
                            return Err(DebugError::Budget);
                        }
                        let mut words = vec![0; plan.words()];
                        self.exec
                            .heap
                            .array_product(slot, index, plan, &mut words)
                            .map_err(|_| Unavailable)?;
                        Data::Words(words)
                    } else if storage.wide().is_some() {
                        Data::Words(
                            self.exec
                                .heap
                                .array_wide(slot, index)
                                .map_err(|_| Unavailable)?
                                .to_vec(),
                        )
                    } else {
                        Data::returned(
                            load_array_element(self.exec.heap, slot, storage, index)
                                .map_err(|_| Unavailable)?,
                        )?
                    }
                };
                Ok((
                    indexed(),
                    self.node(
                        ty,
                        data,
                        writable.then_some(Place::Element(slot, index, storage)),
                    )?,
                ))
            }
            TyKind::Struct(n) | TyKind::ValueStruct(n) => {
                let fields = self
                    .descriptors
                    .aggregates
                    .struct_fields(n)
                    .ok_or(Unavailable)?;
                let mut counts = [0; 2];
                let mut visible = 0;
                for (ordinal, field) in fields.iter().enumerate() {
                    self.interrupt.check().map_err(|_| DebugError::StaleStop)?;
                    let storage =
                        stored_field(&mut counts, &field.ty, &self.descriptors.storage_layouts);
                    let public = field.visibility == Visibility::Public;
                    if !public && !self.policy.private_script_fields {
                        continue;
                    }
                    if visible == index {
                        let (data, place) = self.field(parent, ordinal, storage)?;
                        let place = place.filter(|_| writable && public && field.mutable);
                        return Ok((label(&field.name)?, self.node(&field.ty, data, place)?));
                    }
                    visible += 1;
                }
                Err(Unavailable)
            }
            TyKind::Tuple(items) => Ok((indexed(), self.payload(parent, items, index, None)?)),
            TyKind::Enum(_) => {
                let (layout, tag) = self.variant(parent)?;
                let items = &layout.variants[usize::from(tag)].payload;
                let ty = items.get(index).ok_or(Unavailable)?;
                if let Data::Ref(slot) = parent.data {
                    let storage = layout.storage;
                    if storage.direct_tag() == Some(tag) {
                        return Ok((indexed(), self.node(ty, Data::Ref(slot), None)?));
                    }
                    if let Some(child) = storage.nested_child(tag) {
                        return Ok((
                            indexed(),
                            self.node(
                                ty,
                                Data::Ref(slot.nested_payload(tag, child).ok_or(Unavailable)?),
                                None,
                            )?,
                        ));
                    }
                }
                Ok((indexed(), self.payload(parent, items, index, Some(tag))?))
            }
            TyKind::Host(n) if self.policy.host_getters => {
                let Data::Host(handle) = parent.data else {
                    return Err(Unavailable);
                };
                let bindings = self.exec.image.host_bindings().ok_or(Unavailable)?;
                let (name, field) = bindings
                    .inspect_fields(&n.declaration)
                    .map_err(|_| Unavailable)?
                    .nth(index)
                    .ok_or(Unavailable)?;
                let name = label(name)?;
                let access = self.exec.host.as_ref().ok_or(Unavailable)?;
                self.interrupt.check().map_err(|_| DebugError::StaleStop)?;
                let data = if !getters {
                    Data::Missing("<getter not requested>")
                } else if field.ref_kind().is_none() {
                    access
                        .get_scalar(handle, field)
                        .map(Data::Scalar)
                        .unwrap_or_else(Data::host_error)
                } else {
                    match access.get_ref(handle, field) {
                        Ok(HostRefValue::String(s)) => Data::Text(s),
                        Ok(HostRefValue::Handle(h)) => Data::Host(h),
                        Err(error) => Data::host_error(error),
                    }
                };
                Ok((name, self.node(field.ty(), data, None)?))
            }
            _ => Err(Unavailable),
        }
    }

    fn flat(&self, at: Offset, map: &Layout, tag: u16, index: usize) -> Result<Data> {
        let field = map
            .case(tag)
            .and_then(|case| case.fields.get(index))
            .ok_or(Unavailable)?;
        let start = at.plus(field.first);
        match &field.part {
            Part::Scalar(_) => Ok(Data::Scalar(self.exec.scratch.scalars[start.scalars])),
            Part::Root => {
                let slot = self.exec.scratch.refs[start.roots];
                // An unavailable slot does not hide other flat fields. A rooted
                // Host proxy remains present even after its registration expires.
                Ok(if slot.is_null() {
                    Data::Missing("<unavailable>")
                } else {
                    Data::Ref(slot)
                })
            }
            Part::Value(child) => Ok(Data::Flat(start, child.clone())),
        }
    }

    fn field(
        &self,
        parent: &Node,
        ordinal: usize,
        storage: StoredField,
    ) -> Result<(Data, Option<Place>)> {
        let words = match &parent.data {
            Data::Flat(at, map) => return Ok((self.flat(*at, map, 0, ordinal)?, None)),
            Data::Ref(slot) => {
                // SAFETY: this field's bank and physical offset were computed in
                // declaration order, including every inaccessible field.
                if let StoredField::Bank(bank, offset) = storage {
                    let value = unsafe {
                        read_field(self.exec.heap, *slot, FieldTag::Struct, bank, offset)
                    }
                    .map_err(|_| Unavailable)?;
                    return Ok((Data::returned(value)?, Some(Place::Field(*slot, offset))));
                }
                unsafe { self.exec.heap.scalars(*slot) }.map_err(|_| Unavailable)?
            }
            Data::Words(words) => words.as_slice(),
            _ => return Err(Unavailable),
        };
        let data = match storage {
            StoredField::Inline { offset, layout } => Data::words(
                words
                    .get(offset..offset + layout.words())
                    .ok_or(Unavailable)?,
            )?,
            StoredField::Bank(SlotBank::Scalar, offset) => {
                Data::Scalar(*words.get(offset).ok_or(Unavailable)?)
            }
            _ => return Err(Unavailable),
        };
        Ok((data, None))
    }

    fn payload(&self, parent: &Node, items: &[Ty], index: usize, tag: Option<u16>) -> Result<Node> {
        let ty = items.get(index).ok_or(Unavailable)?;
        let data = match &parent.data {
            Data::Flat(at, map) => self.flat(*at, map, tag.unwrap_or(0), index)?,
            Data::Words(words) => {
                let payload = words.get(usize::from(tag.is_some())..).ok_or(Unavailable)?;
                if SlotBank::for_value(ty) == SlotBank::Ref {
                    Data::words(payload)?
                } else {
                    // Nested transport puts a direct scalar in the final lane.
                    let at = if tag.is_some() {
                        payload.len().checked_sub(1).ok_or(Unavailable)?
                    } else {
                        index
                    };
                    Data::Scalar(*payload.get(at).ok_or(Unavailable)?)
                }
            }
            Data::Ref(slot) => {
                let mut counts = [0; 2];
                for item in &items[..index] {
                    self.interrupt.check().map_err(|_| DebugError::StaleStop)?;
                    field_position(&mut counts, item);
                }
                let (bank, offset) = field_position(&mut counts, ty);
                let kind = tag.map_or(FieldTag::Tuple, FieldTag::Enum);
                // SAFETY: only the checked active case's rooted tail is borrowed.
                Data::returned(
                    unsafe { read_field(self.exec.heap, *slot, kind, bank, offset) }
                        .map_err(|_| Unavailable)?,
                )?
            }
            _ => return Err(Unavailable),
        };
        self.node(ty, data, None)
    }

    pub(super) fn summary(&self, node: &Node) -> Result<(String, String, usize, bool)> {
        let ty = type_label(&node.ty, 0)?;
        let indexed = matches!(node.ty.kind(), TyKind::Array(_));
        let Ok(children) = self.count(node) else {
            return Ok((ty, "<unavailable>".into(), 0, indexed));
        };
        let value = match (&node.data, node.ty.kind()) {
            (Data::Missing(reason), _) => reason.to_string(),
            (Data::Scalar(bits), TyKind::Builtin(kind)) => {
                let mut value = String::new();
                write_scalar(&mut value, *kind, *bits, true).map_err(|_| Unavailable)?;
                value
            }
            (Data::Text(text), _) => preview(text),
            (Data::Ref(slot), TyKind::Builtin(BuiltinType::String)) => {
                // SAFETY: only a checked live String reaches this branch.
                preview(unsafe { self.exec.heap.string(*slot) }.map_err(|_| Unavailable)?)
            }
            (_, TyKind::Enum(_)) => {
                let (layout, tag) = self.variant(node)?;
                let name = layout.variants[usize::from(tag)]
                    .declaration
                    .name()
                    .ok_or(Unavailable)?;
                label(name)?
            }
            (_, TyKind::Array(_)) => format!("[{children}]"),
            _ => ty.clone(),
        };
        Ok((ty, value, children, indexed))
    }
}

fn preview(text: &str) -> String {
    let end = text.floor_char_boundary(512);
    let mut out = format!("{:?}", &text[..end]);
    if end < text.len() {
        out.push('…');
    }
    out
}

fn type_label(ty: &Ty, depth: usize) -> Result<String> {
    match ty.kind() {
        TyKind::Builtin(_) => Ok(ty.display_name()),
        TyKind::Tuple(items) => Ok(format!("tuple({})", items.len())),
        TyKind::Array(element) if depth < 8 => Ok(format!("[{}]", type_label(element, depth + 1)?)),
        TyKind::Function { .. } => Ok("fn".into()),
        _ => label(
            ty.nominal_identity()
                .and_then(|(id, _)| id.name())
                .unwrap_or("…"),
        ),
    }
}
