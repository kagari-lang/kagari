//! Compile intrinsic protocol evidence into ordinary verified interface call bridges.

use crate::source::lower::{
    MirLoweringError,
    debug::capture_origin,
    instances::{InstancePlanner, InterfaceBridgeRequest},
    value_types::verify_exact_types,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    declarations::{FnDecl, callable::CallableImplementation},
    exec_types::{ConcreteFunctionIdentity, InterfaceTable, ModuleContract, PublicItem},
    slots::SemanticSlots,
    updates::BodyClassification,
};

use kagari_mir::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope, MirLocalDebugInfo},
    function::{BasicBlock, MirFunction, MirLocal, MirParameter, MirTemp},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{CallTarget, Instruction, MirValue, OperationResult, Terminator},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    language::Protocol,
    ty::Ty,
};

/// Wrappers are not planner slots. Their IDs are tail-relative until a snapshot.
#[derive(Default)]
pub(super) struct InterfaceBridges {
    pub functions: Vec<MirFunction>,
    /// A retained request still has a debug placement, but no authored use site.
    pub authored: Vec<bool>,
    pub processed: usize,
}

pub(super) struct PreparedBridge {
    request: InterfaceBridgeRequest,
    methods: Vec<PreparedMethod>,
}

struct PreparedMethod {
    member: DefinitionId,
    name: String,
    target: InstanceId,
}

struct MethodTarget {
    params: Vec<Param>,
    result_type: Ty,
    callee: CallTarget,
}

impl InterfaceBridges {
    /// Prepare dependencies before the caller drains newly admitted planner bodies.
    pub fn prepare(
        &self,
        planner: &mut InstancePlanner<'_>,
    ) -> Result<Option<PreparedBridge>, MirLoweringError> {
        let Some(request) = planner.interface_bridges.get(self.processed).cloned() else {
            return Ok(None);
        };
        let contract = planner
            .module_catalog
            .trait_(&request.interface.declaration)
            .ok_or(MirLoweringError::MissingBinding("interface bridge trait"))?;
        let mut methods = Vec::new();
        planner.span_origin = request.origin.clone();
        let protocol = Protocol::from_definition(&request.interface.declaration).ok_or(
            MirLoweringError::MissingBinding("intrinsic interface protocol"),
        )?;
        for method in &contract.methods {
            planner.check()?;
            methods.push(PreparedMethod {
                member: method.id.clone(),
                name: method.name.clone(),
                target: planner.enqueue_selected_protocol(
                    protocol,
                    &request.receiver,
                    &request.interface,
                    request.span,
                )?,
            });
        }
        planner.span_origin = None;
        Ok(Some(PreparedBridge { request, methods }))
    }

    pub fn emit(
        &mut self,
        planner: &mut InstancePlanner<'_>,
        abi: &mut ModuleContract,
        functions: &[MirFunction],
        classifications: &mut Vec<(ConcreteFunctionIdentity, BodyClassification)>,
        prepared: PreparedBridge,
    ) -> Result<(), MirLoweringError> {
        planner.check()?;
        let PreparedBridge {
            request,
            methods: prepared_methods,
        } = prepared;
        let InterfaceBridgeRequest {
            origin,
            key,
            ref receiver,
            ref interface,
            span,
        } = request;
        planner.span_origin = origin;
        let origin = planner
            .span_origin
            .as_ref()
            .unwrap_or_else(|| planner.owner_identity())
            .clone();
        let contract = planner
            .module_catalog
            .trait_(&interface.declaration)
            .ok_or(MirLoweringError::MissingBinding("interface bridge trait"))?;
        let mut methods = Vec::new();
        for method in prepared_methods {
            planner.check()?;
            let instance = key
                .wrapper(&method.member)
                .ok_or(MirLoweringError::MissingBinding("bridge wrapper placement"))?;
            let MethodTarget {
                params,
                result_type,
                callee,
            } = resolve_target(method.target, functions)?;
            methods.push(FnDecl {
                host_policy: None,
                method_policy: Default::default(),
                implementation: CallableImplementation::Script,
                signature: FnSignatureCore {
                    name: method.name.clone(),
                    generic_params: Vec::new(),
                    bounds: Vec::new(),
                    params: params.clone(),
                    return_type: result_type.clone(),
                },
            });
            let mut instructions = Vec::new();
            let mut temps = Vec::new();
            let mut arguments = Vec::new();
            for (index, param) in params.iter().enumerate() {
                let value = MirValue {
                    temp: TempId::new(index),
                    ty: semantic_representation(&param.ty),
                };
                temps.push(MirTemp { ty: value.ty });
                instructions.push(Instruction::LoadLocal {
                    dst: value,
                    local: LocalId::new(index),
                });
                arguments.push(value);
            }
            let return_type = semantic_representation(&result_type);
            let (dst, terminator) = if result_type.is_never() {
                (OperationResult::Diverges, Terminator::Unreachable)
            } else if return_type == ValueType::Unit {
                (OperationResult::DiscardUnit, Terminator::Return(None))
            } else {
                let result = MirValue {
                    temp: TempId::new(temps.len()),
                    ty: return_type,
                };
                temps.push(MirTemp { ty: return_type });
                (
                    OperationResult::Value(result),
                    Terminator::Return(Some(result)),
                )
            };
            instructions.push(Instruction::Call {
                dst,
                callee,
                args: arguments.into(),
            });
            let count = instructions.len();
            let effects = instructions
                .iter()
                .fold(terminator.effects(), |effects, instruction| {
                    effects.union(instruction.effects())
                });
            for _ in 0..=count {
                planner.charge_instruction(span);
            }
            planner.check()?;
            let mut function = MirFunction {
                semantic: SemanticSlots {
                    protocol_adapter: None,
                    params: params
                        .iter()
                        .enumerate()
                        .map(|(i, p)| (i, p.ty.clone()))
                        .collect(),
                    locals: params
                        .iter()
                        .enumerate()
                        .map(|(i, p)| (i, p.ty.clone()))
                        .collect(),
                    result: Some(result_type.clone()),
                    registers: params
                        .iter()
                        .map(|p| p.ty.clone())
                        .chain(dst.value().map(|_| result_type.clone()))
                        .enumerate()
                        .collect(),
                },
                carriers: Default::default(),
                id: InstanceId::new(self.functions.len()),
                instance,
                name: format!(
                    "$intrinsic-interface#{}::{}",
                    self.functions.len(),
                    method.name
                ),
                params: params
                    .iter()
                    .enumerate()
                    .map(|(index, param)| MirParameter {
                        name: param.name.clone(),
                        ty: semantic_representation(&param.ty),
                        local: LocalId::new(index),
                    })
                    .collect(),
                return_type,
                locals: params
                    .iter()
                    .map(|param| MirLocal {
                        name: param.name.clone(),
                        ty: semantic_representation(&param.ty),
                    })
                    .collect(),
                temps,
                blocks: vec![BasicBlock {
                    parameters: Vec::new(),
                    edge_arguments: Default::default(),
                    instructions,
                    instruction_spans: vec![span; count],
                    instruction_scopes: vec![0; count],
                    terminator: Some(terminator),
                    terminator_span: Some(span),
                    terminator_scope: Some(0),
                }],
                entry: BlockId::new(0),
                effects,
                debug: MirFunctionDebugMetadata {
                    source: None,
                    source_module: Some(origin.clone()),
                    source_span: span,
                    statement_spans: Vec::new(),
                    locals: params
                        .iter()
                        .enumerate()
                        .map(|(index, param)| MirLocalDebugInfo {
                            local: LocalId::new(index),
                            name: param.name.clone(),
                            span,
                            ty: semantic_representation(&param.ty),
                            is_parameter: true,
                        })
                        .collect(),
                    captured_bindings: Vec::new(),
                    lexical_scopes: vec![MirLexicalScope {
                        parent: None,
                        local: None,
                    }],
                },
            };
            verify_exact_types(&function, &planner.options.cancel)?;
            function.debug.source = capture_origin(
                &function,
                Some(planner.source_module(&origin)?.source()),
                &planner.options.cancel,
            )?;
            classifications.push((
                function.instance.clone(),
                BodyClassification::IntrinsicAdapter(function.instance.clone()),
            ));
            #[cfg(test)]
            crate::source::work_metrics::body();
            self.authored.push(planner.span_origin.is_some());
            self.functions.push(function);
        }
        abi.public_items
            .push(PublicItem::InterfaceTable(Box::new(InterfaceTable {
                method_origins: Vec::new(),
                associated_type_families: Vec::new(),
                associated_consts: Vec::new(),
                key,
                name: format!(
                    "{} as {}",
                    receiver.display_name(),
                    contract.declaration.name
                ),
                generic_params: Vec::new(),
                bounds: Vec::new(),
                trait_type: Ty::interface(planner.encode_nominal(interface)),
                for_type: planner.encode_type(receiver),
                methods,
            })));
        self.processed += 1;
        planner.span_origin = None;
        Ok(())
    }
}

fn resolve_target(
    target: InstanceId,
    functions: &[MirFunction],
) -> Result<MethodTarget, MirLoweringError> {
    let function = functions
        .get(target.index())
        .ok_or(MirLoweringError::MissingBinding(
            "prepared intrinsic interface method",
        ))?;
    let params = function
        .semantic
        .params
        .values()
        .enumerate()
        .map(|(index, ty)| Param {
            name: if index == 0 {
                "self".into()
            } else {
                format!("arg_{index}")
            },
            mutable: false,
            ty: ty.clone(),
        })
        .collect();
    Ok(MethodTarget {
        params,
        result_type: function
            .semantic
            .result
            .clone()
            .ok_or(MirLoweringError::MissingBinding("intrinsic result"))?,
        callee: CallTarget::Function(target),
    })
}
