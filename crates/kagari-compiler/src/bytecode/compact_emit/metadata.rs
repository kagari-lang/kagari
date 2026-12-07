use crate::bytecode::compact_emit::{EmitError, FunctionError, check_cancel, check_limit};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_bytecode::{
    compact::{
        program::{CompactModule, Origin, TypedConstant},
        word::EncodeError,
    },
    program::ModuleRef,
};
use kagari_exec::{
    decode_limits::{MAX_FUNCTIONS, MAX_MODULES},
    ids::FunctionRef,
    source::{AuthoredDeclaration, manifest::SourceManifest},
    statics::StaticDescriptor,
};
use kagari_mir::{
    function::MirFunction, ids::InstanceId, program::VerifiedMirProgram, verify::VerifiedMirModule,
};
use kagari_types::callable::Signature;
use std::collections::HashMap;

pub(super) struct Links<'a> {
    pub(super) mir: &'a VerifiedMirProgram,
    modules: HashMap<&'a ModuleIdentity, usize>,
    starts: Vec<usize>,
}

impl<'a> Links<'a> {
    pub(super) fn new(
        mir: &'a VerifiedMirProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        check_limit(mir.modules().len(), MAX_MODULES, "compact modules")?;
        let mut modules = HashMap::new();
        let mut starts = Vec::new();
        let mut next = 0;
        for (index, module) in mir.modules().iter().enumerate() {
            check_cancel(cancel)?;
            modules.insert(&module.identity, index);
            starts.push(next);
            next += module.functions.len();
            check_limit(next, MAX_FUNCTIONS, "compact global functions")?;
        }
        Ok(Self {
            mir,
            modules,
            starts,
        })
    }

    pub(super) fn module_ref(&self, identity: &ModuleIdentity) -> ModuleRef {
        ModuleRef::new(self.modules[identity])
    }

    pub(super) fn function_ref(&self, module: usize, function: InstanceId) -> FunctionRef {
        FunctionRef::new(self.starts[module] + function.index())
    }

    pub(super) fn module(
        &self,
        module: &VerifiedMirModule,
        constants: Vec<TypedConstant>,
        cancel: &CancellationToken,
    ) -> Result<CompactModule, EmitError> {
        if !module.interface_instances.is_empty() {
            return Err(EmitError::UnsupportedMetadata(
                "executable interface tables",
            ));
        }
        let mut statics = Vec::new();
        for slot in &module.module_slots {
            check_cancel(cancel)?;
            statics.push(StaticDescriptor {
                contract: slot.contract.clone(),
                initializer: self
                    .function_ref(self.modules[&slot.contract.supplier], slot.initializer),
            });
        }
        Ok(CompactModule {
            identity: module.identity.clone(),
            dependencies: module
                .dependencies
                .iter()
                .map(|id| self.module_ref(id))
                .collect(),
            contract: module.abi.clone(),
            external_types: module.external_types.clone(),
            structures: module.structures.clone(),
            enumerations: module.enumerations.clone(),
            constants,
            statics,
            vtables: vec![],
            native_imports: module.native_targets.clone(),
            host_fields: vec![],
        })
    }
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
        check_limit(self.values.len(), 0xff_ffff, "compact constant index")?;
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
