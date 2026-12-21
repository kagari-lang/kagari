use self::reuse::Query as MirQuery;
use crate::source::{
    admission::CheckedModule,
    elaborate::build::Builder,
    lower::{
        MirLoweringError,
        completion::Completion::Normal,
        instances::{Instance, InstancePlanner},
        state::{FunctionLowerer, LoweringSignature},
        support::impossible_product,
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
    language::semantics::{ProtocolSemantics, callable_signature},
};
use kagari_types::{
    language::{Protocol, adapter::adapter_contract, operation::NativeCallableRequirement},
    ty::{Ty, TyKind},
};
use std::iter;

mod derived;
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

pub(crate) fn lower_derived<'a>(
    module: &'a CheckedModule<'a>,
    catalog: &CatalogView<'a>,
    instance: Instance,
    planner: &mut InstancePlanner<'a>,
) -> Result<MirFunction, MirLoweringError> {
    let derived = module
        .derived_method(&instance.key.declaration)
        .ok_or(MirLoweringError::MissingBinding("checked derived method"))?;
    let implementation = catalog
        .implementation_signature(derived.implementation)
        .ok_or(MirLoweringError::MissingBinding("derived implementation"))?;
    let span = derived.request.site;
    let receiver = planner.argument(&implementation.for_type, &instance.substitution, span)?;
    // The checked Core slots take only Self parameters. Apply and encode
    // that type once for both the signature and the member projections.
    let receiver = planner.encode_type(&receiver);
    if !receiver.is_concrete() {
        return Err(MirLoweringError::MissingBinding(
            "concrete nominal instance",
        ));
    }
    let method = catalog
        .trait_method(derived.slot)
        .ok_or(MirLoweringError::MissingBinding("derived method slot"))?;
    let typed = LoweringSignature {
        name: method.name.clone(),
        params: Default::default(),
        return_type: method.return_type.with_self(&method.owner, &receiver),
        bounds: implementation.bounds.clone(),
    };
    let mut lowerer = FunctionLowerer::new(module, catalog, &typed, None, instance, planner)?;
    for parameter in &method.params {
        lowerer.add_parameter(parameter.name.clone(), receiver.clone(), span, None);
    }
    if !lowerer.close_impossible_entry() {
        lowerer.with_debug_span(span, |lowerer| {
            let args = lowerer.load_parameters()?;
            if let Normal(value) = lowerer.derived_body(&derived, &receiver, &args)? {
                lowerer.set_terminator(Terminator::Return(Some(value)));
            }
            lowerer.planner.check()
        })?;
    }
    lowerer.finish()
}

pub(crate) fn lower_protocol<'a>(
    module: &'a CheckedModule<'a>,
    catalog: &CatalogView<'a>,
    instance: Instance,
    planner: &mut InstancePlanner<'a>,
) -> Result<MirFunction, MirLoweringError> {
    let (protocol, receiver) = instance.protocol.clone().expect("protocol instance");
    // Keep the selected application, including omitted associated bindings.
    let interface = match instance.key.generated.as_deref() {
        Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
            interface: Some(interface),
            ..
        })) => interface.clone(),
        _ if ProtocolHelper::requires_application(protocol) => {
            return Err(MirLoweringError::MissingBinding(
                "protocol adapter interface",
            ));
        }
        _ => protocol
            .nominal(planner.catalog)
            .ok_or(MirLoweringError::MissingBinding(
                "registered protocol identity",
            ))?,
    };
    let contract =
        planner
            .catalog
            .trait_(&interface.declaration)
            .ok_or(MirLoweringError::MissingBinding(
                "protocol adapter contract",
            ))?;
    let mut selected = None;
    for method in &contract.methods {
        planner.check()?;
        let required = NativeCallableRequirement {
            receiver: planner.encode_type(&receiver),
            interface: planner.encode_nominal(&interface),
            member: method.id.clone(),
            arguments: vec![],
        };
        if let Some((kind, signature)) = adapter_contract(&required)
            && kind == protocol
            && selected.replace((required, signature)).is_some()
        {
            return Err(MirLoweringError::MissingBinding(
                "ambiguous protocol adapter",
            ));
        }
    }
    let (required, signature) =
        selected.ok_or(MirLoweringError::MissingBinding("closed protocol adapter"))?;
    let typed = LoweringSignature {
        bounds: Default::default(),
        name: String::new(),
        params: Default::default(),
        return_type: signature.result,
    };
    let mut lowerer = FunctionLowerer::new(module, catalog, &typed, None, instance, planner)?;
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
    for (index, parameter) in signature.params.iter().enumerate() {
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
    if impossible_product(&receiver) {
        lowerer.set_terminator(Terminator::Unreachable);
        return lowerer.finish();
    }
    let args = lowerer.load_parameters()?;
    let value = match protocol {
        kind if ProtocolHelper::requires_application(kind) => {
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
        .function(function.id)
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
    let replay = query.as_ref().is_some_and(MirQuery::reusable);
    let body = if is_factory || replay {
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
    if replay && let Some(query) = query {
        return query.replay(lowerer);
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
