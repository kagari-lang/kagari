mod interfaces;

use crate::bytecode::compact_emit::{EmitError, FunctionError, check_cancel, check_limit};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_bytecode::{
    compact::{
        program::{CompactModule, CompactVTable, Origin, TypedConstant},
        word::EncodeError,
    },
    program::ModuleRef,
};
use kagari_exec::{
    declarations::{FieldDef, TypeDeclaration, host::HostFieldRef},
    decode_limits::{MAX_FUNCTIONS, MAX_MODULES, MAX_TABLE_RECORDS},
    exec_types::{ClosureKind, ConcreteFunctionIdentity, GeneratedEntry},
    ids::FunctionRef,
    layout::{EnumLayout, StructLayout},
    native_import::{NativeImport, foundation::FoundationNative},
    source::{AuthoredDeclaration, manifest::SourceManifest},
    statics::StaticDescriptor,
};
use kagari_mir::{
    function::MirFunction,
    ids::InstanceId,
    instruction::{CallTarget, Instruction},
    program::VerifiedMirProgram,
    verify::VerifiedMirModule,
};
use kagari_types::{
    callable::Signature,
    language::binding::result_declaration,
    ty::{NominalTy, Ty},
};
use std::collections::HashMap;

type LayoutIndices<'a> = HashMap<(&'a DefinitionId, &'a [Ty]), usize>;

#[derive(Default)]
struct Layouts<'a> {
    structures: LayoutIndices<'a>,
    enumerations: LayoutIndices<'a>,
    closed_enums: Vec<&'a EnumLayout>,
}

struct NativeImports<'a> {
    values: Vec<NativeImport>,
    indices: HashMap<&'a ConcreteFunctionIdentity, usize>,
}

pub(super) struct Links<'a> {
    pub(super) mir: &'a VerifiedMirProgram,
    modules: HashMap<&'a ModuleIdentity, usize>,
    starts: Vec<usize>,
    layouts: Vec<Layouts<'a>>,
    captures: Vec<Vec<Option<usize>>>,
    natives: Vec<NativeImports<'a>>,

    vtables: Vec<Vec<CompactVTable>>,
}

impl<'a> Links<'a> {
    pub(super) fn new(
        mir: &'a VerifiedMirProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        check_limit(mir.modules().len(), MAX_MODULES, "compact modules")?;
        let mut modules = HashMap::new();
        let mut starts = Vec::new();
        let mut layouts = Vec::new();
        let mut captures = Vec::new();
        let mut natives = Vec::new();
        let mut next = 0;
        for (index, module) in mir.modules().iter().enumerate() {
            check_cancel(cancel)?;
            modules.insert(&module.identity, index);
            starts.push(next);
            next += module.functions.len();
            check_limit(next, MAX_FUNCTIONS, "compact global functions")?;
            let mut local = Layouts::default();
            for (index, layout) in module.structures.iter().enumerate() {
                check_cancel(cancel)?;
                local
                    .structures
                    .insert((&layout.declaration, &layout.arguments), index);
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

        let mut links = Self {
            mir,
            modules,
            starts,
            layouts,
            captures,
            natives,

            vtables: Vec::with_capacity(mir.modules().len()),
        };
        for module in mir.modules() {
            links.vtables.push(links.project_vtables(module, cancel)?);
        }
        Ok(links)
    }

    pub(super) fn module_ref(&self, identity: &ModuleIdentity) -> ModuleRef {
        ModuleRef::new(self.modules[identity])
    }

    pub(super) fn function_ref(&self, module: usize, function: InstanceId) -> FunctionRef {
        FunctionRef::new(self.starts[module] + function.index())
    }

    pub(super) fn capture_count(&self, module: usize, body: &MirFunction) -> Option<usize> {
        match body.instance.generated.as_deref() {
            None if !body.effects.may_suspend => Some(0),
            Some(GeneratedEntry::AsyncResume { factory })
                if body.effects.may_suspend
                    && factory.generated.is_none()
                    && factory.named_declaration().is_some() =>
            {
                Some(0)
            }
            Some(GeneratedEntry::Closure {
                kind: ClosureKind::Sync,
                ..
            }) => self.captures[module][body.id.index()],
            _ => None,
        }
    }

    pub(super) fn structure(
        &self,
        module: usize,
        ty: &NominalTy,
    ) -> Option<(usize, &'a StructLayout)> {
        if !ty.associated_types.is_empty() {
            return None;
        }
        let index = *self.layouts[module]
            .structures
            .get(&(&ty.declaration, ty.arguments.as_slice()))?;
        Some((index, &self.mir.modules()[module].structures[index]))
    }

    pub(super) fn enumeration(
        &self,
        module: usize,
        ty: &NominalTy,
    ) -> Option<(usize, &'a EnumLayout)> {
        if !ty.associated_types.is_empty() {
            return None;
        }
        let index = *self.layouts[module]
            .enumerations
            .get(&(&ty.declaration, ty.arguments.as_slice()))?;
        Some((index, self.layouts[module].closed_enums[index]))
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
        for slot in &module.module_slots {
            check_cancel(cancel)?;
            statics.push(StaticDescriptor {
                contract: slot.contract.clone(),
                initializer: self
                    .function_ref(self.modules[&slot.contract.supplier], slot.initializer),
            });
        }
        let index = self.modules[&module.identity];
        Ok(CompactModule {
            identity: module.identity.clone(),
            dependencies: module
                .dependencies
                .iter()
                .filter(|id| *id != &module.identity)
                .map(|id| self.module_ref(id))
                .collect(),
            contract: module.abi.clone(),
            external_types: module.external_types.clone(),
            structures: module.structures.clone(),
            enumerations: self.layouts[index]
                .closed_enums
                .iter()
                .map(|layout| (*layout).clone())
                .collect(),
            constants: tables.constants.finish(),
            statics,
            vtables: self.vtables[index].clone(),
            native_imports: self.natives[index].values.clone(),
            host_fields: tables.host_fields,
        })
    }
}

fn native_imports<'a>(
    module: &'a VerifiedMirModule,
    cancel: &CancellationToken,
) -> Result<NativeImports<'a>, EmitError> {
    let mut imports = module.native_targets.clone();
    let mut indices: HashMap<_, _> = module
        .native_targets
        .iter()
        .enumerate()
        .map(|(index, import)| (&import.instance, index))
        .collect();
    if &module.identity != result_declaration().module() {
        return Ok(NativeImports {
            values: imports,
            indices,
        });
    }
    // Sealed direct native calls own their applications. Some applications are
    // present only at the instruction, not in MIR's native-target inventory.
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
                    && matches!(
                        FoundationNative::for_id(&import.instance.declaration),
                        Some(
                            FoundationNative::MakeErrResidual | FoundationNative::ForwardErrOrigin
                        )
                    )
                    && FoundationNative::import_allowed(import, &module.identity)
                {
                    if let Some(&index) = indices.get(&import.instance) {
                        if &imports[index] != import.as_ref() {
                            return Err(EmitError::UnsupportedMetadata(
                                "conflicting Result origin native import",
                            ));
                        }
                    } else {
                        indices.insert(&import.instance, imports.len());
                        imports.push(import.as_ref().clone());
                    }
                }
            }
        }
    }
    Ok(NativeImports {
        values: imports,
        indices,
    })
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
            host_schemas,
            host_fields: vec![],
            host_field_ids: HashMap::new(),
        })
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
            self.values.len() + 1,
            MAX_TABLE_RECORDS,
            "compact constants",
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
    documents: HashMap<(&'a ModuleIdentity, &'a str), (u32, u64)>,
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

    pub(super) fn function(&self, function: &MirFunction) -> Result<FunctionOrigin, FunctionError> {
        let Some(manifest) = self.manifest else {
            return Ok(FunctionOrigin::Synthetic);
        };
        let anchor = function
            .instance
            .enclosing_declaration()
            .and_then(|id| self.anchors.get(id));
        let file = if let Some(source) = &function.debug.source {
            let owner = function
                .debug
                .source_module
                .as_ref()
                .unwrap_or_else(|| function.instance.declaration.module());
            self.documents
                .get(&(owner, source.uri.as_str()))
                .filter(|(_, len)| *len == source.byte_len as u64)
                .map(|(file, _)| *file)
                .ok_or(FunctionError::SourceOrigin)?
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
        Ok(FunctionOrigin::Source {
            file,
            allowed: anchor.map_or_else(
                || Span::new(0, manifest.documents[file as usize].byte_length as usize),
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
