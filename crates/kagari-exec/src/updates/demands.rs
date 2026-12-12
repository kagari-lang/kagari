//! Cumulative concrete obligations and shared candidate coverage checks.
mod native;
mod requests;
mod witnesses;

use crate::{
    call_contracts::{construction::ConstructionMethod, interface::InterfaceCallContract},
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, proofs::ProofCatalog},
    native_import::NativeImport,
    updates::{
        BodyClassification, BodyRequirement, CallRequirement, CurrentTarget, DemandEnvelope,
        DemandRequests, UpdateEvidence,
        demands::{
            native::NativeIndex,
            requests::{Request, Requests},
        },
        limits::{Budget, UpdateError},
        wire::{account_call, accounting_encoding, shape::LeafShape},
    },
};
use kagari_base::identity::ModuleIdentity;
use kagari_types::ty::Ty;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

/// A checked installed native application and optional trusted complete closure.
/// None remains unknown, not a sealed primitive. Coverage still retains all known
/// published applications and visits the import's checked callable/result adapters.
#[derive(Clone)]
pub struct NativeClosure<'a> {
    pub importer: Cow<'a, ModuleIdentity>,
    pub import: Cow<'a, NativeImport>,
    pub callbacks: Option<&'a [CallRequirement]>,
}

impl<'a> NativeClosure<'a> {
    pub fn borrowed(importer: &'a ModuleIdentity, import: &'a NativeImport) -> Self {
        Self {
            importer: Cow::Borrowed(importer),
            import: Cow::Borrowed(import),
            callbacks: None,
        }
    }

    pub fn owned(importer: ModuleIdentity, import: NativeImport) -> Self {
        Self {
            importer: Cow::Owned(importer),
            import: Cow::Owned(import),
            callbacks: None,
        }
    }
}

/// Call facts shared by lowered bodies and verified installation projections.
pub struct DemandBody {
    pub requirement: BodyRequirement,
    pub classification: BodyClassification,
}

/// A candidate's local body inventory. Verified products carry the checked
/// target mapping. The planner derives provisional targets only for lowered bodies.
pub struct Publication<'a> {
    pub bodies: Vec<(&'a BodyRequirement, &'a BodyClassification)>,
    pub targets: Option<&'a [CurrentTarget]>,
    pub selections: &'a [CallRequirement],
}

impl<'a> Publication<'a> {
    pub fn verified(evidence: &'a UpdateEvidence) -> Self {
        Self {
            bodies: evidence
                .bodies
                .iter()
                .map(|body| (&body.requirement, &body.classification))
                .collect(),
            targets: Some(&evidence.targets),
            selections: &evidence.selections,
        }
    }
}

/// Candidate-owned catalogs. Methods enumerate all admissible checked
/// implementations, including new receivers. Prior contracts must have
/// passed declaration preservation. No record here authenticates itself.
pub struct Coverage<'a> {
    pub publication: Publication<'a>,
    pub methods: &'a [ConstructionMethod],
    pub constructions: &'a [InterfaceTableApplication],
    pub layouts: &'a [Ty],
    pub natives: &'a [NativeClosure<'a>],
}

/// Extract the concrete obligations of one independently verified product.
/// Offline producers can use these as planning inputs. Only installation
/// admission supplies the authoritative base and checks successor coverage.
pub fn publication_demands(
    evidence: &UpdateEvidence,
    budget: &mut Budget<'_>,
) -> Result<DemandEnvelope, UpdateError> {
    let publication = Publication::verified(evidence);
    let inventory = CandidateIndex::new(&publication, budget)?;
    inventory.obligations(&DemandEnvelope::default(), &publication, budget)
}

/// Resolve every inherited and new obligation against this verified candidate.
/// Return the prospective union only on success. The caller commits it together
/// with the exact image against which the check ran.
pub fn check_coverage(
    previous: &DemandEnvelope,
    coverage: &Coverage<'_>,
    catalog: &ProofCatalog<'_>,
    budget: &mut Budget<'_>,
) -> Result<DemandEnvelope, UpdateError> {
    if coverage.publication.targets.is_none() {
        return Err(UpdateError::InvalidEvidence);
    }
    let inventory = CandidateIndex::new(&coverage.publication, budget)?;
    let next = inventory.obligations(previous, &coverage.publication, budget)?;
    check(inventory, &next, coverage, catalog, false, budget)?;
    Ok(next)
}

/// Find missing candidate products for the compiler's incremental planner.
/// No intermediate batch can grant execution authority or modify history.
pub fn expand_requests(
    previous: &DemandEnvelope,
    coverage: &Coverage<'_>,
    catalog: &ProofCatalog<'_>,
    budget: &mut Budget<'_>,
) -> Result<DemandRequests, UpdateError> {
    let inventory = CandidateIndex::new(&coverage.publication, budget)?;
    check(inventory, previous, coverage, catalog, true, budget)
}

/// Exact children live in this inventory for one check only. All bodies are
/// roots, including generated code that can escape through unknown reentry.
struct CandidateIndex<'a> {
    bodies: HashMap<&'a ConcreteFunctionIdentity, &'a BodyClassification>,
    targets: HashMap<Cow<'a, ConcreteFunctionIdentity>, &'a ConcreteFunctionIdentity>,
}

impl<'a> CandidateIndex<'a> {
    fn new(publication: &Publication<'a>, budget: &mut Budget<'_>) -> Result<Self, UpdateError> {
        let mut inventory = Self {
            bodies: HashMap::new(),
            targets: HashMap::new(),
        };
        for &(body, classification) in &publication.bodies {
            budget.application(&body.origin)?;
            if inventory
                .bodies
                .insert(&body.origin, classification)
                .is_some()
            {
                return Err(UpdateError::InvalidEvidence);
            }
            if publication.targets.is_none()
                && let BodyClassification::Named(declaration) = classification
            {
                let application = ConcreteFunctionIdentity {
                    generated: None,
                    declaration: declaration.clone(),
                    arguments: body.origin.arguments.clone(),
                };
                inventory.target(Cow::Owned(application), &body.origin, budget)?;
            }
        }
        if let Some(targets) = publication.targets {
            for target in targets {
                inventory.target(Cow::Borrowed(&target.application), &target.body, budget)?;
            }
        }
        Ok(inventory)
    }

    fn target(
        &mut self,
        application: Cow<'a, ConcreteFunctionIdentity>,
        body: &'a ConcreteFunctionIdentity,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.visit()?;
        budget.key(&application)?;
        budget.key(body)?;
        if self.targets.insert(application, body).is_some() {
            return Err(UpdateError::InvalidEvidence);
        }
        Ok(())
    }

    fn local(
        &self,
        body: &ConcreteFunctionIdentity,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.key(body)?;
        if !self.bodies.contains_key(body) {
            return Err(UpdateError::MissingBody(body.clone()));
        }
        Ok(())
    }

    fn obligations(
        &self,
        previous: &DemandEnvelope,
        publication: &Publication<'_>,
        budget: &mut Budget<'_>,
    ) -> Result<DemandEnvelope, UpdateError> {
        let mut targets = Vec::new();
        for target in publication.targets.ok_or(UpdateError::InvalidEvidence)? {
            budget.visit()?;
            targets.push(CallRequirement::Direct(target.application.clone()));
        }
        let mut calls = Vec::new();
        for call in &previous.requirements {
            budget.visit()?;
            if matches!(call, CallRequirement::RetainedBody(_)) {
                return Err(UpdateError::InvalidEvidence);
            }
            calls.push(call);
        }
        calls.extend(&targets);
        for call in publication.selections {
            budget.visit()?;
            calls.push(call);
        }
        for &(body, _) in &publication.bodies {
            budget.visit()?;
            for call in &body.calls {
                budget.visit()?;
                check_importer(body, call)?;
                calls.push(call);
            }
        }
        let encoding = accounting_encoding(calls.iter().copied(), budget)?;
        let mut seen = HashSet::new();
        let mut next = DemandEnvelope::default();
        for call in calls {
            budget.visit()?;
            account_call(call, &encoding, budget)?;
            match call {
                CallRequirement::RetainedBody(body) => self.local(body, budget)?,
                CallRequirement::Unknown(_) => {}
                _ => {
                    if let CallRequirement::Direct(instance) = call {
                        budget.application(instance)?;
                    }
                    if seen.insert(call) {
                        next.requirements.push(call.clone());
                    }
                }
            }
        }
        Ok(next)
    }
}

fn check_importer(body: &BodyRequirement, call: &CallRequirement) -> Result<(), UpdateError> {
    if let CallRequirement::Native(witness) = call
        && &witness.importer != body.origin.module()
    {
        return Err(UpdateError::InvalidEvidence);
    }
    Ok(())
}

fn check<'a>(
    inventory: CandidateIndex<'a>,
    envelope: &DemandEnvelope,
    coverage: &'a Coverage<'a>,
    catalog: &'a ProofCatalog<'a>,
    collect_requests: bool,
    budget: &mut Budget<'_>,
) -> Result<DemandRequests, UpdateError> {
    let mut walker = CoverageCheck {
        natives: NativeIndex::new(coverage.natives, budget)?,
        coverage,
        catalog,
        requests: Requests::new(collect_requests),
        depth: 0,
        inventory,
        native_seen: HashSet::new(),
    };
    for call in &envelope.requirements {
        walker.call(call, budget)?;
    }
    if collect_requests {
        // Planning runs before the final envelope is built. Visit every
        // lowered body's edges directly, with no historical graph expansion.
        for &(body, _) in &coverage.publication.bodies {
            budget.visit()?;
            for call in &body.calls {
                check_importer(body, call)?;
                walker.call(call, budget)?;
            }
        }
        for call in coverage.publication.selections {
            walker.call(call, budget)?;
        }
        if let Some(targets) = coverage.publication.targets {
            for target in targets {
                walker.direct(&target.application, budget)?;
            }
        }
    }
    // Every checked table supplies its whole method inventory. This includes
    // new receivers even when the candidate itself has no dynamic call sites.
    for method in coverage.methods {
        budget.visit()?;
        if !method.parameters.is_empty() || !method.arguments.is_empty() {
            return Err(UpdateError::InvalidEvidence);
        }
        walker.current(&method.body, budget)?;
    }
    Ok(walker.requests.finish())
}

struct CoverageCheck<'a> {
    coverage: &'a Coverage<'a>,
    catalog: &'a ProofCatalog<'a>,
    requests: Requests,
    depth: usize,
    inventory: CandidateIndex<'a>,
    natives: NativeIndex<'a>,
    native_seen: HashSet<usize>,
}

impl CoverageCheck<'_> {
    fn current(
        &mut self,
        body: &ConcreteFunctionIdentity,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.key(body)?;
        if self.inventory.bodies.contains_key(body) {
            return Ok(());
        }
        if self.native_application(body, None, budget)? {
            return Ok(());
        }
        self.requests
            .missing(Request::Function(body.clone()), budget)
    }

    fn direct(
        &mut self,
        instance: &ConcreteFunctionIdentity,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.visit()?;
        budget.key(instance)?;
        if let Some(&target) = self.inventory.targets.get(instance) {
            if self.inventory.bodies.contains_key(target) {
                return Ok(());
            }
        } else {
            // Checked generated adapters are exact body-owned routes, not named
            // current targets. Requiring a named target would invent recompilation
            // requests for an adapter already present in the candidate inventory.
            if let Some(body) = self.inventory.bodies.get(instance)
                && matches!(body, BodyClassification::IntrinsicAdapter(origin) if origin == instance)
            {
                return Ok(());
            }
            if self.native_application(instance, None, budget)? {
                return Ok(());
            }
        }
        self.requests
            .missing(Request::Function(instance.clone()), budget)
    }

    fn call(&mut self, call: &CallRequirement, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
        budget.visit()?;
        if self.depth >= 64 {
            return Err(UpdateError::LimitExceeded);
        }
        self.depth += 1;
        let result = self.call_inner(call, budget);
        self.depth -= 1;
        result
    }

    fn call_inner(
        &mut self,
        call: &CallRequirement,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        match call {
            CallRequirement::Direct(instance) => self.direct(instance, budget),
            CallRequirement::RetainedBody(body) => self.inventory.local(body, budget),
            CallRequirement::Interface(call) => self.interface(call, budget),
            CallRequirement::Native(witness) => self.native_witness(witness, budget),
            CallRequirement::Operation(operation) => self.operation(operation, budget),
            CallRequirement::Construction(construction) => self.witness(construction, budget),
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
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        let interface = &call.interface;
        let ty = Ty::interface(interface.clone());
        if call.receiver.is_some() || !call.arguments.is_empty() || !ty.is_concrete() {
            return Err(UpdateError::InvalidEvidence);
        }
        ty.check_leaf(budget)?;
        // Method targets are checked once for the whole candidate inventory.
        for operation in &call.operations {
            self.operation(operation, budget)?;
        }
        for construction in &call.constructions {
            self.witness(construction, budget)?;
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
