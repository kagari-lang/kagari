mod changes;
mod definitions;
mod dependencies;
mod exports;
mod interfaces;
mod publication;

use self::{changes::Delta, interfaces::Entry};
use crate::bytecode::{
    compact_emit::{EmitError, FunctionError, check_cancel, check_limit},
    symbols::Symbols,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_bytecode::{
    patch::Directory,
    program::{
        CompactModule, CompactProgram, CompactTarget, CompactVTable, ModuleRef, Origin,
        TypedConstant,
        contract::{BodyRole, HostField, Native, Row, Static},
        sections::{Diagnostics, Document},
    },
    word::EncodeError,
};
use kagari_exec::{
    declarations::{
        FieldDef, TypeDeclaration, callable::CallableImplementation, host::HostFieldRef,
    },
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication,
        bridges::InterfaceTableKey,
    },
    ids::FunctionRef,
    layout::{EnumLayout, StructLayout},
    native_import::NativeImport,
    source::{AuthoredDeclaration, manifest::SourceManifest},
    updates::CallRequirement,
};
use kagari_mir::{
    function::MirFunction,
    ids::InstanceId,
    instruction::{CallTarget, Instruction},
    program::MirChanges,
    verify::VerifiedMirModule,
};
use kagari_types::{
    callable::Signature,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};
use std::collections::{HashMap, HashSet};

type LayoutIndices<'a> = HashMap<(&'a DefinitionId, &'a [Ty]), usize>;

#[derive(Default)]
struct Layouts<'a> {
    structures: LayoutIndices<'a>,
    enumerations: LayoutIndices<'a>,
    closed_structs: Vec<&'a StructLayout>,
    closed_enums: Vec<&'a EnumLayout>,
}

struct NativeImports<'a> {
    values: Vec<NativeImport>,
    indices: HashMap<&'a ConcreteFunctionIdentity, usize>,
}

impl<'a> NativeImports<'a> {
    fn insert(&mut self, import: &'a NativeImport) -> Result<(), EmitError> {
        if let Some(&index) = self.indices.get(&import.instance) {
            if &self.values[index] != import {
                return Err(EmitError::UnsupportedMetadata(
                    "conflicting compact native import",
                ));
            }
        } else {
            check_limit(
                self.values.len() + 1,
                usize::from(u16::MAX),
                "compact module native imports",
            )?;
            self.indices.insert(&import.instance, self.values.len());
            self.values.push(import.clone());
        }
        Ok(())
    }
}

pub(super) struct Links<'a> {
    pub(super) mir: &'a MirChanges,
    delta: Option<Delta<'a>>,
    local_grants: HashMap<&'a DefinitionId, Vec<FunctionRef>>,
    modules: HashMap<&'a ModuleIdentity, usize>,
    functions: Vec<Vec<FunctionRef>>,
    // The next global slot on entering each module, before wrapper sharing.
    pub(super) first_slots: Vec<usize>,
    layouts: Vec<Layouts<'a>>,
    captures: Vec<Vec<Option<usize>>>,
    natives: Vec<NativeImports<'a>>,

    vtables: Vec<Vec<interfaces::ApplicationTable>>,
    suppliers: HashMap<InterfaceTableApplication, Row>,
    scopes: Scopes,
    symbols: Symbols,
    access: HashMap<DefinitionId, Visibility>,
    default_sources: HashMap<&'a DefinitionId, &'a DefinitionId>,
}

impl<'a> Links<'a> {
    pub(super) fn new(
        mir: &'a MirChanges,
        base: Option<&'a Directory>,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        check_limit(
            mir.modules().len(),
            u32::MAX as usize,
            "compact module count",
        )?;
        let mut scopes = Scopes::default();
        let mut modules = HashMap::new();
        let mut functions = Vec::new();
        let mut first_slots = Vec::with_capacity(mir.modules().len() + 1);
        let mut wrappers = HashMap::new();
        let mut layouts = Vec::new();
        let mut captures = Vec::new();
        let mut natives = Vec::new();
        let mut next = 0;
        for (index, module) in mir.modules().iter().enumerate() {
            check_cancel(cancel)?;
            if let Some(base) = base {
                if base.is_parent(&module.identity) {
                    scopes.parents.insert(module.identity.clone());
                }
            } else {
                let mut parent = module.identity.parent();
                while let Some(id) = parent {
                    if !scopes.parents.insert(id.clone()) {
                        break;
                    }
                    parent = id.parent();
                }
            }
            modules.insert(&module.identity, index);
            first_slots.push(next);
            let mut local_functions = Vec::with_capacity(module.functions.len());
            for body in &module.functions {
                check_cancel(cancel)?;
                // Intrinsic wrappers implement the same language operation
                // independent of their requesting MIR module. Share the slot
                // as well as the dispatch row, including direct references.
                let id = if let Some(GeneratedEntry::BridgeWrapper(wrapper)) =
                    body.instance.generated.as_deref()
                    && let InterfaceTableKey::Intrinsic(key) = &wrapper.table
                {
                    let identity = (&key.receiver, &key.interface, &wrapper.member);
                    *wrappers.entry(identity).or_insert(FunctionRef::new(next))
                } else {
                    FunctionRef::new(next)
                };
                if id.index() == next {
                    next = next
                        .checked_add(1)
                        .ok_or_else(|| invalid(cancel, "compact function count"))?;
                    check_limit(next, u32::MAX as usize, "compact function count")?;
                }
                local_functions.push(id);
            }
            functions.push(local_functions);
            let mut local = Layouts::default();
            for layout in &module.structures {
                check_cancel(cancel)?;
                if layout.arguments.iter().all(Ty::is_concrete) {
                    local.structures.insert(
                        (&layout.declaration, &layout.arguments),
                        local.closed_structs.len(),
                    );
                    local.closed_structs.push(layout);
                }
            }
            for layout in &module.enumerations {
                check_cancel(cancel)?;
                // Open enum schemas are declaration templates, not instruction layouts.
                if layout.arguments.iter().all(Ty::is_concrete) {
                    local.enumerations.insert(
                        (&layout.declaration, &layout.arguments),
                        local.closed_enums.len(),
                    );
                    local.closed_enums.push(layout);
                }
            }
            layouts.push(local);
            captures.push(closure_captures(module, cancel)?);
            natives.push(native_imports(module, cancel)?);
        }
        first_slots.push(next);
        // MIR preserves exact call requirements even if optimization removed
        // their last instruction. Those witnesses do not create new call sites.
        let evidence = mir.update_evidence();
        for call in evidence.preserved_calls() {
            check_cancel(cancel)?;
            if let CallRequirement::Native(witness) = call {
                let owner =
                    modules
                        .get(&witness.importer)
                        .ok_or(EmitError::UnsupportedMetadata(
                            "compact native witness owner",
                        ))?;
                natives[*owner].insert(&witness.import)?;
            }
        }

        let mut links = Self {
            mir,
            delta: base.map(|base| Delta::new(base, mir, next)),
            local_grants: HashMap::new(),
            modules,
            functions,
            first_slots,
            layouts,
            captures,
            natives,

            suppliers: HashMap::new(),
            vtables: Vec::with_capacity(mir.modules().len()),
            symbols: Symbols::new(
                mir.modules().iter().flat_map(|m| &m.abi.named_declarations),
                cancel,
            )
            .map_err(|_| invalid(cancel, "unstable application owner"))?,
            access: exports::access(mir, &scopes, cancel)?,
            scopes,
            default_sources: interfaces::default_sources(mir, cancel)?,
        };
        links.prepare_cells(cancel)?;
        links.prepare_imports(cancel)?;
        links.vtables = links.project_vtables(cancel)?;
        links.prepare_tables(cancel)?;
        Ok(links)
    }

    pub(super) fn module_ref(&self, identity: &ModuleIdentity) -> ModuleRef {
        ModuleRef::new(self.modules[identity])
    }

    pub(super) fn function_ref(&self, module: usize, function: InstanceId) -> FunctionRef {
        self.functions[module][function.index()]
    }

    pub(super) fn capture_count(&self, module: usize, body: &MirFunction) -> Option<usize> {
        match body.instance.generated.as_deref() {
            None | Some(GeneratedEntry::RelocatedLocal { .. }) if !body.effects.may_suspend => {
                Some(0)
            }
            Some(GeneratedEntry::ProtocolHelper(_))
                if !body.effects.may_suspend
                    && body.semantic.protocol_adapter_valid(Some(&body.instance)) =>
            {
                Some(0)
            }
            Some(GeneratedEntry::BridgeWrapper(_)) if !body.effects.may_suspend => Some(0),
            Some(GeneratedEntry::AsyncResume { factory }) if body.effects.may_suspend => {
                if factory.named_declaration().is_some() {
                    Some(0)
                } else {
                    self.captures[module][body.id.index()]
                }
            }
            Some(GeneratedEntry::Closure {
                kind: ClosureKind::AsyncBlock,
                ..
            }) if body.effects.may_suspend => Some(body.params.len()),
            Some(entry) if entry.is_lexical_callable() && !body.effects.may_suspend => {
                self.captures[module][body.id.index()]
            }
            _ => None,
        }
    }

    pub(super) fn structure(&self, module: usize, ty: &NominalTy) -> Option<&'a StructLayout> {
        if !ty.associated_types.is_empty() {
            return None;
        }
        let index = *self.layouts[module]
            .structures
            .get(&(&ty.declaration, ty.arguments.as_slice()))?;
        Some(self.layouts[module].closed_structs[index])
    }

    pub(super) fn enumeration(&self, module: usize, ty: &NominalTy) -> Option<&'a EnumLayout> {
        if !ty.associated_types.is_empty() {
            return None;
        }
        let index = *self.layouts[module]
            .enumerations
            .get(&(&ty.declaration, ty.arguments.as_slice()))?;
        Some(self.layouts[module].closed_enums[index])
    }

    pub(super) fn native_import(&self, module: usize, import: &NativeImport) -> Option<usize> {
        let table = &self.natives[module];
        let &index = table.indices.get(&import.instance)?;
        (&table.values[index] == import).then_some(index)
    }

    pub(super) fn module(
        &self,
        module: &VerifiedMirModule,
        tables: ModuleTables<'_>,
        cancel: &CancellationToken,
    ) -> Result<CompactModule, EmitError> {
        let mut statics = Vec::new();
        let index = self.modules[&module.identity];
        for (slot_id, slot) in module.module_slots.iter().enumerate() {
            check_cancel(cancel)?;
            if self.cell_reference(index, slot_id) {
                continue;
            }
            let mut contract = slot.contract.clone();
            let initializer = self.function_ref(self.modules[&contract.supplier], slot.initializer);
            let permitted = if let Some(owner) = contract.local_owner() {
                let mut permitted = vec![initializer];
                for &id in self.local_grants.get(owner).into_iter().flatten() {
                    check_cancel(cancel)?;
                    if id != initializer {
                        permitted.push(id);
                    }
                }
                Some(permitted)
            } else {
                contract.visibility = self.scopes.resolve(&contract.supplier, contract.visibility);
                None
            };
            contract.declaration = self
                .symbols
                .definition(&contract.declaration)
                .map_err(|_| invalid(cancel, "static name"))?;
            statics.push(Static {
                contract,
                initializer,
                permitted,
                arguments: vec![],
            });
        }
        let mut host_fields = Vec::with_capacity(tables.host_fields.len());
        for reference in &tables.host_fields {
            check_cancel(cancel)?;
            let field = tables
                .host_field(reference)
                .ok_or_else(|| invalid(cancel, "unresolved Host field"))?;
            host_fields.push(HostField {
                owner: Ty::host(reference.owner().clone()),
                binding: field.name.as_str().into(),
                ty: field.ty.clone(),
                read: field.host_policy.is_some_and(|p| p.readable),
                write: field.mutable,
            });
        }
        let vtables = self.vtables[index]
            .iter()
            .skip(self.table_prefix(index))
            .map(|table| match &table.entry {
                Entry::Definition(def) => Ok(CompactVTable::Definition(def.clone())),
                Entry::Alias => self.table(&table.application).map(CompactVTable::Alias),
                Entry::Installed(..) => unreachable!("installed table prefix"),
            })
            .collect::<Result<_, _>>()?;
        let native_imports = self.natives[index]
            .values
            .iter()
            .skip(self.import_prefix(index))
            .map(|import| self.native(index, import, cancel))
            .collect::<Result<_, _>>()?;
        Ok(CompactModule {
            realization_of: self
                .base()
                .and_then(|base| base.realization(&module.identity))
                .cloned(),
            identity: module.identity.clone(),
            // A sparse MIR retains source edges to unchanged modules with
            // no local ordinal. Only participating endpoints can form a
            // patch-local edge. Full MIR admission requires every endpoint.
            dependencies: module
                .dependencies
                .iter()
                .filter(|id| *id != &module.identity)
                .filter_map(|id| self.modules.get(id).copied().map(ModuleRef::new))
                .collect(),
            layouts: vec![],
            interfaces: vec![],
            exports: vec![],
            structures: tables.structures.values,
            enumerations: tables.enumerations.values,
            constants: tables.constants.finish(),
            statics,
            vtables,
            native_imports,
            host_fields,
        })
    }
}

fn invalid(cancel: &CancellationToken, name: &'static str) -> EmitError {
    check_cancel(cancel)
        .err()
        .unwrap_or(EmitError::UnsupportedMetadata(name))
}

// An ordinary source-private name can be used in descendants. A Compact
// owner-only grant is reserved for lexical bodies and function-local cells.
/// Source permits access from descendants. The portable access lattice
/// has just owner, package and public. Leaf-private items stay owner-only.
#[derive(Default)]
struct Scopes {
    parents: HashSet<ModuleIdentity>,
}

impl Scopes {
    fn resolve(&self, owner: &ModuleIdentity, visibility: Visibility) -> Visibility {
        match visibility {
            Visibility::Private if !self.parents.contains(owner) => Visibility::Private,
            Visibility::Public => Visibility::Public,
            _ => Visibility::PublicCrate,
        }
    }
}

impl Links<'_> {
    pub(super) fn symbol(
        &self,
        id: &ConcreteFunctionIdentity,
        cancel: &CancellationToken,
    ) -> Result<ConcreteFunctionIdentity, EmitError> {
        self.symbols
            .function(id, cancel)
            .map_err(|_| invalid(cancel, "application symbol"))
    }

    pub(super) fn role(&self, id: &ConcreteFunctionIdentity) -> BodyRole {
        match id.generated.as_deref() {
            Some(entry) if entry.is_future_body() => BodyRole::Resume,
            Some(entry) if entry.is_lexical_callable() => BodyRole::Captured,
            Some(GeneratedEntry::ProtocolHelper(_)) => BodyRole::Helper,
            None if id.declaration.kind() == Some(DefinitionKind::Static) => BodyRole::Initializer,
            _ => BodyRole::Ordinary,
        }
    }

    pub(super) fn body_access(&self, id: &ConcreteFunctionIdentity) -> Visibility {
        if self.role(id) != BodyRole::Ordinary {
            return Visibility::Private;
        }
        if id.generated.is_some() {
            return Visibility::Public;
        }
        self.access
            .get(&id.declaration)
            .copied()
            .unwrap_or(Visibility::PublicCrate)
    }

    fn table(&self, app: &InterfaceTableApplication) -> Result<Row, EmitError> {
        if let Some(&row) = self.suppliers.get(app) {
            return Ok(row);
        }
        let owner = self.module_ref(app.key.module());
        self.vtable_index(owner.index(), app)
            .map(|index| Row::new(owner, index))
            .ok_or(EmitError::UnsupportedMetadata("missing dispatch table"))
    }

    fn native(
        &self,
        module: usize,
        import: &NativeImport,
        cancel: &CancellationToken,
    ) -> Result<Native, EmitError> {
        let mut callbacks = Vec::with_capacity(import.callables.len());
        for callback in &import.callables {
            check_cancel(cancel)?;
            let key = &callback.instance;
            let target = match &callback.implementation {
                CallableImplementation::Script => {
                    Some(CompactTarget::Function(self.script_ref(key, cancel)?))
                }
                CallableImplementation::Native(binding) => [module, self.modules[key.module()]]
                    .into_iter()
                    .find_map(|owner| {
                        let local = &self.natives[owner];
                        let index = *local.indices.get(key)?;
                        (local.values[index].binding == *binding)
                            .then(|| CompactTarget::Native(Row::new(ModuleRef::new(owner), index)))
                    }),
                CallableImplementation::Required => None,
            }
            .ok_or_else(|| invalid(cancel, "missing concrete Native callback"))?;
            callbacks.push(target);
        }
        Ok(Native {
            instance: changes::import_key(import),
            access: self
                .access
                .get(&import.instance.declaration)
                .copied()
                .unwrap_or(Visibility::PublicCrate),
            signature: import.signature.clone(),
            receiver_access: import.receiver_access,
            callbacks,
            result_adapter: import
                .result_adapter
                .as_ref()
                .map(|a| self.table(&a.implementation))
                .transpose()?,
        })
    }

    pub(super) fn diagnostics(&self) -> Result<Option<Diagnostics>, EmitError> {
        let Some(manifest) = &self.mir.update_evidence().source_manifest else {
            return Ok(None);
        };
        let mut documents = Vec::new();
        for doc in &manifest.documents {
            documents.push(Document {
                uri: doc.uri.clone(),
                byte_length: doc.byte_length,
                fingerprint: doc.fingerprint,
            });
        }
        Ok(Some(Diagnostics { documents }))
    }

    pub(super) fn close(
        &mut self,
        program: &mut CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        self.publish(program, cancel)?;
        self.members(program, cancel)?;
        self.definitions(program, cancel)?;
        self.exports(program, cancel)?;
        if self.delta.is_none() {
            self.dependencies(program, &[], cancel)?;
        }
        Ok(())
    }
}

fn native_imports<'a>(
    module: &'a VerifiedMirModule,
    cancel: &CancellationToken,
) -> Result<NativeImports<'a>, EmitError> {
    let mut imports = NativeImports {
        values: Vec::new(),
        indices: HashMap::new(),
    };
    for import in &module.native_targets {
        check_cancel(cancel)?;
        imports.insert(import)?;
    }
    // Sealed direct calls can carry an application absent from the target
    // inventory. Preserve its full ordered callback selection, not just the ABI.
    for function in &module.functions {
        check_cancel(cancel)?;
        for (_, block) in function.emission_order() {
            check_cancel(cancel)?;
            for instruction in &block.instructions {
                check_cancel(cancel)?;
                if let Instruction::Call {
                    callee: CallTarget::Native(import),
                    ..
                } = instruction
                {
                    imports.insert(import)?;
                }
            }
        }
    }
    Ok(imports)
}

fn closure_captures(
    module: &VerifiedMirModule,
    cancel: &CancellationToken,
) -> Result<Vec<Option<usize>>, EmitError> {
    let mut counts = vec![None; module.functions.len()];
    for creator in &module.functions {
        check_cancel(cancel)?;
        for (_, block) in creator.emission_order() {
            check_cancel(cancel)?;
            for op in &block.instructions {
                check_cancel(cancel)?;
                if let Instruction::MakeClosure {
                    function, captures, ..
                } = op
                {
                    let count = &mut counts[function.index()];
                    if count.is_some_and(|count| count != captures.len()) {
                        return Err(EmitError::UnsupportedMetadata(
                            "inconsistent closure capture counts",
                        ));
                    }
                    *count = Some(captures.len());
                }
            }
        }
    }
    // An async closure's resume receives its factory's lexical prefix followed
    // by the call arguments. The MakeFuture operands include both.
    let mut factories = HashMap::new();
    for body in &module.functions {
        check_cancel(cancel)?;
        if matches!(
            body.instance.generated.as_deref(),
            Some(GeneratedEntry::Closure {
                kind: ClosureKind::AsyncFactory,
                ..
            })
        ) && let Some(count) = counts[body.id.index()]
        {
            factories.insert(&body.instance, count);
        }
    }
    for body in &module.functions {
        check_cancel(cancel)?;
        if let Some(GeneratedEntry::AsyncResume { factory }) = body.instance.generated.as_deref()
            && let Some(&count) = factories.get(factory.as_ref())
        {
            counts[body.id.index()] = Some(count);
        }
    }
    Ok(counts)
}

pub(super) fn signature(function: &MirFunction) -> Signature {
    Signature {
        params: (0..function.params.len())
            .map(|i| function.semantic.params[&i].clone())
            .collect(),
        result: function
            .semantic
            .result
            .clone()
            .expect("sealed result type"),
    }
}

pub(super) struct ModuleTables<'a> {
    pub(super) constants: Constants,
    pub(super) foreign: HashSet<FunctionRef>,
    structures: LayoutOperands<'a>,
    enumerations: LayoutOperands<'a>,
    host_schemas: HashMap<&'a DefinitionId, &'a TypeDeclaration>,
    host_fields: Vec<HostFieldRef>,
    host_field_ids: HashMap<HostFieldRef, u32>,
}

impl<'a> ModuleTables<'a> {
    pub(super) fn new(
        module: &'a VerifiedMirModule,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        let mut host_schemas = HashMap::new();
        for schema in &module.external_types {
            check_cancel(cancel)?;
            host_schemas.insert(&schema.declaration, schema);
        }
        Ok(Self {
            constants: Constants::default(),
            foreign: HashSet::new(),
            structures: LayoutOperands::default(),
            enumerations: LayoutOperands::default(),
            host_schemas,
            host_fields: vec![],
            host_field_ids: HashMap::new(),
        })
    }

    pub(super) fn intern_structure(
        &mut self,
        layout: &'a StructLayout,
    ) -> Result<u32, EncodeError> {
        self.structures.intern(
            &layout.declaration,
            &layout.arguments,
            || layout.application(),
            "compact module struct operands",
        )
    }

    pub(super) fn intern_enumeration(
        &mut self,
        layout: &'a EnumLayout,
    ) -> Result<u32, EncodeError> {
        self.enumerations.intern(
            &layout.declaration,
            &layout.arguments,
            || layout.application(),
            "compact module enum operands",
        )
    }

    pub(super) fn host_field(&self, reference: &HostFieldRef) -> Option<&'a FieldDef> {
        reference
            .resolve(self.host_schemas.get(reference.owner())?)
            .ok()
    }

    pub(super) fn intern_host_field(
        &mut self,
        reference: &HostFieldRef,
    ) -> Result<u32, EncodeError> {
        if let Some(&id) = self.host_field_ids.get(reference) {
            return Ok(id);
        }
        let index = self.host_fields.len();
        check_limit(index + 1, u16::MAX as usize, "compact Host fields")?;
        self.host_fields.push(reference.clone());
        self.host_field_ids.insert(reference.clone(), index as u32);
        Ok(index as u32)
    }
}

/// Only addressed shapes occupy a module's narrow instruction operand space.
#[derive(Default)]
struct LayoutOperands<'a> {
    indices: LayoutIndices<'a>,
    values: Vec<Ty>,
}

impl<'a> LayoutOperands<'a> {
    fn intern(
        &mut self,
        declaration: &'a DefinitionId,
        arguments: &'a [Ty],
        construct: impl FnOnce() -> Ty,
        resource: &'static str,
    ) -> Result<u32, EncodeError> {
        if let Some(&index) = self.indices.get(&(declaration, arguments)) {
            return Ok(index as u32);
        }
        let index = self.values.len();
        check_limit(index + 1, u16::MAX as usize, resource)?;
        self.values.push(construct());
        self.indices.insert((declaration, arguments), index);
        Ok(index as u32)
    }
}

#[derive(Default)]
pub(super) struct Constants {
    values: Vec<TypedConstant>,
    ids: HashMap<TypedConstant, u32>,
}

impl Constants {
    pub(super) fn insert(&mut self, value: TypedConstant) -> Result<u32, EncodeError> {
        if let Some(&id) = self.ids.get(&value) {
            return Ok(id);
        }
        check_limit(
            self.values.len(),
            u32::MAX as usize - 1,
            "compact constant count",
        )?;
        let id = self.values.len() as u32;
        self.ids.insert(value.clone(), id);
        self.values.push(value);
        Ok(id)
    }

    pub(super) fn finish(self) -> Vec<TypedConstant> {
        self.values
    }
}

pub(super) struct Origins<'a> {
    manifest: Option<&'a SourceManifest>,
    documents: HashMap<(&'a ModuleIdentity, &'a str), (u32, u32)>,
    anchors: HashMap<&'a DefinitionId, &'a AuthoredDeclaration>,
}

impl<'a> Origins<'a> {
    pub(super) fn new(
        manifest: Option<&'a SourceManifest>,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        let mut documents = HashMap::new();
        let mut anchors = HashMap::new();
        if let Some(manifest) = manifest {
            for (file, document) in manifest.documents.iter().enumerate() {
                for module in &document.modules {
                    check_cancel(cancel)?;
                    documents.insert(
                        (module, document.uri.as_str()),
                        (file as u32, document.byte_length),
                    );
                }
            }
            for anchor in &manifest.declarations {
                check_cancel(cancel)?;
                anchors.insert(&anchor.declaration, anchor);
            }
        }
        Ok(Self {
            manifest,
            documents,
            anchors,
        })
    }

    pub(super) fn function(
        &self,
        function: &MirFunction,
        authored: Option<&DefinitionId>,
    ) -> Result<FunctionOrigin, FunctionError> {
        let Some(manifest) = self.manifest else {
            return Ok(FunctionOrigin::Synthetic);
        };
        let anchor = authored.and_then(|id| self.anchors.get(id));
        let shared = matches!(
            function.instance.generated.as_deref(),
            Some(GeneratedEntry::ProtocolHelper(_) | GeneratedEntry::BridgeWrapper(_))
        );
        let file = if let Some(source) = &function.debug.source {
            let owner = function
                .debug
                .source_module
                .as_ref()
                .unwrap_or_else(|| function.instance.declaration.module());
            match self.documents.get(&(owner, source.uri.as_str())) {
                Some((file, len)) if *len as usize == source.byte_len => *file,
                // A sparse manifest includes authored declarations. A shared
                // helper can be the sole emitted code in its placement.
                None if shared && authored.is_none() => return Ok(FunctionOrigin::Synthetic),
                _ => return Err(FunctionError::SourceOrigin),
            }
        } else if let Some(anchor) = anchor {
            return Ok(FunctionOrigin::Source {
                file: anchor.document,
                allowed: anchor.range,
            });
        } else {
            return Ok(FunctionOrigin::Synthetic);
        };
        if anchor.is_some_and(|anchor| anchor.document != file) {
            return Err(FunctionError::SourceOrigin);
        }
        // Shared helpers have no authored body. Their first request can come
        // from a default method defined outside the helper's placement.
        let document = &manifest.documents[file as usize];
        if shared
            && self
                .documents
                .get(&(function.instance.module(), document.uri.as_str()))
                .is_none_or(|(owner_file, _)| *owner_file != file)
        {
            return Ok(FunctionOrigin::Synthetic);
        }
        Ok(FunctionOrigin::Source {
            file,
            allowed: anchor.map_or_else(
                || Span::new(0, document.byte_length as usize),
                |anchor| anchor.range,
            ),
        })
    }
}

pub(super) enum FunctionOrigin {
    Synthetic,

    Source { file: u32, allowed: Span },
}

impl FunctionOrigin {
    pub(super) fn at(&self, span: Span) -> Result<Origin, FunctionError> {
        let (file, span) = match *self {
            Self::Synthetic => return Ok(Origin::Synthetic),

            Self::Source { file, allowed } => {
                // Compiler-generated points can have the synthetic zero span.
                let span = if span == Span::default() && allowed.start > 0 {
                    Span::new(allowed.start, allowed.start)
                } else if allowed.start <= span.start && span.end <= allowed.end {
                    span
                } else {
                    return Err(FunctionError::SourceOrigin);
                };
                (file, span)
            }
        };
        Ok(Origin::Source {
            file,
            span: span.start as u32..span.end as u32,
        })
    }
}
