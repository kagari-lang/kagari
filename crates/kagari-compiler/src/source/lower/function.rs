use self::reuse::Query as MirQuery;
use crate::source::{
    admission::CheckedModule,
    elaborate::build::Builder,
    lower::{
        MirLoweringError,
        completion::Completion::Normal,
        instances::{Instance, InstancePlanner},
        state::{FunctionLowerer, LoweringSignature},
    },
};
use kagari_exec::{
    builtin_bridges::RuntimePrimitive,
    exec_types::{GeneratedEntry, bridges::ProtocolHelper},
};
use kagari_hir::hir::{ids::ExprId, item::function::Function};
use kagari_mir::{
    debug::MirCapturedBindingDebugInfo,
    function::{MirCarrier, MirFunction},
    instruction::Terminator,
};
use kagari_sema::{
    aggregates::CatalogView,
    compile_input::body::{BodyRoot, bindings::BindingId},
    language::semantics::{ProtocolSemantics, callable_signature, ordering_type},
};
use kagari_types::{
    language::{Protocol, operation::NativeCallableRequirement},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::iter;

mod reuse;

fn completed_output(future: &Ty) -> Result<Ty, MirLoweringError> {
    let TyKind::NativeObject(nominal) = future.kind() else {
        return Err(MirLoweringError::MissingBinding("checked Future result"));
    };
    nominal
        .arguments
        .first()
        .cloned()
        .ok_or(MirLoweringError::MissingBinding("checked Future output"))
}

pub(crate) fn lower_callable<'a>(
    module: &'a CheckedModule<'a>,
    catalog: &CatalogView<'a>,
    instance: Instance,
    planner: &mut InstancePlanner<'a>,
) -> Result<MirFunction, MirLoweringError> {
    let body = instance.callable.clone().expect("callable adapter");
    let Some(TyKind::Function { params, result }) =
        (callable_signature(&body.interface)).map(Ty::into_kind)
    else {
        return Err(MirLoweringError::MissingBinding(
            "callable adapter signature",
        ));
    };
    let typed = LoweringSignature {
        bounds: Default::default(),
        name: "$callable".into(),
        params: Default::default(),
        return_type: *result,
    };
    let mut lowerer = FunctionLowerer::new(module, catalog, &typed, None, instance, planner)?;
    lowerer.function.name = typed.name;
    lowerer.function.debug.source_span = body.span;
    for (index, ty) in iter::once(&body.receiver).chain(params.iter()).enumerate() {
        let name = if index == 0 {
            "receiver".into()
        } else {
            format!("arg_{}", index - 1)
        };
        lowerer.add_parameter(name, lowerer.semantic_type(ty)?, body.span, None);
    }
    if lowerer.close_impossible_entry() {
        return lowerer.finish();
    }
    let values = lowerer.load_parameters()?;
    let result = lowerer.with_debug_span(body.span, |lowerer| {
        let packed = lowerer.pack_arguments(values[1..].iter().copied().collect())?;
        lowerer.lower_applied_method(
            body.interface,
            body.receiver,
            &lowerer.protocol_method(Protocol::Fn, 0)?,
            &[],
            &[values[0], packed],
            &lowerer.return_demand(),
        )
    })?;
    if let Normal(value) = result {
        lowerer.set_terminator(Terminator::Return(value));
    }
    lowerer.planner.check()?;
    lowerer.finish()
}

pub(crate) fn lower_protocol<'a>(
    module: &'a CheckedModule<'a>,
    catalog: &CatalogView<'a>,
    instance: Instance,
    planner: &mut InstancePlanner<'a>,
) -> Result<MirFunction, MirLoweringError> {
    let (protocol, receiver) = instance.protocol.clone().expect("protocol instance");
    let arithmetic = matches!(
        protocol,
        Protocol::Neg
            | Protocol::Add
            | Protocol::Sub
            | Protocol::Mul
            | Protocol::Div
            | Protocol::Rem
    );
    let binary = matches!(
        protocol,
        Protocol::PartialEq | Protocol::Ord | Protocol::PartialOrd | Protocol::Fn
    ) || (arithmetic && protocol.binary_operator());
    // Arithmetic markers must retain the selected application, including an
    // omitted Output binding, rather than reconstruct a stronger intrinsic view.
    let interface = match instance.key.generated.as_deref() {
        Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
            interface: Some(interface),
            ..
        })) => (interface).clone(),
        _ if arithmetic => {
            return Err(MirLoweringError::MissingBinding(
                "primitive arithmetic adapter interface",
            ));
        }
        _ => protocol
            .nominal(planner.catalog)
            .expect("registered protocol identity"),
    };
    let adapter_result = if matches!(protocol, Protocol::Iterator | Protocol::Fn) {
        Some(planner.protocol_adapter_result(&interface, &receiver)?)
    } else {
        None
    };
    let typed = LoweringSignature {
        bounds: Default::default(),
        name: String::new(),
        params: Default::default(),
        return_type: match protocol {
            Protocol::Iterator | Protocol::Fn => adapter_result.expect("protocol result"),
            Protocol::Neg
            | Protocol::Add
            | Protocol::Sub
            | Protocol::Mul
            | Protocol::Div
            | Protocol::Rem
            | Protocol::From => receiver.clone(),
            Protocol::PartialOrd => ordering_type(planner.catalog, true),
            Protocol::Ord => ordering_type(planner.catalog, false),
            _ => Ty::builtin(match protocol {
                Protocol::PartialEq => BuiltinType::Bool,
                Protocol::Hash => BuiltinType::I64,
                Protocol::Debug | Protocol::Display => BuiltinType::String,
                _ => return Err(MirLoweringError::MissingBinding("closed protocol adapter")),
            }),
        },
    };

    let mut lowerer = FunctionLowerer::new(module, catalog, &typed, None, instance, planner)?;
    let member_name = match protocol {
        Protocol::Iterator => "next",
        Protocol::PartialEq => "eq",
        Protocol::Ord => "cmp",
        Protocol::PartialOrd => "partial_cmp",
        Protocol::Fn => "call",
        Protocol::From => "from",
        Protocol::Neg => "neg",
        Protocol::Add => "add",
        Protocol::Sub => "sub",
        Protocol::Mul => "mul",
        Protocol::Div => "div",
        Protocol::Rem => "rem",
        Protocol::Hash => "hash",
        Protocol::Debug => "debug",
        Protocol::Display => "display",
        _ => unreachable!("checked adapter kind"),
    };
    let member = lowerer
        .planner
        .catalog
        .trait_(&interface.declaration)
        .and_then(|signature| {
            signature
                .methods
                .iter()
                .find(|method| method.name == member_name)
        })
        .ok_or(MirLoweringError::MissingBinding("protocol member"))?
        .id
        .clone();
    let required = NativeCallableRequirement {
        receiver: lowerer.planner.encode_type(&receiver),
        interface: lowerer.planner.encode_nominal(&interface),
        member,
        arguments: vec![],
    };
    // Direct derived equality also works without an installed protocol contract.
    // Only a checked, declared implicit application can be selected by native code.
    if lowerer
        .planner
        .has_protocol_application(&required, &receiver, &interface)?
    {
        lowerer.function.semantic.protocol_adapter = Some(required.clone());
    }
    lowerer.function.name = format!(
        "$derived_{}_{}",
        protocol.name(),
        lowerer.function.id.index()
    );
    for index in 0..if binary { 2 } else { 1 } {
        let parameter = if protocol == Protocol::From || (protocol == Protocol::Fn && index == 1) {
            interface
                .arguments
                .first()
                .ok_or(MirLoweringError::MissingBinding("callable argument tuple"))?
        } else {
            &receiver
        };
        lowerer.add_parameter(
            format!("arg_{index}"),
            lowerer.semantic_type(parameter)?,
            lowerer.function.debug.source_span,
            None,
        );
    }
    if lowerer.close_impossible_entry() {
        return lowerer.finish();
    }
    let args = lowerer.load_parameters()?;
    let value = match protocol {
        Protocol::Neg
        | Protocol::Add
        | Protocol::Sub
        | Protocol::Mul
        | Protocol::Div
        | Protocol::Rem
        | Protocol::Iterator
        | Protocol::Fn
        | Protocol::From => {
            let Normal(value) = lowerer.lower_applied_method(
                interface,
                receiver,
                &required.member,
                &[],
                &args,
                &lowerer.return_demand(),
            )?
            else {
                return lowerer.finish();
            };
            value
        }
        Protocol::PartialOrd | Protocol::Ord => {
            Some(lowerer.lower_builtin_order(&args, protocol == Protocol::PartialOrd)?)
        }
        Protocol::Debug | Protocol::Display => Some(lowerer.emit_intrinsic(
            if protocol == Protocol::Debug {
                RuntimePrimitive::ValueDebug
            } else {
                RuntimePrimitive::ValueDisplay
            },
            &args,
        )),
        _ => Some(lowerer.lower_protocol_body(protocol, &receiver, &args, 0)?),
    };
    lowerer.set_terminator(Terminator::Return(value));
    lowerer.planner.check()?;
    lowerer.finish()
}

pub(crate) fn lower_function<'a>(
    module: &'a CheckedModule<'a>,
    catalog: &CatalogView<'a>,
    function: &Function,
    instance: Instance,
    planner: &mut InstancePlanner<'a>,
) -> Result<MirFunction, MirLoweringError> {
    let typed = module
        .environment()
        .signatures()
        .functions()
        .iter()
        .find(|typed| typed.id == function.id)
        .ok_or(MirLoweringError::MissingTypedFunction(function.id))?;
    let mut typed = typed.clone();
    if instance.is_future_body() {
        typed.return_type = completed_output(&typed.return_type)?;
    }
    let input = instance
        .body
        .owner()
        .and_then(|owner| module.body_for(owner))
        .ok_or(MirLoweringError::MissingBinding("admitted function body"))?;
    let is_factory = function.is_async && !instance.is_future_body();
    let query = MirQuery::new(function, &typed, input, &instance, planner);
    let replay = query.as_ref().and_then(MirQuery::candidate);
    let body = if is_factory || replay.is_some() {
        None
    } else {
        Some(Builder::new(input, catalog, &planner.options.cancel)?.finish()?)
    };
    let mut lowerer = FunctionLowerer::new(
        module,
        catalog,
        &LoweringSignature::from(&typed),
        body,
        instance,
        planner,
    )?;
    if lowerer.close_impossible_entry() {
        return lowerer.finish();
    }
    if is_factory {
        lowerer.lower_future_factory()?;
        return lowerer.finish();
    }
    if let Some((query, recipe)) = query.as_ref().zip(replay) {
        return query.replay(recipe, lowerer);
    }
    lowerer.mark_resume();
    let BodyRoot::Block(body) = lowerer.source_body().root else {
        return Err(MirLoweringError::MissingBinding("function root block"));
    };
    if let Normal(value) = lowerer.lower_block(body, &mut lowerer.return_demand())? {
        lowerer.set_terminator(Terminator::Return(value));
    }
    lowerer.planner.check()?;
    let mir = lowerer.finish()?;
    if let Some(query) = query {
        query.record(&mir, planner);
    }
    Ok(mir)
}

pub(crate) fn lower_closure<'a>(
    module: &'a CheckedModule<'a>,
    catalog: &CatalogView<'a>,
    closure: ExprId,
    instance: Instance,
    planner: &mut InstancePlanner<'a>,
) -> Result<MirFunction, MirLoweringError> {
    let input = instance
        .body
        .owner()
        .and_then(|owner| module.body_for(owner))
        .and_then(|body| body.closure(closure))
        .ok_or(MirLoweringError::MissingBinding("admitted nested callable"))?;
    let builder = Builder::new(input, catalog, &planner.options.cancel)?;
    let callable = builder
        .callable()
        .cloned()
        .ok_or(MirLoweringError::MissingBinding("nested callable contract"))?;
    let result = if callable.is_block {
        callable.ty.clone()
    } else if let TyKind::Function { result, .. } = callable.ty.kind() {
        result.as_ref().clone()
    } else {
        return Err(MirLoweringError::MissingBinding("closure type"));
    };
    // Disassembly selects these names within the output module, not within a HIR body.
    let typed = LoweringSignature {
        bounds: Default::default(),
        name: format!(
            "{}_{}",
            if callable.is_block {
                "async_block"
            } else {
                "closure"
            },
            instance.id.index()
        ),
        params: Default::default(),
        return_type: if instance.is_future_body() {
            completed_output(&result)?
        } else {
            result
        },
    };
    let captures = builder.captured_bindings().to_vec();
    let BodyRoot::Expression(body) = input.root() else {
        return Err(MirLoweringError::MissingBinding(
            "nested callable expression root",
        ));
    };
    let is_factory = callable.is_async && !instance.is_future_body();
    let expanded = if is_factory {
        None
    } else {
        Some(builder.finish()?)
    };
    let mut lowerer = FunctionLowerer::new(module, catalog, &typed, expanded, instance, planner)?;
    lowerer.function.name = typed.name;
    lowerer.mark_resume();
    lowerer.function.debug.source_span = callable.span;
    for capture in captures {
        let name = format!("capture_{}", lowerer.function.params.len());
        let local = lowerer.add_parameter(
            name,
            lowerer.semantic_type(&capture.ty)?,
            callable.span,
            capture.by_cell.then_some(MirCarrier::Cell),
        );
        lowerer
            .function
            .debug
            .captured_bindings
            .push(MirCapturedBindingDebugInfo {
                name: capture.name,
                span: capture.span,
                ty: lowerer.value_type(&capture.ty)?,
            });
        match capture.id {
            BindingId::Local(id) => {
                lowerer.locals.insert(id, local);
            }
            BindingId::Parameter(id) => {
                lowerer.params.insert(id, local);
            }
        }
    }
    for param in callable.parameters {
        let local = lowerer.add_parameter(
            param.name,
            lowerer.semantic_type(&param.ty)?,
            param.span,
            None,
        );
        lowerer.locals.insert(param.id, local);
    }
    if lowerer.close_impossible_entry() {
        return lowerer.finish();
    }
    if is_factory {
        lowerer.lower_future_factory()?;
        return lowerer.finish();
    }
    if let Normal(value) = lowerer.lower_into(body, &mut lowerer.return_demand())? {
        lowerer.set_terminator(Terminator::Return(value));
    }
    lowerer.planner.check()?;
    lowerer.finish()
}
