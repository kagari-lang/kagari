use crate::source::{
    admission::CheckedModule,
    elaborate::model::CheckedBody,
    lower::{
        MirLoweringError,
        debug::capture_origin,
        instances::{Instance, InstancePlanner, limit_diagnostic},
        value_types::{slot_representation, verify_exact_types},
    },
};
use kagari_base::span::Span;
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    effects::EffectSet,
};
use kagari_hir::hir::ids::{LocalId as HirLocalId, ParamId};
use kagari_mir::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{
        BasicBlock, MirCarrier, MirFunction, MirLocal, MirParameter, MirTemp, ParameterBuffer,
    },
    ids::{BlockId, LocalId, TempId},
    instruction::{Instruction, MirValue, Terminator},
    verify::{MirVerificationError, MirVerificationErrorKind},
};
use kagari_sema::{
    aggregates::CatalogView,
    compile_input::body::bindings::BindingId,
    semantic::signatures::{TypedFunction, TypedParameter},
    typeck::GenericBounds,
};
use kagari_source::source::SourceFile;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::collections::HashMap;

/// Executable signature independent of whether the authored body is a function or static.
pub(super) struct LoweringSignature {
    pub name: String,
    pub params: Vec<TypedParameter>,
    pub return_type: Ty,
    pub bounds: GenericBounds,
}

impl From<&TypedFunction> for LoweringSignature {
    fn from(function: &TypedFunction) -> Self {
        Self {
            name: function.name.clone(),
            params: function.params.to_vec(),
            return_type: function.return_type.clone(),
            bounds: function.bounds.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum LoopExit {
    Value,
    Discard,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LoopScope {
    pub(super) break_block: BlockId,
    pub(super) continue_block: BlockId,
    pub(super) exit: LoopExit,
    pub(super) reachable: bool,
}

pub(crate) struct FunctionLowerer<'a, 'p> {
    pub(crate) catalog: &'p CatalogView<'a>,
    pub(crate) source: &'a SourceFile,
    /// Generated adapters have no authored operation tree.
    pub(crate) body: Option<CheckedBody>,
    pub(crate) instance: Instance,
    pub(crate) implementation_bounds: GenericBounds,
    pub(crate) planner: &'p mut InstancePlanner<'a>,
    pub(crate) function: MirFunction,
    pub(crate) current_block: BlockId,

    pub(crate) params: HashMap<ParamId, LocalId>,
    pub(crate) locals: HashMap<HirLocalId, LocalId>,
    pub(super) loops: Vec<LoopScope>,
    pub(crate) effects: EffectSet,
    pub(crate) current_scope: usize,
    current_debug_span: Option<Span>,
}

impl<'a, 'p> FunctionLowerer<'a, 'p> {
    pub(crate) fn new(
        module: &'a CheckedModule<'a>,
        catalog: &'p CatalogView<'a>,
        signature: &LoweringSignature,
        body: Option<CheckedBody>,
        instance: Instance,
        planner: &'p mut InstancePlanner<'a>,
    ) -> Result<Self, MirLoweringError> {
        if body.as_ref().is_some_and(|body| {
            Some(body.key.owner) != instance.body.owner() || module.body(body.key).is_none()
        }) {
            return Err(MirLoweringError::MissingBinding(
                "expanded body belongs to another instance owner",
            ));
        }
        let entry = BlockId::new(0);
        let span = instance.body.diagnostic_span(module);
        let identity = instance.lower(planner.catalog, planner.options, span)?;
        let concrete = |ty: &Ty| planner.concrete_argument(ty, &instance.substitution, span);
        let result = concrete(&signature.return_type)?;
        let mut function = MirFunction {
            semantic: Default::default(),
            carriers: Default::default(),
            id: instance.id,
            instance: identity,
            name: if instance.key.arguments.is_empty() {
                signature.name.clone()
            } else {
                format!("{}#{}", signature.name, instance.id.index())
            },
            params: ParameterBuffer::with_capacity(signature.params.len()),
            return_type: semantic_representation(&result),
            locals: Vec::new(),
            temps: Vec::new(),
            blocks: vec![BasicBlock {
                parameters: Vec::new(),
                edge_arguments: Default::default(),
                instructions: Vec::new(),
                instruction_spans: Vec::new(),
                instruction_scopes: Vec::new(),
                terminator: None,
                terminator_span: None,
                terminator_scope: None,
            }],
            entry,
            effects: EffectSet::default(),
            debug: MirFunctionDebugMetadata {
                source: None,
                source_module: Some(module.source().module_identity().clone()),
                source_span: span,
                statement_spans: Vec::new(),
                locals: Vec::new(),
                captured_bindings: Vec::new(),
                lexical_scopes: vec![MirLexicalScope {
                    parent: None,
                    local: None,
                }],
            },
        };

        let input = instance
            .body
            .owner()
            .and_then(|owner| module.body_for(owner));
        function.semantic.result = Some(planner.encode_type(&result));
        let mut params = HashMap::new();
        for (index, param) in signature.params.iter().enumerate() {
            let argument = concrete(&param.ty)?;
            let ty = semantic_representation(&argument);
            let encoded = planner.encode_type(&argument);
            function.semantic.params.insert(index, encoded.clone());
            function.semantic.locals.insert(index, encoded);
            let local = LocalId::new(function.locals.len());
            function.locals.push(MirLocal {
                name: param.name.clone(),
                ty,
            });
            let binding = input
                .and_then(|input| input.binding(BindingId::Parameter(param.id)))
                .ok_or(MirLoweringError::MissingBinding("parameter source binding"))?;
            function.debug.locals.push(MirLocalDebugInfo {
                local,
                name: binding.name.to_owned(),
                span: binding.span,
                ty,
                is_parameter: true,
                mutable: binding.writeability.is_var(),
            });
            function.params.push(MirParameter {
                name: param.name.clone(),
                ty,
                local,
            });
            params.insert(param.id, local);
        }

        let scope_bounds = if instance.closure.is_some() {
            instance
                .body
                .function()
                .and_then(|id| module.environment().signatures().function(id))
                .map_or(&signature.bounds, |function| &function.bounds)
        } else {
            &signature.bounds
        };
        let implementation_bounds =
            planner.implementation_bounds(scope_bounds, &instance.substitution)?;
        Ok(Self {
            catalog,
            source: module.source(),
            body,
            instance,
            implementation_bounds,
            planner,
            function,
            current_block: entry,

            params,
            locals: HashMap::new(),
            loops: Vec::new(),
            effects: EffectSet::default(),
            current_scope: 0,
            current_debug_span: None,
        })
    }

    /// Authored operations are absent only for planner-generated adapter recipes.
    pub(crate) fn source_body(&self) -> &CheckedBody {
        self.body
            .as_ref()
            .expect("authored operation lowering requires a source body")
    }

    pub(crate) fn semantic_type(&self, ty: &Ty) -> Result<Ty, MirLoweringError> {
        let concrete =
            self.planner
                .argument(ty, &self.instance.substitution, self.operation_span())?;
        Ok(self.planner.encode_type(&concrete))
    }

    pub(crate) fn finish(mut self) -> Result<MirFunction, MirLoweringError> {
        verify_exact_types(&self.function, &self.planner.options.cancel)?;
        self.function.blocks.shrink_to_fit();
        self.function.effects = self.effects;
        self.function
            .debug
            .statement_spans
            .sort_unstable_by_key(|span| (span.start, span.end));
        self.function.debug.statement_spans.dedup();

        self.function.debug.source = capture_origin(
            &self.function,
            Some(self.source),
            &self.planner.options.cancel,
        )?;
        Ok(self.function)
    }

    pub(crate) fn new_block(&mut self) -> BlockId {
        let id = BlockId::new(self.function.blocks.len());
        self.function.blocks.push(BasicBlock {
            parameters: Vec::new(),
            edge_arguments: Default::default(),
            instructions: Vec::new(),
            instruction_spans: Vec::new(),
            instruction_scopes: Vec::new(),
            terminator: None,
            terminator_span: None,
            terminator_scope: None,
        });
        id
    }

    pub(crate) fn switch_to_block(&mut self, block: BlockId) {
        self.current_block = block;
    }

    pub(crate) fn current_block_terminated(&self) -> bool {
        self.function.blocks[self.current_block.index()]
            .terminator
            .is_some()
    }

    pub(crate) fn emit(&mut self, instruction: Instruction) {
        if self.planner.check().is_err() {
            return;
        }
        self.effects = self.effects.union(instruction.effects());
        let block = &mut self.function.blocks[self.current_block.index()];
        assert!(
            block.terminator.is_none(),
            "cannot extend a terminated MIR block"
        );
        block
            .instruction_spans
            .push(self.current_debug_span.unwrap_or_default());
        block.instruction_scopes.push(self.current_scope);
        block.instructions.push(instruction);
    }

    pub(crate) fn set_terminator(&mut self, terminator: Terminator) {
        if self.planner.check().is_err() {
            return;
        }
        self.effects = self.effects.union(terminator.effects());
        let block = &mut self.function.blocks[self.current_block.index()];
        assert!(
            block.terminator.is_none(),
            "cannot extend a terminated MIR block"
        );
        // No further emission can extend this block. Release growth slack
        // before retaining its three aligned columns through demand closure.
        block.instructions.shrink_to_fit();
        block.instruction_spans.shrink_to_fit();
        block.instruction_scopes.shrink_to_fit();
        block.terminator = Some(terminator);
        block.terminator_span = self.current_debug_span;
        block.terminator_scope = Some(self.current_scope);
    }

    pub(crate) fn introduce_debug_local(&mut self, local: LocalId) {
        let scope = self.function.debug.lexical_scopes.len();
        self.function.debug.lexical_scopes.push(MirLexicalScope {
            parent: Some(self.current_scope),
            local: Some(local),
        });
        self.current_scope = scope;
    }

    /// Pass already evaluated values to the destination's ordered SSA parameters.
    pub(crate) fn jump_with_arguments(&mut self, target: BlockId, values: &[(MirValue, MirValue)]) {
        if values.is_empty() {
            self.set_terminator(Terminator::Jump(target));
            return;
        }
        self.set_terminator(Terminator::Jump(target));
        if self.planner.check().is_err() {
            return;
        }
        let mut values = values.to_vec();
        values.sort_unstable_by_key(|(parameter, _)| parameter.temp.index());
        let parameters = &mut self.function.blocks[target.index()].parameters;
        if parameters.is_empty() {
            parameters.extend(values.iter().map(|&(parameter, _)| parameter));
        }
        debug_assert!(
            parameters
                .iter()
                .copied()
                .eq(values.iter().map(|&(parameter, _)| parameter))
        );
        self.function.blocks[self.current_block.index()].edge_arguments[0] =
            values.into_iter().map(|(_, argument)| argument).collect();
    }

    pub(crate) fn alloc_temp(&mut self, semantic: Ty) -> Result<MirValue, MirLoweringError> {
        self.alloc_carried_temp(semantic, None)
    }

    pub(crate) fn alloc_builtin(&mut self, ty: BuiltinType) -> Result<MirValue, MirLoweringError> {
        self.alloc_temp(Ty::builtin(ty))
    }

    pub(crate) fn alloc_carried_temp(
        &mut self,
        semantic: Ty,
        carrier: Option<MirCarrier>,
    ) -> Result<MirValue, MirLoweringError> {
        let index = self.function.temps.len();
        if index >= u32::MAX as usize {
            return Err(MirLoweringError::diagnostic(limit_diagnostic(
                "MIR temporaries",
                u32::MAX as usize,
                self.operation_span(),
            )));
        }
        self.function
            .temps
            .try_reserve(1)
            .map_err(|_| MirVerificationError {
                function: Some(self.function.id),
                block: Some(self.current_block),
                instruction: None,
                span: Some(self.operation_span()),
                kind: MirVerificationErrorKind::Allocation,
            })?;
        let id = TempId::new(index);
        let ty = slot_representation(&semantic, carrier);
        self.function.temps.push(MirTemp { ty });
        self.function
            .semantic
            .registers
            .insert(id.index(), semantic);
        if let Some(carrier) = carrier {
            self.function.carriers.registers.insert(id.index(), carrier);
        }
        Ok(MirValue { temp: id, ty })
    }

    pub(crate) fn alloc_local(
        &mut self,
        name: String,
        semantic: Ty,
        span: Span,
        mutable: bool,
        carrier: Option<MirCarrier>,
    ) -> LocalId {
        let ty = slot_representation(&semantic, carrier);
        let id = LocalId::new(self.function.locals.len());
        self.function.locals.push(MirLocal {
            name: name.clone(),
            ty,
        });
        self.function.debug.locals.push(MirLocalDebugInfo {
            local: id,
            name,
            span,
            ty,
            is_parameter: false,
            mutable,
        });
        self.function.semantic.locals.insert(id.index(), semantic);
        if let Some(carrier) = carrier {
            self.function.carriers.locals.insert(id.index(), carrier);
        }
        id
    }

    pub(crate) fn add_parameter(
        &mut self,
        name: String,
        semantic: Ty,
        span: Span,
        mutable: bool,
        carrier: Option<MirCarrier>,
    ) -> LocalId {
        let local = self.alloc_local(name.clone(), semantic.clone(), span, mutable, carrier);
        self.function.debug.locals[local.index()].is_parameter = true;
        self.function
            .semantic
            .params
            .insert(self.function.params.len(), semantic);
        self.function.params.push(MirParameter {
            name,
            ty: self.function.locals[local.index()].ty,
            local,
        });
        local
    }

    pub(crate) fn with_debug_span<R>(&mut self, span: Span, f: impl FnOnce(&mut Self) -> R) -> R {
        let previous = self.current_debug_span.replace(span);
        let result = f(self);
        self.current_debug_span = previous;
        result
    }

    pub(super) fn operation_span(&self) -> Span {
        self.current_debug_span
            .unwrap_or(self.function.debug.source_span)
    }

    pub(crate) fn value_type(&self, ty: &Ty) -> Result<ValueType, MirLoweringError> {
        self.planner
            .value_type(ty, &self.instance.substitution, self.operation_span())
    }
}
