//! Close the finite type graph of the emitted program. Template expansion
//! happens here, while the producer still has MIR and its checked selections.
use super::{Links, Scopes, interfaces::Entry, invalid};
use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::program::{
    CompactProgram, CompactVTable, ModuleRef,
    contract::{Key, Layout, Method, Row, ServiceRole, Shape, View, nominal},
};
use kagari_exec::{
    declarations::{
        TypeDef, TypeDefKind,
        native::{NativeStorageLayout, is_buffer_declaration},
    },
    exec_types::{PublicItem, type_contract},
    exports::TypeExport,
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
    updates::CallRequirement,
};
use kagari_types::{
    language::constructors::NativeTypeConstructor,
    scalar::BuiltinType,
    ty::{Ty, TyKind, substitution::TypeSubstitution},
    variant::VariantShape,
    visibility::Visibility,
};
use std::collections::{HashMap, HashSet, VecDeque};

pub(super) fn structure(mut layout: StructLayout, scopes: &Scopes) -> StructLayout {
    for field in &mut layout.fields {
        field.visibility = scopes.resolve(layout.declaration.module(), field.visibility);
    }
    layout
}

pub(super) fn enumeration(mut layout: EnumLayout) -> EnumLayout {
    for variant in &mut layout.variants {
        if let VariantShape::Named(labels) = &mut variant.shape {
            *labels = (0..variant.payload.len()).map(|i| i.to_string()).collect();
        }
    }
    layout
}

pub(super) fn declaration(ty: &Ty) -> Option<(&DefinitionId, &[Ty])> {
    match ty.kind() {
        TyKind::Host(item)
        | TyKind::Struct(item)
        | TyKind::ValueStruct(item)
        | TyKind::Enum(item)
        | TyKind::NativeObject(item)
        | TyKind::Trait(item) => Some((&item.declaration, &item.arguments)),
        _ => None,
    }
}

#[derive(Default)]
struct Types {
    pending: VecDeque<Ty>,
    seen: HashSet<Ty>,
}

enum ClosedLayout<'a> {
    Structure(&'a StructLayout),
    Enumeration(&'a EnumLayout),
}

impl Types {
    fn add(&mut self, ty: &Ty) {
        if self.seen.insert(ty.clone()) {
            self.pending.push_back(ty.clone());
        }
    }

    fn roots(
        &mut self,
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        for body in &program.functions {
            check_cancel(cancel)?;
            body.visit_types(&mut |ty| self.add(ty));
        }
        for module in &program.modules {
            check_cancel(cancel)?;
            module.visit_types(&mut |ty| self.add(ty));
        }
        if let Some(reload) = &program.reload {
            for key in reload.recipes.iter().flat_map(|r| &r.bindings) {
                check_cancel(cancel)?;
                for arg in &key.arguments {
                    self.add(arg);
                }
            }
        }
        Ok(())
    }
}

impl Links<'_> {
    fn type_def(&self, id: &DefinitionId) -> Option<&TypeDef> {
        let module = &self.mir.modules()[*self.modules.get(id.module())?];
        type_contract(&module.identity, &module.abi.public_items, id).or_else(|| {
            module
                .abi
                .private_types
                .iter()
                .chain(&module.external_types)
                .find(|t| t.declaration == *id)
                .map(|t| &t.definition)
        })
    }

    fn type_access(&self, id: &DefinitionId) -> Visibility {
        self.access
            .get(id)
            .copied()
            .unwrap_or(Visibility::PublicCrate)
    }

    fn public_roots(&self, types: &mut Types, cancel: &CancellationToken) -> Result<(), EmitError> {
        for module in self.mir.modules() {
            let root = DefinitionId::root(module.identity.clone())
                .map_err(|_| invalid(cancel, "module identity"))?;
            for item in &module.abi.public_items {
                check_cancel(cancel)?;
                let PublicItem::Type(def) = item else {
                    continue;
                };
                if !def.generic_params.is_empty() {
                    continue;
                }
                let id = root
                    .child(def.kind.definition_kind(), &def.name, 0)
                    .map_err(|_| invalid(cancel, "type identity"))?;
                let ty = match def.kind {
                    TypeDefKind::Struct => Ty::structure(nominal(&id, &[])),
                    TypeDefKind::ValueStruct => Ty::value_struct(nominal(&id, &[])),
                    TypeDefKind::Enum => Ty::enumeration(nominal(&id, &[])),
                    TypeDefKind::Host(_) => Ty::host(id),
                    TypeDefKind::NativeStorage(_) => Ty::native_object(nominal(&id, &[])),
                    TypeDefKind::Native(NativeTypeConstructor::String) => {
                        Ty::builtin(BuiltinType::String)
                    }
                    TypeDefKind::Native(NativeTypeConstructor::Range(kind)) => {
                        Ty::range(Box::new(Ty::builtin(BuiltinType::Unit)), kind)
                    }
                };
                types.add(&ty);
            }
        }
        for namespace in self.mir.exports().namespaces.values() {
            for export in namespace.types.values() {
                check_cancel(cancel)?;
                if let TypeExport::Closed(ty) = export {
                    types.add(ty)
                }
            }
        }
        Ok(())
    }

    pub(super) fn definitions(
        &self,
        program: &mut CompactProgram,
        roots: &[Ty],
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        let mut types = Types::default();
        // Preserve eliminated uses as roots. Nominal applications have a
        // layout or view row, so only structural types need an F6 reference.
        if let Some(reload) = &mut program.reload {
            for call in self.mir.update_evidence().preserved_calls() {
                check_cancel(cancel)?;
                if let CallRequirement::Layout(ty) = call {
                    types.add(ty);
                }
            }
            for ty in &types.pending {
                check_cancel(cancel)?;
                if declaration(ty).is_none() {
                    reload.extra_layouts.push(ty.clone());
                }
            }
        }
        types.roots(program, cancel)?;
        for ty in roots {
            check_cancel(cancel)?;
            types.add(ty);
        }
        self.public_roots(&mut types, cancel)?;
        let mut exact = HashMap::new();
        let mut dispatch = HashMap::new();

        for (owner, module) in program.modules.iter().enumerate() {
            let local = &self.layouts[owner];
            for &item in &local.closed_structs {
                check_cancel(cancel)?;
                let ty = item.application();
                types.add(&ty);
                exact.entry(ty).or_insert(ClosedLayout::Structure(item));
            }
            for &item in &local.closed_enums {
                check_cancel(cancel)?;
                let ty = item.application();
                types.add(&ty);
                exact.entry(ty).or_insert(ClosedLayout::Enumeration(item));
            }
            // Parent links target a supplier, never a later importing alias.
            for (index, table) in self.vtables[owner]
                .iter()
                .take(self.table_prefix(owner))
                .enumerate()
            {
                check_cancel(cancel)?;
                if let Entry::Installed(receiver, interface) = &table.entry
                    && let TyKind::Trait(view) = interface.kind()
                {
                    dispatch.insert(
                        (receiver.clone(), view.clone()),
                        Row::new(ModuleRef::new(owner), index),
                    );
                }
            }
            for (index, table) in module.vtables.iter().enumerate() {
                check_cancel(cancel)?;
                if let Some(def) = table.definition() {
                    let row = Row::new(ModuleRef::new(owner), self.table_prefix(owner) + index);
                    dispatch.insert((def.receiver.clone(), def.view.clone()), row);
                }
            }
        }
        while let Some(ty) = types.pending.pop_front() {
            check_cancel(cancel)?;
            if !ty.is_concrete() || !ty.within_wire_limits() {
                return Err(invalid(cancel, "unresolved Compact type"));
            }
            ty.for_each_child(|child| types.add(child));
            let Some((id, args)) = declaration(&ty) else {
                continue;
            };
            if self.base().is_some_and(|base| match ty.kind() {
                TyKind::Trait(view) => base.view(view).is_some(),
                _ => base.has_layout(&ty),
            }) {
                continue;
            }
            let owner = *self
                .modules
                .get(id.module())
                .ok_or_else(|| invalid(cancel, "nominal type owner"))?;
            let access = self.type_access(id);
            if let TyKind::Trait(item) = ty.kind() {
                let contract = self
                    .interface_trait(id)
                    .ok_or_else(|| invalid(cancel, "interface owner"))?;
                let view = self
                    .mir
                    .interface_view(item)
                    .ok_or_else(|| invalid(cancel, "missing closed interface view"))?;
                if view.slots.len() != contract.methods.len() {
                    return Err(invalid(cancel, "closed interface method count"));
                }
                let parents: Vec<_> = view.distinct_parents().cloned().collect();
                for parent in &parents {
                    types.add(&Ty::interface(parent.clone()));
                }
                let mut methods = Vec::with_capacity(view.slots.len());
                for (method, signature) in contract.methods.iter().zip(&view.slots) {
                    check_cancel(cancel)?;
                    for ty in signature.params.iter().chain([&signature.result]) {
                        types.add(ty);
                    }
                    methods.push(Method {
                        symbol: method.signature.name.clone(),
                        signature: signature.clone(),
                    });
                }
                program.modules[owner].interfaces.push(View {
                    access,
                    interface: item.clone(),
                    parents,
                    methods,
                });
            } else {
                let shape = match exact.remove(&ty) {
                    Some(ClosedLayout::Structure(layout)) => {
                        Shape::Structure(structure(layout.clone(), &self.scopes))
                    }
                    Some(ClosedLayout::Enumeration(layout)) => {
                        enum_shape(enumeration(layout.clone()))
                    }
                    None => self.shape(&ty, id, args, cancel)?,
                };
                match &shape {
                    Shape::Structure(layout) => {
                        for field in &layout.fields {
                            types.add(&field.ty)
                        }
                    }
                    Shape::Enumeration { layout, .. } => {
                        for payload in layout.variants.iter().flat_map(|v| &v.payload) {
                            types.add(payload)
                        }
                    }
                    Shape::Service { .. } => {}
                }
                program.modules[owner]
                    .layouts
                    .push(Layout { access, shape });
            }
        }
        for table in program.modules.iter_mut().flat_map(|m| &mut m.vtables) {
            check_cancel(cancel)?;
            if let CompactVTable::Definition(table) = table {
                let view = self
                    .mir
                    .interface_view(&table.view)
                    .ok_or_else(|| invalid(cancel, "missing dispatch view"))?;
                for parent in view.distinct_parents() {
                    let row = dispatch
                        .get(&(table.receiver.clone(), parent.clone()))
                        .ok_or_else(|| invalid(cancel, "missing concrete parent row"))?;
                    table.parents.push(*row);
                }
            }
        }
        Ok(())
    }

    fn shape(
        &self,
        ty: &Ty,
        id: &DefinitionId,
        args: &[Ty],
        cancel: &CancellationToken,
    ) -> Result<Shape, EmitError> {
        let invalid_shape = || invalid(cancel, "missing closed layout");
        if matches!(ty.kind(), TyKind::Host(_) | TyKind::NativeObject(_)) {
            let role = if matches!(ty.kind(), TyKind::Host(_)) {
                ServiceRole::Host
            } else if is_buffer_declaration(id) {
                ServiceRole::Storage
            } else {
                match NativeStorageLayout::from_definition(id) {
                    NativeStorageLayout::Future => ServiceRole::Future,
                    NativeStorageLayout::Task => ServiceRole::Task,
                    _ => ServiceRole::Traced,
                }
            };
            let binding = Key {
                owner: id.module().clone(),
                symbol: id.name().ok_or_else(invalid_shape)?.to_string(),
                arguments: args.to_vec(),
            };
            return Ok(Shape::Service {
                ty: ty.clone(),
                role,
                binding,
            });
        }
        let def = self.type_def(id).ok_or_else(invalid_shape)?;
        let substitution = TypeSubstitution::for_owner(id, args);
        let apply = |ty: &Ty| substitution.apply(ty, cancel).map_err(|_| invalid_shape());
        let child = |kind, name: &str| id.child(kind, name, 0).map_err(|_| invalid_shape());
        match def.kind {
            TypeDefKind::Struct | TypeDefKind::ValueStruct => {
                let fields = def
                    .fields
                    .iter()
                    .map(|f| {
                        Ok(StructFieldLayout {
                            declaration: child(DefinitionKind::Field, &f.name)?,
                            name: f.name.clone(),
                            ty: apply(&f.ty)?,
                            mutable: f.mutable,
                            visibility: self.scopes.resolve(id.module(), f.visibility),
                        })
                    })
                    .collect::<Result<_, EmitError>>()?;
                Ok(Shape::Structure(StructLayout {
                    is_value: def.kind == TypeDefKind::ValueStruct,
                    declaration: id.clone(),
                    arguments: args.to_vec(),
                    fields,
                }))
            }
            TypeDefKind::Enum => {
                let variants = def
                    .variants
                    .iter()
                    .map(|v| {
                        Ok(EnumVariantLayout {
                            declaration: child(DefinitionKind::Variant, &v.name)?,
                            shape: v.shape.clone(),
                            payload: v.payload.iter().map(apply).collect::<Result<Vec<_>, _>>()?,
                        })
                    })
                    .collect::<Result<_, EmitError>>()?;
                Ok(enum_shape(enumeration(EnumLayout {
                    declaration: id.clone(),
                    arguments: args.to_vec(),
                    variants,
                })))
            }
            _ => Err(invalid_shape()),
        }
    }
}

fn enum_shape(layout: EnumLayout) -> Shape {
    let units = layout
        .variants
        .iter()
        .map(|v| v.payload.is_empty() && v.shape == VariantShape::Positional)
        .collect();
    Shape::Enumeration { layout, units }
}
