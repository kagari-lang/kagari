use crate::compact::{
    catalog::{check, direct_script, graph::Graph, interfaces, local_callable_owner, require},
    evidence::{canonical::Context, update_error},
    verify::{ClosureEntry, VerifyError},
    word::DecodedInstruction,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::{
    call_contracts::construction::evidence::ConstructionSelection,
    declarations::callable::CallableImplementation,
    exec_types::{ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, named::NamedContract},
    ids::FunctionRef,
    native_import::NativeImport,
    source::AuthoredKind,
    updates::{
        BodyClassification, BodyRecord, CallRequirement, CurrentTarget, StaticInitializer,
        UnknownReason, UpdateEvidence, admission::Inventory, limits::Budget,
    },
};
use std::collections::{HashMap, HashSet};

pub(super) struct Index<'a> {
    sources: Vec<DefinitionId>,
    bodies: Vec<ConcreteFunctionIdentity>,
    body_keys: HashSet<&'a ConcreteFunctionIdentity>,
    pub(super) targets: Vec<CurrentTarget>,
    initializers: Vec<StaticInitializer>,
    pub(super) direct: HashSet<DefinitionId>,
    classifications: Vec<BodyClassification>,
}

impl<'a> Index<'a> {
    pub(super) fn new(
        graph: &Graph<'a>,
        budget: &mut Budget<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        let mut index = Self {
            sources: Vec::new(),
            bodies: Vec::new(),
            body_keys: HashSet::new(),
            targets: Vec::new(),
            initializers: Vec::new(),
            direct: HashSet::new(),
            classifications: Vec::new(),
        };
        let mut sources = HashSet::new();
        let mut statics = HashMap::new();
        for module in &graph.program.modules {
            check(cancel)?;
            for record in &module.contract.named_declarations {
                budget.visit().map_err(update_error)?;
                if !matches!(record.contract, NamedContract::Alias(_))
                    && sources.insert(&record.declaration)
                {
                    index.sources.push(record.declaration.clone());
                }
                if direct_script(record) || local_callable_owner(record).is_some() {
                    index.direct.insert(record.declaration.clone());
                }
            }
            for slot in &module.statics {
                budget.visit().map_err(update_error)?;
                if slot.contract.supplier == module.identity {
                    let declaration = &slot.contract.declaration;
                    require(
                        statics.insert(declaration, slot.initializer).is_none(),
                        "duplicate static recipe",
                    )?;
                    if sources.insert(declaration) {
                        index.sources.push(declaration.clone());
                    }
                    index.initializers.push(StaticInitializer {
                        declaration: declaration.clone(),
                    });
                }
            }
        }
        for (slot, function) in graph.program.functions.iter().enumerate() {
            budget.visit().map_err(update_error)?;
            let identity = &function.identity;
            require(
                identity.within_wire_limits() && index.body_keys.insert(identity),
                "oversized or duplicate compact evidence body",
            )?;
            index.bodies.push(identity.clone());
            match identity.generated.as_deref() {
                Some(GeneratedEntry::AsyncResume { factory }) if function.is_async => {
                    index
                        .classifications
                        .push(BodyClassification::Resume(factory.as_ref().clone()));
                    continue;
                }
                Some(GeneratedEntry::Closure {
                    owner,
                    kind: ClosureKind::Sync,
                    ..
                }) if !function.is_async => {
                    index
                        .classifications
                        .push(BodyClassification::Closure(owner.as_ref().clone()));
                    continue;
                }
                None if !function.is_async => {}
                _ => {
                    return Err(VerifyError::InvalidProduct(
                        "unsupported compact evidence body",
                    ));
                }
            }
            let declaration = &identity.declaration;
            let target = FunctionRef::new(slot);
            if statics.get(declaration) == Some(&target) && identity.initializes_static(declaration)
            {
                index
                    .classifications
                    .push(BodyClassification::StaticInitializer(declaration.clone()));
            } else {
                require(
                    index.direct.contains(declaration),
                    "compact body has no source callable declaration",
                )?;
                index
                    .classifications
                    .push(BodyClassification::Named(declaration.clone()));
                let module = graph.owner(declaration.module())?;
                index.targets.push(CurrentTarget {
                    application: identity.clone(),
                    body: identity.clone(),
                    module: u32::try_from(module)
                        .map_err(|_| VerifyError::Limit("compact module index"))?,
                    function: target,
                });
            }
        }
        index
            .initializers
            .sort_by(|a, b| a.declaration.cmp(&b.declaration));
        Ok(index)
    }

    pub(super) fn borrowed(&self) -> Inventory<'_> {
        Inventory {
            sources: &self.sources,
            bodies: &self.bodies,
            targets: &self.targets,
            initializers: &self.initializers,
            selections: &[],
        }
    }

    pub(super) fn actual(
        &self,
        graph: &Graph<'_>,
        decoded: &[Vec<DecodedInstruction>],
        entries: &[Option<ClosureEntry>],
        budget: &mut Budget<'_>,
    ) -> Result<Vec<BodyRecord>, VerifyError> {
        require(
            decoded.len() == self.bodies.len() && entries.len() == self.bodies.len(),
            "decoded compact body inventory",
        )?;
        let mut context = Context::new(graph);
        let actual = graph
            .program
            .functions
            .iter()
            .zip(decoded)
            .zip(&self.classifications)
            .zip(entries)
            .map(|(((function, decoded), classification), entry)| {
                context.extract(
                    function,
                    decoded,
                    classification.clone(),
                    entry.as_ref(),
                    budget,
                )
            })
            .collect::<Result<_, _>>()?;
        context.require_constructions(budget)?;
        Ok(actual)
    }

    pub(super) fn declared<'e>(
        &self,
        evidence: &'e UpdateEvidence,
        budget: &mut Budget<'_>,
    ) -> Result<HashMap<&'e ConcreteFunctionIdentity, &'e BodyRecord>, VerifyError> {
        require(
            evidence.bodies.len() == self.bodies.len(),
            "preserved compact body inventory",
        )?;
        let mut declared = HashMap::new();
        for body in &evidence.bodies {
            budget.visit().map_err(update_error)?;
            let id = &body.requirement.origin;
            require(
                id.within_wire_limits() && declared.insert(id, body).is_none(),
                "duplicate or oversized preserved compact body",
            )?;
        }
        Ok(declared)
    }

    pub(super) fn validate_owners(
        &self,
        evidence: &UpdateEvidence,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        let mut expected = HashMap::new();
        for key in &self.bodies {
            budget.visit().map_err(update_error)?;
            let source = key
                .enclosing_declaration()
                .ok_or(VerifyError::InvalidProduct("compact body source"))?;
            expected.insert(key, source);
        }
        for source in &evidence.sources {
            budget.visit().map_err(update_error)?;
            for body in &source.bodies {
                budget.visit().map_err(update_error)?;
                require(
                    body.within_wire_limits() && expected.remove(body) == Some(&source.declaration),
                    "compact source owns a different body",
                )?;
            }
        }
        require(
            expected.is_empty(),
            "compact body missing from its declared source",
        )
    }
}

pub(super) fn validate_references(
    inventory: &Index<'_>,
    graph: &Graph<'_>,
    evidence: &UpdateEvidence,
    actual: &[BodyRecord],
    budget: &mut Budget<'_>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let root = graph.program.root.index();
    if let Some(manifest) = &evidence.source_manifest {
        graph.references(manifest, root, cancel)?;
        // The manifest can be present without source text. Check the authored
        // role of the factory derived from the executable body inventory, not
        // the preserved requirements or the shape of its Future result.
        let mut async_declarations = HashSet::new();
        for record in &manifest.declarations {
            budget.visit().map_err(update_error)?;
            if record.kind == AuthoredKind::AsyncFunction {
                async_declarations.insert(&record.declaration);
            }
        }
        for classification in &inventory.classifications {
            budget.visit().map_err(update_error)?;
            if let BodyClassification::Resume(factory) = classification {
                require(
                    async_declarations.contains(&factory.declaration),
                    "compact async factory authored role",
                )?;
            }
        }
        for document in &manifest.documents {
            check(cancel)?;
            for module in &document.modules {
                graph.owner(module)?;
            }
        }
    }
    let mut natives = NativePlacements::new();
    for (module, record) in graph.program.modules.iter().enumerate() {
        for import in &record.native_imports {
            budget.visit().map_err(update_error)?;
            natives
                .entry(&import.instance)
                .or_default()
                .push((module, import));
        }
    }
    // Only the dedicated string operations emit this coarse MIR demand in
    // compact code. Scope it to independently extracted executable evidence.
    let mut intrinsic_sources = HashSet::new();
    let mut intrinsic_bodies = HashSet::new();
    for body in actual {
        budget.visit().map_err(update_error)?;
        for call in &body.requirement.calls {
            budget.visit().map_err(update_error)?;
            if matches!(call, CallRequirement::Unknown(UnknownReason::NativeReentry)) {
                let id = &body.requirement.origin;
                intrinsic_bodies.insert(id);
                intrinsic_sources.extend(id.enclosing_declaration());
            }
        }
    }
    for source in &evidence.sources {
        let owner = graph.owner(source.declaration.module())?;
        graph.references(source, owner, cancel)?;
        validate_preserved_calls(
            graph,
            owner,
            &source.calls,
            &natives,
            &inventory.body_keys,
            (
                DemandOrigin::Source(&source.declaration),
                intrinsic_sources.contains(&source.declaration),
            ),
            budget,
        )?;
    }
    for body in &evidence.bodies {
        let owner = graph.owner(body.requirement.origin.module())?;
        graph.references(body, owner, cancel)?;
        validate_preserved_calls(
            graph,
            owner,
            &body.requirement.calls,
            &natives,
            &inventory.body_keys,
            (
                DemandOrigin::Body(&body.requirement.origin),
                intrinsic_bodies.contains(&body.requirement.origin),
            ),
            budget,
        )?;
    }
    graph.references(&evidence.initializers, root, cancel)?;
    graph.references(&evidence.targets, root, cancel)
}

type NativePlacements<'a> = HashMap<&'a ConcreteFunctionIdentity, Vec<(usize, &'a NativeImport)>>;

enum DemandOrigin<'a> {
    Source(&'a DefinitionId),
    Body(&'a ConcreteFunctionIdentity),
}

impl DemandOrigin<'_> {
    fn declaring_body(&self) -> Option<&DefinitionId> {
        match self {
            Self::Source(id) => Some(id),
            Self::Body(body) if body.generated.is_none() => Some(&body.declaration),
            Self::Body(_) => None,
        }
    }

    fn owns(&self, creator: &ConcreteFunctionIdentity) -> bool {
        match self {
            Self::Source(id) => creator.enclosing_declaration() == Some(*id),
            Self::Body(body) => creator == *body,
        }
    }
}

fn validate_preserved_calls(
    graph: &Graph<'_>,
    owner: usize,
    calls: &[CallRequirement],
    natives: &NativePlacements<'_>,
    bodies: &HashSet<&ConcreteFunctionIdentity>,
    (origin, has_string_primitive): (DemandOrigin<'_>, bool),
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    for call in calls {
        budget.visit().map_err(update_error)?;
        match call {
            CallRequirement::Direct(instance) => {
                let id = &instance.declaration;
                let record = graph.named(id).ok_or(VerifyError::InvalidProduct(
                    "preserved direct call declaration",
                ))?;
                require(
                    instance.generated.is_none()
                        && (direct_script(record)
                            || local_callable_owner(record)
                                .is_some_and(|owner| origin.declaring_body() == Some(owner)))
                        && graph.callable_access(record, owner)
                        && matches!(&record.contract, NamedContract::Function(function)
                        if function.implementation == CallableImplementation::Script
                            && function.signature.generic_params.len() == instance.arguments.len()),
                    "preserved direct call application or access",
                )?;
            }
            CallRequirement::Native(required) => {
                let mut found = false;
                for &(supplier, import) in natives.get(&required.instance).into_iter().flatten() {
                    budget.visit().map_err(update_error)?;
                    if graph.scope(owner).contains(&supplier) && import == required.as_ref() {
                        found = true;
                        break;
                    }
                }
                require(found, "preserved native import outside dependency scope")?;
            }
            // A preserved demand contributes no layout or construction authority.
            CallRequirement::Layout(_) | CallRequirement::Unknown(UnknownReason::FunctionValue) => {
            }
            CallRequirement::Unknown(UnknownReason::NativeReentry) if has_string_primitive => {}
            CallRequirement::RetainedBody(target) => {
                let creator = match target.generated.as_deref() {
                    Some(GeneratedEntry::AsyncResume { factory }) => Some(factory),
                    Some(GeneratedEntry::Closure {
                        owner,
                        kind: ClosureKind::Sync,
                        ..
                    }) => Some(owner),
                    _ => None,
                };
                require(
                    bodies.contains(target) && creator.is_some_and(|creator| origin.owns(creator)),
                    "preserved compact retained body ownership",
                )?;
            }
            CallRequirement::Interface(call) => {
                interfaces::call_trait(graph, owner, call)?;
            }
            CallRequirement::Construction(witness) => {
                let ConstructionSelection::Declared { implementation, .. } = &witness.selection
                else {
                    return Err(VerifyError::InvalidProduct(
                        "unsupported compact construction selection",
                    ));
                };
                let abi = interfaces::applied_abi(graph, owner, implementation)?;
                require(
                    &interfaces::construction(implementation, abi)? == witness.as_ref(),
                    "compact construction differs from its checked table",
                )?;
                let mut installed = false;
                for table in &graph.program.modules[owner].vtables {
                    budget.visit().map_err(update_error)?;
                    if &table.application == implementation {
                        installed = true;
                        break;
                    }
                }
                require(installed, "compact construction has no executable table")?;
            }
            CallRequirement::Operation(_) | CallRequirement::Unknown(_) => {
                return Err(VerifyError::InvalidProduct(
                    "preserved call capability unsupported in Slice 1",
                ));
            }
        }
    }
    Ok(())
}
