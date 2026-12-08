use crate::compact::{
    catalog::{
        check, direct_script, graph::Graph, interfaces, local_callable_owner, named_application,
        native_callable_access, protocol_helper, require, strings::format_member,
    },
    evidence::{canonical::Context, update_error},
    program::{CompactFunction, CompactTarget},
    verify::{ClosureEntry, VerifyError},
    word::DecodedInstruction,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::{
    call_contracts::construction::evidence::ConstructionSelection,
    declarations::{TypeDefKind, callable::CallableImplementation, host::HostTypeOwnership},
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, PublicItem, named::NamedContract,
        proofs::ProofCatalog,
    },
    ids::FunctionRef,
    native_import::{NativeImport, callables::NativeCallableOrigin, foundation::FoundationNative},
    source::AuthoredKind,
    updates::{
        BodyClassification, BodyRecord, CallRequirement, CurrentTarget, StaticInitializer,
        UnknownReason, UpdateEvidence, admission::Inventory, limits::Budget,
    },
};
use kagari_types::language::Protocol;
use std::collections::{HashMap, HashSet};

pub(super) struct Index<'a> {
    sources: Vec<DefinitionId>,
    bodies: Vec<ConcreteFunctionIdentity>,
    executable_bodies: HashMap<&'a ConcreteFunctionIdentity, &'a CompactFunction>,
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
            executable_bodies: HashMap::new(),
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
            for item in &module.contract.public_items {
                budget.visit().map_err(update_error)?;
                if let PublicItem::InterfaceTable(table) = item {
                    for origin in &table.method_origins {
                        budget.visit().map_err(update_error)?;
                        index.direct.insert(origin.placement.clone());
                    }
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
                identity.within_wire_limits()
                    && index.executable_bodies.insert(identity, function).is_none(),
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
                Some(GeneratedEntry::Closure { owner, kind, .. })
                    if function.is_async == (*kind == ClosureKind::AsyncBlock) =>
                {
                    index.classifications.push(match kind {
                        ClosureKind::Sync => BodyClassification::Closure(owner.as_ref().clone()),
                        ClosureKind::AsyncFactory | ClosureKind::AsyncBlock => {
                            BodyClassification::Async(owner.as_ref().clone())
                        }
                    });
                    continue;
                }
                Some(GeneratedEntry::ProtocolHelper(_) | GeneratedEntry::BridgeWrapper(_))
                    if !function.is_async =>
                {
                    index
                        .classifications
                        .push(BodyClassification::IntrinsicAdapter(identity.clone()));
                    continue;
                }
                None | Some(GeneratedEntry::RelocatedLocal { .. }) if !function.is_async => {}
                _ => {
                    return Err(VerifyError::InvalidProduct(
                        "unsupported compact evidence body",
                    ));
                }
            }
            let application = named_application(identity);
            let declaration = &application.declaration;
            let target = FunctionRef::new(slot);
            if statics.get(declaration) == Some(&target) && identity.initializes_static(declaration)
            {
                index
                    .classifications
                    .push(BodyClassification::StaticInitializer(declaration.clone()));
            } else {
                if let Some(local) = identity.relocated_local() {
                    require(
                        graph.named(local).is_some_and(|record| {
                            matches!(&record.contract, NamedContract::Function(function)
                                if function.implementation == CallableImplementation::Script)
                        }),
                        "compact relocated body has no authored script declaration",
                    )?;
                    index.direct.insert(local.clone());
                }
                require(
                    index.direct.contains(declaration),
                    "compact body has no source callable declaration",
                )?;
                index
                    .classifications
                    .push(BodyClassification::Named(declaration.clone()));
                let module = graph.owner(identity.module())?;
                index.targets.push(CurrentTarget {
                    application,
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
        declared: &HashMap<&ConcreteFunctionIdentity, &BodyRecord>,
        budget: &mut Budget<'_>,
        cancel: &CancellationToken,
    ) -> Result<Vec<BodyRecord>, VerifyError> {
        require(
            decoded.len() == self.bodies.len() && entries.len() == self.bodies.len(),
            "decoded compact body inventory",
        )?;
        let mut context = Context::new(graph, cancel);
        let actual = graph
            .program
            .functions
            .iter()
            .zip(decoded)
            .zip(&self.classifications)
            .zip(entries)
            .map(|(((function, decoded), classification), entry)| {
                let previous =
                    declared
                        .get(&function.identity)
                        .ok_or(VerifyError::InvalidProduct(
                            "missing preserved compact body",
                        ))?;
                context.extract(
                    function,
                    decoded,
                    classification.clone(),
                    entry.as_ref(),
                    &previous.requirement.calls,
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
        graph: &Graph<'_>,
        evidence: &UpdateEvidence,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        let mut expected = HashMap::new();
        for (key, classification) in self.bodies.iter().zip(&self.classifications) {
            budget.visit().map_err(update_error)?;
            if matches!(classification, BodyClassification::IntrinsicAdapter(_)) {
                continue;
            }
            let source = graph
                .authored_source(key)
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

pub(super) fn validate_references<'a>(
    inventory: &Index<'a>,
    graph: &Graph<'a>,
    evidence: &UpdateEvidence,
    actual: &[BodyRecord],
    catalog: &ProofCatalog<'a>,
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
            if let BodyClassification::Resume(factory) = classification
                && let Some(authored) = factory.named_declaration()
            {
                require(
                    async_declarations.contains(authored),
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
    let mut relocated = HashMap::new();
    for target in &inventory.targets {
        budget.visit().map_err(update_error)?;
        if target.body.relocated_local().is_some() {
            relocated.insert(&target.application, &target.body);
        }
    }
    let mut checks = PreservedCallChecks {
        natives: HashSet::new(),
        historical_reentry: HashSet::new(),
        relocated,
        catalog,
        cancel,
    };
    let mut native_targets = HashMap::new();
    for (module, record) in graph.program.modules.iter().enumerate() {
        for import in &record.native_imports {
            budget.visit().map_err(update_error)?;
            let declaration = &import.instance.declaration;
            if FoundationNative::for_id(declaration).is_some() {
                checks.natives.insert((module, import));
            } else if native_callable_access(graph, module, declaration) {
                checks.natives.insert((module, import));
                if declaration.module() == &record.identity {
                    native_targets.insert(&import.instance, import);
                }
            }
        }
    }
    validate_executable_targets(graph, inventory, &native_targets, evidence, actual, budget)?;

    let mut reentry_sources = HashSet::new();
    let mut reentry_bodies = HashSet::new();
    for body in actual {
        budget.visit().map_err(update_error)?;
        for call in &body.requirement.calls {
            budget.visit().map_err(update_error)?;
            if matches!(call, CallRequirement::Unknown(UnknownReason::NativeReentry)) {
                let id = &body.requirement.origin;
                reentry_bodies.insert(id);
                reentry_sources.extend(graph.authored_source(id));
            }
        }
    }
    for source in &evidence.sources {
        let owner = graph.owner(source.declaration.module())?;
        graph.declaration(&source.declaration, owner)?;
        graph.references(&source.inputs, owner, cancel)?;
        graph.references(&source.calls, owner, cancel)?;
        // The owner association was checked independently. A foreign default's
        // placement is in the impl module, not in the trait source's dependencies.
        for body in &source.bodies {
            budget.visit().map_err(update_error)?;
            graph.references(body, graph.owner(body.module())?, cancel)?;
        }
        validate_preserved_calls(
            graph,
            owner,
            &source.calls,
            &mut checks,
            &inventory.executable_bodies,
            (
                DemandOrigin::Source(&source.declaration),
                reentry_sources.contains(&source.declaration),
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
            &mut checks,
            &inventory.executable_bodies,
            (
                DemandOrigin::Body(&body.requirement.origin),
                reentry_bodies.contains(&body.requirement.origin),
            ),
            budget,
        )?;
    }
    graph.references(&evidence.initializers, root, cancel)?;
    graph.references(&evidence.targets, root, cancel)
}

// The catalog proves the selection, but only the executable inventory can prove
// that the selected body or owner-local Native import is actually present.
fn validate_executable_targets(
    graph: &Graph<'_>,
    inventory: &Index<'_>,
    natives: &HashMap<&ConcreteFunctionIdentity, &NativeImport>,
    evidence: &UpdateEvidence,
    actual: &[BodyRecord],
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    let mut pending_helpers = HashSet::new();
    for classification in &inventory.classifications {
        budget.visit().map_err(update_error)?;
        if let BodyClassification::IntrinsicAdapter(id) = classification {
            pending_helpers.insert(id);
        }
    }
    for module in &graph.program.modules {
        if !pending_helpers.is_empty() {
            for vtable in &module.vtables {
                budget.visit().map_err(update_error)?;
                if vtable.application.key.is_bridge()
                    && let [CompactTarget::Function(target)] = vtable.targets.as_slice()
                    && let Some(body) = graph.program.functions.get(target.index())
                {
                    pending_helpers.remove(&body.identity);
                }
            }
        }
        for import in &module.native_imports {
            budget.visit().map_err(update_error)?;
            for selected in &import.callables {
                budget.visit().map_err(update_error)?;
                let id = &selected.instance;
                if selected.origin == NativeCallableOrigin::ProtocolAdapter {
                    require(
                        id.module() == &module.identity,
                        "native protocol helper owner",
                    )?;
                    pending_helpers.remove(id);
                }
                let present = match &selected.implementation {
                    CallableImplementation::Script => inventory
                        .executable_bodies
                        .get(id)
                        .is_some_and(|body| !body.is_async && body.signature == selected.signature),
                    CallableImplementation::Native(binding) => {
                        natives.get(id).is_some_and(|target| {
                            &target.binding == binding && target.signature == selected.signature
                        })
                    }
                    CallableImplementation::Required => false,
                };
                require(present, "native callback executable target")?;
            }
        }
    }
    if !pending_helpers.is_empty() {
        for body in actual {
            for call in &body.requirement.calls {
                budget.visit().map_err(update_error)?;
                if let CallRequirement::RetainedBody(target) = call {
                    pending_helpers.remove(target);
                }
            }
        }
    }
    if !pending_helpers.is_empty() {
        let preserved = evidence
            .bodies
            .iter()
            .flat_map(|body| &body.requirement.calls)
            .chain(evidence.sources.iter().flat_map(|source| &source.calls))
            .chain(&evidence.selections);
        for call in preserved {
            budget.visit().map_err(update_error)?;
            if let CallRequirement::Construction(witness) = call {
                let mut pending = vec![witness.as_ref()];
                while let Some(witness) = pending.pop() {
                    budget.visit().map_err(update_error)?;
                    if let ConstructionSelection::Declared {
                        operations,
                        constructions,
                        ..
                    } = &witness.selection
                    {
                        for operation in operations {
                            budget.visit().map_err(update_error)?;
                            if operation.origin == NativeCallableOrigin::ProtocolAdapter {
                                // Semantic admission separately authenticates these
                                // proofs. Static comparison bounds need no call site.
                                pending_helpers.remove(&operation.instance);
                            }
                        }
                        pending.extend(constructions);
                    }
                }
            }
        }
    }
    require(
        pending_helpers.is_empty(),
        "unselected compact generated callable body",
    )
}

struct PreservedCallChecks<'a, 'p> {
    natives: HashSet<(usize, &'a NativeImport)>,
    historical_reentry: HashSet<usize>,
    relocated: HashMap<&'p ConcreteFunctionIdentity, &'p ConcreteFunctionIdentity>,
    catalog: &'p ProofCatalog<'a>,
    cancel: &'p CancellationToken,
}

impl PreservedCallChecks<'_, '_> {
    fn historical_reentry(
        &mut self,
        graph: &Graph<'_>,
        owner: usize,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        // Check each importer at most once. Success makes the preserved demand
        // plausible; it neither authenticates dead code nor authorizes any instruction.
        if !self.historical_reentry.insert(owner) {
            return Ok(());
        }
        let Err(display_error) = format_member(graph, owner, Protocol::Display) else {
            return Ok(());
        };
        if format_member(graph, owner, Protocol::Debug).is_ok()
            || interfaces::trait_abi(graph, owner, &Protocol::Hash.definition()).is_ok()
        {
            return Ok(());
        }
        // Catalog verification has already matched these schemas to their reachable owners.
        let importer = &graph.program.modules[owner];
        for schema in &importer.external_types {
            budget.visit().map_err(update_error)?;
            if !matches!(schema.definition.kind,
                TypeDefKind::Host(policy) if policy.ownership == HostTypeOwnership::HostRoot)
            {
                continue;
            }
            for field in &schema.definition.fields {
                budget.visit().map_err(update_error)?;
                if field.host_policy.is_some_and(|policy| policy.readable)
                    && field
                        .visibility
                        .allows(schema.declaration.module(), &importer.identity)
                {
                    return Ok(());
                }
            }
        }
        Err(display_error)
    }
}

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

    fn owns(&self, creator: &ConcreteFunctionIdentity, graph: &Graph<'_>) -> bool {
        match self {
            Self::Source(id) => graph.authored_source(creator) == Some(*id),
            Self::Body(body) => creator == *body,
        }
    }

    fn caller(&self) -> Option<&ConcreteFunctionIdentity> {
        match self {
            Self::Body(body) => Some(body),
            Self::Source(_) => None,
        }
    }
}

fn validate_preserved_calls(
    graph: &Graph<'_>,
    owner: usize,
    calls: &[CallRequirement],
    checks: &mut PreservedCallChecks<'_, '_>,
    bodies: &HashMap<&ConcreteFunctionIdentity, &CompactFunction>,
    (origin, has_native_reentry): (DemandOrigin<'_>, bool),
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    for call in calls {
        budget.visit().map_err(update_error)?;
        match call {
            CallRequirement::Direct(instance) => {
                let id = &instance.declaration;
                if let Some(placement) = checks.relocated.get(instance) {
                    let accessible = match origin {
                        DemandOrigin::Source(source) => Graph::relocated_local_visible(id, source),
                        DemandOrigin::Body(caller) => {
                            graph.relocated_access(id, caller, placement.module())
                        }
                    };
                    require(
                        accessible,
                        "preserved relocated call outside authored scope",
                    )?;
                    continue;
                }
                let arity = if let Some(record) = graph.named(id) {
                    let locally_owned = local_callable_owner(record)
                        .is_some_and(|owner| origin.declaring_body() == Some(owner));
                    match &record.contract {
                        NamedContract::Function(function)
                            if direct_script(record) || locally_owned =>
                        {
                            Some(function.signature.generic_params.len())
                        }
                        _ => None,
                    }
                } else {
                    graph.inherited_arity(id)
                };
                require(
                    instance.generated.is_none()
                        && arity == Some(instance.arguments.len())
                        && graph.script_access(instance, owner, origin.caller()),
                    "preserved direct call application or access",
                )?;
            }
            CallRequirement::Native(required) => {
                require(
                    required.importer == graph.program.modules[owner].identity
                        && checks.natives.contains(&(owner, &required.import)),
                    "preserved native import differs from its owner's import",
                )?;
            }
            // A preserved demand contributes no layout or construction authority.
            CallRequirement::Layout(_) | CallRequirement::Unknown(UnknownReason::FunctionValue) => {
            }
            CallRequirement::Unknown(UnknownReason::NativeReentry) => {
                if !has_native_reentry {
                    checks.historical_reentry(graph, owner, budget)?;
                }
            }
            CallRequirement::RetainedBody(target) => {
                let creator = match target.generated.as_deref() {
                    Some(GeneratedEntry::AsyncResume { factory }) => Some(factory),
                    Some(GeneratedEntry::Closure { owner, .. }) => Some(owner),
                    _ => None,
                };
                require(
                    bodies.contains_key(target)
                        && (creator.is_some_and(|creator| origin.owns(creator, graph))
                            || protocol_helper(target, &graph.program.modules[owner].identity)),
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
                let supplier = graph.owner(implementation.key.module())?;
                let abi = interfaces::applied_abi(
                    graph,
                    supplier,
                    implementation,
                    checks.catalog,
                    checks.cancel,
                )?;
                require(
                    witness.requirement
                        == interfaces::construction(implementation, &abi.receiver, &abi.interface)?
                            .requirement,
                    "compact construction differs from its checked table",
                )?;
                // A historical construction needs a checked application, not
                // a materialized vtable. Executable MakeInterface still indexes
                // independently verified vtables.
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
