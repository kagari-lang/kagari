//! Checked static contracts and ordinary expression lowering for initializer bodies.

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
use kagari_exec::statics::StaticContract;
use kagari_hir::hir::{
    ids::{BodyOwner, StaticId},
    writeability::Writeability,
};
use kagari_mir::{function::MirFunction, instruction::Terminator};
use kagari_sema::{
    aggregates::CatalogView, compile_input::body::BodyRoot, resolver::resolved::ResolvedName,
};

pub(super) fn static_contract(
    module: &CheckedModule<'_>,
    catalog: &CatalogView<'_>,
    id: StaticId,
) -> StaticContract {
    let item = &module.headers().statics[id.index()];
    let environment = module.environment();
    let ty = environment
        .signatures()
        .static_type(id)
        .expect("admitted static type");
    let declaration = environment
        .definition(ResolvedName::Static(id))
        .expect("admitted static identity");
    StaticContract {
        declaration: declaration.clone(),
        supplier: module.source().module_identity().clone(),
        name: item.name.clone(),
        ty: catalog.canonical_value_type(ty),
        mutable: item.writeability == Writeability::Var,
        visibility: item.visibility,
    }
}

pub(super) fn lower_initializer<'a>(
    module: &'a CheckedModule<'a>,
    catalog: &CatalogView<'a>,
    id: StaticId,
    instance: Instance,
    planner: &mut InstancePlanner<'a>,
) -> Result<MirFunction, MirLoweringError> {
    let item = &module.headers().statics[id.index()];
    let signature = LoweringSignature {
        name: format!("static {}", item.name),
        params: Vec::new(),
        return_type: module.environment().signatures().statics()[&id].clone(),
        bounds: Default::default(),
    };
    let input = module
        .body_for(BodyOwner::Static(id))
        .ok_or(MirLoweringError::MissingBinding(
            "admitted initializer body",
        ))?;
    let BodyRoot::Expression(root) = input.root() else {
        return Err(MirLoweringError::MissingBinding(
            "static initializer expression root",
        ));
    };
    let body = Builder::new(input, catalog, &planner.options.cancel)?.finish()?;
    let mut lowerer =
        FunctionLowerer::new(module, catalog, &signature, Some(body), instance, planner)?;
    if let Normal(value) = lowerer.lower_into(root, &mut lowerer.return_demand())? {
        lowerer.set_terminator(Terminator::Return(value));
    }
    lowerer.planner.check()?;
    lowerer.finish()
}
