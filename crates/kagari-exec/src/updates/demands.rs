//! Monotonic historical requirements and one bounded walker for planning/admission.
mod native;
mod requests;
mod witnesses;
use crate::exec_types::identity::wire_error;

use crate::{
    call_contracts::{construction::ConstructionMethod, interface::InterfaceCallContract},
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, proofs::ProofCatalog},
    native_import::NativeImport,
    updates::{
        BodyClassification, BodyRecord, CallRequirement, DemandEnvelope, DemandRequests,
        UpdateEvidence,
        demands::requests::{Request, Requests},
        limits::{Budget, UpdateError},
        wire::{application_key, body_key, call_key, shape::LeafShape},
    },
};
use kagari_base::identity::{
    references::DefinitionReferenceError, references::DefinitionReferences,
    wire::PortableDefinitionTable,
};
use kagari_types::ty::Ty;
use std::collections::{HashMap, HashSet, VecDeque};

/// A checked installed native application and optional trusted complete closure.
/// None remains unknown, not a sealed primitive. Coverage still retains all known
/// published applications and visits the import's checked callable/result adapters.
pub struct NativeClosure<'a> {
    pub import: &'a NativeImport,
    pub callbacks: Option<&'a [CallRequirement]>,
}

/// Candidate-owned checked catalogs, after executable/linked witness verification.
/// Methods enumerate all admissible checked implementations, including new receivers.
/// Prior contracts must have passed declaration preservation; no method,
/// construction or native record here authenticates itself.
pub struct Coverage<'a> {
    pub evidence: &'a UpdateEvidence,
    pub methods: &'a [ConstructionMethod],
    pub constructions: &'a [InterfaceTableApplication],
    pub layouts: &'a [Ty],
    pub natives: &'a [NativeClosure<'a>],
}

/// Retain every current application, including named functions never directly called,
/// plus all body summaries. Unknown values and reentry may
/// reach those applications; replacing source reachability cannot erase that demand.
pub fn publication_demands(
    evidence: &UpdateEvidence,
    budget: &mut Budget<'_>,
) -> Result<DemandEnvelope, UpdateError> {
    let mut result = DemandEnvelope::default();
    for body in &evidence.bodies {
        budget.visit()?;
        budget.records(1)?;
        let origin = &body.requirement.origin;
        budget.application(origin)?;
        result.applications.push(origin.clone());
        result.bodies.push(body.requirement.clone());
    }
    for target in &evidence.targets {
        budget.visit()?;
        budget.records(1)?;
        result
            .requirements
            .push(CallRequirement::Direct(target.application.clone()));
    }
    for selection in &evidence.selections {
        budget.visit()?;
        budget.records(1)?;
        result.requirements.push(selection.clone());
    }
    Ok(result)
}

/// Deduplicate exact canonical records without replacing the installation's history.
/// Different versions of the same body origin retain both historical edge sets.
pub fn union_demands(
    previous: &DemandEnvelope,
    candidate: &DemandEnvelope,
    budget: &mut Budget<'_>,
) -> Result<DemandEnvelope, UpdateError> {
    let mut references = HashSet::new();
    let cancel = budget.cancel;
    for envelope in [previous, candidate] {
        envelope.visit_definition_ids(
            &mut |id| {
                budget.visit().map_err(|error| match error {
                    UpdateError::Cancelled => DefinitionReferenceError::Cancelled,
                    _ => DefinitionReferenceError::LimitExceeded,
                })?;
                references.insert(id.clone());
                Ok(())
            },
            cancel,
        )?;
    }
    let encoding = PortableDefinitionTable::encode(&references).map_err(wire_error)?;
    let mut result = DemandEnvelope::default();
    let mut applications = HashSet::new();
    for application in previous.applications.iter().chain(&candidate.applications) {
        budget.visit()?;
        let key = application_key(application, &encoding, budget)?;
        if !applications.contains(&key) {
            budget.application(application)?;
            applications.insert(key);
            result.applications.push(application.clone());
        }
    }
    let mut bodies = HashSet::new();
    for body in previous.bodies.iter().chain(&candidate.bodies) {
        budget.visit()?;
        let key = body_key(body, &encoding, budget)?;
        if bodies.insert(key) {
            result.bodies.push(body.clone());
        }
    }
    let mut calls = HashSet::new();
    for call in previous.requirements.iter().chain(&candidate.requirements) {
        budget.visit()?;
        let key = call_key(call, &encoding, budget)?;
        if calls.insert(key) {
            result.requirements.push(call.clone());
        }
    }
    Ok(result)
}

/// Check candidate coverage without compiling or selecting replacement impls.
/// Unknown does not imply empty closure: publication demands retain all known current
/// applications. Every known concrete edge requires a candidate target, and
/// missing native registration is an error. `catalog` must contain the candidate's
/// linked proof contracts in the same correspondence scope as coverage and history.
pub fn check_coverage(
    envelope: &DemandEnvelope,
    coverage: &Coverage<'_>,
    catalog: &ProofCatalog<'_>,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    walk(envelope, coverage, catalog, false, budget).map(|_| ())
}

/// Expand a batch of missing candidate products using exactly the admission walker.
/// Inputs share one DeclarationCorrespondence scope. The compiler applies these
/// requests through its existing planner, unions the resulting candidate summaries,
/// and repeats with the same budget until empty; it then runs strict admission.
/// Missing retained certificates are errors, not requests to reconstruct historical
/// code. Runtime must never invoke a compiler.
/// Uses the same candidate catalog and exact closure checks as coverage; an
/// existing but incompatible body is an error, not a compilation request.
/// Missing native applications use the existing function-product queue; a request
/// is not registration evidence, and strict coverage still requires checked imports.
pub fn expand_requests(
    envelope: &DemandEnvelope,
    coverage: &Coverage<'_>,
    catalog: &ProofCatalog<'_>,
    budget: &mut Budget<'_>,
) -> Result<DemandRequests, UpdateError> {
    walk(envelope, coverage, catalog, true, budget)
}

fn walk(
    envelope: &DemandEnvelope,
    coverage: &Coverage<'_>,
    catalog: &ProofCatalog<'_>,
    collect_requests: bool,
    budget: &mut Budget<'_>,
) -> Result<DemandRequests, UpdateError> {
    // This immutable candidate view owns every importing witness environment.
    // Index exact applications once so repeated calls do not rescan all imports.
    let mut native_indices = HashMap::<_, Vec<_>>::new();
    for (index, native) in coverage.natives.iter().enumerate() {
        budget.visit()?;
        budget.records(1)?;
        budget.key(&native.import.instance)?;
        native_indices
            .entry(native.import.instance.clone())
            .or_default()
            .push(index);
    }
    let mut walker = Walker {
        native_indices,
        coverage,
        catalog,
        requests: Requests::new(collect_requests),
        depth: 0,
        current_bodies: HashMap::new(),
        pending: VecDeque::new(),
        seen: HashSet::new(),
        bodies: HashMap::new(),
        targets: HashMap::new(),
        native_seen: HashSet::new(),
        native_validated: HashSet::new(),
    };
    for (index, body) in envelope.bodies.iter().enumerate() {
        budget.visit()?;
        budget.key(&body.origin)?;
        walker.bodies.entry(&body.origin).or_default().push(index);
    }
    for body in &coverage.evidence.bodies {
        budget.visit()?;
        budget.key(&body.requirement.origin)?;
        if walker
            .current_bodies
            .insert(&body.requirement.origin, body)
            .is_some()
        {
            return Err(UpdateError::InvalidEvidence);
        }
        let indices = walker
            .bodies
            .get(&body.requirement.origin)
            .ok_or_else(|| UpdateError::MissingBody(body.requirement.origin.clone()))?;
        let mut found = false;
        for index in indices {
            budget.visit()?;
            if envelope.bodies[*index] == body.requirement {
                found = true;
                break;
            }
        }
        if !found {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    for target in &coverage.evidence.targets {
        budget.visit()?;
        budget.key(&target.application)?;
        budget.key(&target.body)?;
        if walker
            .targets
            .insert(&target.application, &target.body)
            .is_some()
        {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    for target in &coverage.evidence.targets {
        walker.direct(target.application.clone(), envelope, budget)?;
    }
    for application in &envelope.applications {
        walker.enqueue(application, budget)?;
    }
    for call in &envelope.requirements {
        walker.call(call, envelope, budget)?;
    }
    // Candidate method inventories must name exact, available executables.
    for method in coverage.methods {
        budget.visit()?;
        if !method.parameters.is_empty() || !method.arguments.is_empty() {
            return Err(UpdateError::InvalidEvidence);
        }
        walker.current(&method.body, envelope, budget)?;
    }
    while let Some(index) = walker.pending.pop_front() {
        budget.visit()?;
        for call in &envelope.bodies[index].calls {
            walker.call(call, envelope, budget)?;
        }
    }
    Ok(walker.requests.finish())
}

struct Walker<'a> {
    coverage: &'a Coverage<'a>,
    catalog: &'a ProofCatalog<'a>,
    requests: Requests,
    depth: usize,
    current_bodies: HashMap<&'a ConcreteFunctionIdentity, &'a BodyRecord>,
    bodies: HashMap<&'a ConcreteFunctionIdentity, Vec<usize>>,
    targets: HashMap<&'a ConcreteFunctionIdentity, &'a ConcreteFunctionIdentity>,
    pending: VecDeque<usize>,
    seen: HashSet<usize>,
    native_indices: HashMap<ConcreteFunctionIdentity, Vec<usize>>,
    native_seen: HashSet<usize>,
    native_validated: HashSet<usize>,
}

impl Walker<'_> {
    fn enqueue(
        &mut self,
        body: &ConcreteFunctionIdentity,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.key(body)?;
        self.enqueue_bounded_body(body, budget)
    }

    fn enqueue_bounded_body(
        &mut self,
        body: &ConcreteFunctionIdentity,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        let indices = self
            .bodies
            .get(body)
            .ok_or_else(|| UpdateError::MissingBody(body.clone()))?;
        for &index in indices {
            budget.visit()?;
            if self.seen.insert(index) {
                budget.application(body)?;
                self.pending.push_back(index);
            }
        }
        Ok(())
    }

    fn current(
        &mut self,
        body: &ConcreteFunctionIdentity,
        envelope: &DemandEnvelope,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.key(body)?;
        if self.current_bodies.contains_key(body) {
            return self.enqueue_bounded_body(body, budget);
        }
        let natives = self.find_natives(body, None, budget)?;
        if !natives.is_empty() {
            for index in natives {
                self.native(index, envelope, budget)?;
            }
            return Ok(());
        }
        self.requests
            .missing(Request::Function(body.clone()), budget)
    }

    fn direct(
        &mut self,
        instance: ConcreteFunctionIdentity,
        envelope: &DemandEnvelope,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.visit()?;
        budget.key(&instance)?;
        if let Some(&target) = self.targets.get(&instance) {
            if self.current_bodies.contains_key(target) {
                return self.enqueue(target, budget);
            }
        } else {
            // Checked generated adapters are exact body-owned routes, not named
            // current targets. Requiring a named target would invent recompilation
            // requests for an adapter already present in the candidate inventory.
            if let Some(body) = self.current_bodies.get(&instance)
                && matches!(&body.classification, BodyClassification::IntrinsicAdapter(origin) if origin == &instance)
            {
                return self.enqueue(&instance, budget);
            }
            let natives = self.find_natives(&instance, None, budget)?;
            if !natives.is_empty() {
                for index in natives {
                    self.native(index, envelope, budget)?;
                }
                return Ok(());
            }
        }
        self.requests.missing(Request::Function(instance), budget)
    }

    fn call(
        &mut self,
        call: &CallRequirement,
        envelope: &DemandEnvelope,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.visit()?;
        if self.depth >= 64 {
            return Err(UpdateError::LimitExceeded);
        }
        self.depth += 1;
        let result = self.call_inner(call, envelope, budget);
        self.depth -= 1;
        result
    }

    fn call_inner(
        &mut self,
        call: &CallRequirement,
        envelope: &DemandEnvelope,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        match call {
            CallRequirement::Direct(instance) => self.direct(instance.clone(), envelope, budget),
            CallRequirement::RetainedBody(body) => self.enqueue(body, budget),
            CallRequirement::Interface(call) => self.interface(call, envelope, budget),
            CallRequirement::Native(import) => {
                let natives = self.find_natives(&import.instance, Some(&import.binding), budget)?;
                if natives.is_empty() {
                    return self
                        .requests
                        .missing(Request::Native(import.instance.clone()), budget);
                }
                let mut matched = false;
                for index in natives {
                    if self.coverage.natives[index].import == import.as_ref() {
                        self.native(index, envelope, budget)?;
                        matched = true;
                    }
                }
                if matched {
                    Ok(())
                } else {
                    Err(UpdateError::InvalidEvidence)
                }
            }
            CallRequirement::Operation(operation) => self.operation(operation, envelope, budget),
            CallRequirement::Construction(construction) => {
                self.witness(construction, envelope, budget)
            }
            CallRequirement::Layout(ty) => {
                if !ty.is_concrete() {
                    return Err(UpdateError::InvalidEvidence);
                }
                ty.check_leaf(budget)?;
                for layout in self.coverage.layouts {
                    budget.visit()?;
                    if layout == ty {
                        return Ok(());
                    }
                }
                self.requests.missing(Request::Layout(ty.clone()), budget)
            }
            // This is not a complete target-set proof. The envelope still requires
            // every previously published target and checked route, independently of
            // this marker. Unknown reentry does not freeze candidate bodies or inventory.
            CallRequirement::Unknown(_) => Ok(()),
        }
    }

    fn interface(
        &mut self,
        call: &InterfaceCallContract,
        envelope: &DemandEnvelope,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        let interface = &call.interface;
        let ty = Ty::interface(interface.clone());
        if call.receiver.is_some() || !call.arguments.is_empty() || !ty.is_concrete() {
            return Err(UpdateError::InvalidEvidence);
        }
        ty.check_leaf(budget)?;
        // Dynamic coverage tracks current admissible implementations, including newly added receivers.
        for method in self.coverage.methods {
            budget.visit()?;
            if method.slot != call.method_slot
                || method.interface.declaration != interface.declaration
                || method.interface.arguments != interface.arguments
                || !interface
                    .associated_types
                    .iter()
                    .all(|(id, ty)| method.interface.associated_types.get(id) == Some(ty))
            {
                continue;
            }
            self.current(&method.body, envelope, budget)?;
        }
        for operation in &call.operations {
            self.operation(operation, envelope, budget)?;
        }
        for construction in &call.constructions {
            self.witness(construction, envelope, budget)?;
        }
        Ok(())
    }

    fn construction(
        &mut self,
        application: &InterfaceTableApplication,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        application.check_leaf(budget)?;
        for available in self.coverage.constructions {
            budget.visit()?;
            if available == application {
                return Ok(());
            }
        }
        self.requests
            .missing(Request::Construction(application.clone()), budget)
    }
}
