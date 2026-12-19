//! Cumulative concrete obligations and shared candidate coverage checks.
mod native;
mod requests;
mod witnesses;

use crate::{
    call_contracts::{construction::ConstructionMethod, interface::InterfaceCallContract},
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    native_import::NativeImport,
    updates::{
        BodyClassification, BodyRequirement, CallRequirement, CurrentTarget, DemandEnvelope,
        DemandRequests, UpdateError, UpdateEvidence,
        demands::{
            native::NativeIndex,
            requests::{Request, Requests},
        },
        shape::LeafShape,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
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
    cancel: &CancellationToken,
) -> Result<DemandEnvelope, UpdateError> {
    let publication = Publication::verified(evidence);
    let inventory = CandidateIndex::new(&publication, cancel)?;
    inventory.obligations(&DemandEnvelope::default(), &publication, &[], cancel)
}

/// Resolve every inherited and new obligation against this verified candidate.
/// Return the prospective union only on success. The caller commits it together
/// with the exact image against which the check ran.
pub fn check_coverage(
    previous: &DemandEnvelope,
    coverage: &Coverage<'_>,
    cancel: &CancellationToken,
) -> Result<DemandEnvelope, UpdateError> {
    if coverage.publication.targets.is_none() {
        return Err(UpdateError::InvalidEvidence);
    }
    let inventory = CandidateIndex::new(&coverage.publication, cancel)?;
    let next = inventory.obligations(previous, &coverage.publication, coverage.layouts, cancel)?;
    check(inventory, &next, coverage, false, cancel)?;
    Ok(next)
}

/// Find missing candidate products for the compiler's incremental planner.
/// No intermediate batch can grant execution authority or modify history.
pub fn expand_requests(
    previous: &DemandEnvelope,
    coverage: &Coverage<'_>,
    cancel: &CancellationToken,
) -> Result<DemandRequests, UpdateError> {
    let inventory = CandidateIndex::new(&coverage.publication, cancel)?;
    check(inventory, previous, coverage, true, cancel)
}

/// Exact children live in this inventory for one check only. All bodies are
/// roots, including generated code that can escape through unknown reentry.
struct CandidateIndex<'a> {
    bodies: HashMap<&'a ConcreteFunctionIdentity, &'a BodyClassification>,
    targets: HashMap<Cow<'a, ConcreteFunctionIdentity>, &'a ConcreteFunctionIdentity>,
}

impl<'a> CandidateIndex<'a> {
    fn new(publication: &Publication<'a>, cancel: &CancellationToken) -> Result<Self, UpdateError> {
        let mut inventory = Self {
            bodies: HashMap::new(),
            targets: HashMap::new(),
        };
        for &(body, classification) in &publication.bodies {
            body.origin.check_leaf(cancel)?;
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
                inventory.target(Cow::Owned(application), &body.origin, cancel)?;
            }
        }
        if let Some(targets) = publication.targets {
            for target in targets {
                inventory.target(Cow::Borrowed(&target.application), &target.body, cancel)?;
            }
        }
        Ok(inventory)
    }

    fn target(
        &mut self,
        application: Cow<'a, ConcreteFunctionIdentity>,
        body: &'a ConcreteFunctionIdentity,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        cancel.check()?;
        application.check_leaf(cancel)?;
        body.check_leaf(cancel)?;
        if self.targets.insert(application, body).is_some() {
            return Err(UpdateError::InvalidEvidence);
        }
        Ok(())
    }

    fn local(
        &self,
        body: &ConcreteFunctionIdentity,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        body.check_leaf(cancel)?;
        if !self.bodies.contains_key(body) {
            return Err(UpdateError::MissingBody(body.clone()));
        }
        Ok(())
    }

    fn obligations(
        &self,
        previous: &DemandEnvelope,
        publication: &Publication<'_>,
        layouts: &[Ty],
        cancel: &CancellationToken,
    ) -> Result<DemandEnvelope, UpdateError> {
        // Layouts survive even if optimization removed the last visible
        // constructor. Source updates must request them before linking.
        let mut targets = Vec::new();
        for layout in layouts {
            cancel.check()?;
            targets.push(CallRequirement::Layout(layout.clone()));
        }
        for target in publication.targets.ok_or(UpdateError::InvalidEvidence)? {
            cancel.check()?;
            targets.push(CallRequirement::Direct(target.application.clone()));
        }
        let mut calls = Vec::new();
        for call in &previous.requirements {
            cancel.check()?;
            if matches!(call, CallRequirement::RetainedBody(_)) {
                return Err(UpdateError::InvalidEvidence);
            }
            calls.push(call);
        }
        calls.extend(&targets);
        for call in publication.selections {
            cancel.check()?;
            calls.push(call);
        }
        for &(body, _) in &publication.bodies {
            cancel.check()?;
            for call in &body.calls {
                cancel.check()?;
                check_importer(body, call)?;
                calls.push(call);
            }
        }
        let mut seen = HashSet::new();
        let mut next = DemandEnvelope::default();
        for call in calls {
            cancel.check()?;
            call.check_leaf(cancel)?;
            match call {
                CallRequirement::RetainedBody(body) => self.local(body, cancel)?,
                CallRequirement::Unknown(_) => {}
                _ => {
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
    collect_requests: bool,
    cancel: &CancellationToken,
) -> Result<DemandRequests, UpdateError> {
    let mut layouts = HashSet::new();
    for ty in coverage.layouts {
        cancel.check()?;
        layouts.insert(ty);
    }
    let mut walker = CoverageCheck {
        layouts,
        natives: NativeIndex::new(coverage.natives, cancel)?,
        coverage,
        requests: Requests::new(collect_requests),
        depth: 0,
        inventory,
        native_seen: HashSet::new(),
    };
    for call in &envelope.requirements {
        walker.call(call, cancel)?;
    }
    if collect_requests {
        // Planning runs before the final envelope is built. Visit every
        // lowered body's edges directly, with no historical graph expansion.
        for &(body, _) in &coverage.publication.bodies {
            cancel.check()?;
            for call in &body.calls {
                check_importer(body, call)?;
                walker.call(call, cancel)?;
            }
        }
        for call in coverage.publication.selections {
            walker.call(call, cancel)?;
        }
        if let Some(targets) = coverage.publication.targets {
            for target in targets {
                walker.direct(&target.application, cancel)?;
            }
        }
    }
    // Every checked table supplies its whole method inventory. This includes
    // new receivers even when the candidate itself has no dynamic call sites.
    for method in coverage.methods {
        cancel.check()?;
        if !method.parameters.is_empty() || !method.arguments.is_empty() {
            return Err(UpdateError::InvalidEvidence);
        }
        walker.current(&method.body, cancel)?;
    }
    Ok(walker.requests.finish())
}

struct CoverageCheck<'a> {
    layouts: HashSet<&'a Ty>,
    coverage: &'a Coverage<'a>,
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
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        body.check_leaf(cancel)?;
        if self.inventory.bodies.contains_key(body) {
            return Ok(());
        }
        if self.native_application(body, None, cancel)? {
            return Ok(());
        }
        self.requests
            .missing(Request::Function(body.clone()), cancel)
    }

    fn direct(
        &mut self,
        instance: &ConcreteFunctionIdentity,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        cancel.check()?;
        instance.check_leaf(cancel)?;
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
            if self.native_application(instance, None, cancel)? {
                return Ok(());
            }
        }
        self.requests
            .missing(Request::Function(instance.clone()), cancel)
    }

    fn call(
        &mut self,
        call: &CallRequirement,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        cancel.check()?;
        if self.depth >= 64 {
            return Err(UpdateError::LimitExceeded);
        }
        self.depth += 1;
        let result = self.call_inner(call, cancel);
        self.depth -= 1;
        result
    }

    fn call_inner(
        &mut self,
        call: &CallRequirement,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        match call {
            CallRequirement::Direct(instance) => self.direct(instance, cancel),
            CallRequirement::RetainedBody(body) => self.inventory.local(body, cancel),
            CallRequirement::Interface(call) => self.interface(call, cancel),
            CallRequirement::Native(witness) => self.native_witness(witness, cancel),
            CallRequirement::Operation(operation) => self.operation(operation, cancel),
            CallRequirement::Construction(construction) => self.witness(construction, cancel),
            CallRequirement::Layout(ty) => {
                if !ty.is_concrete() {
                    return Err(UpdateError::InvalidEvidence);
                }
                ty.check_leaf(cancel)?;
                if self.layouts.contains(ty) {
                    return Ok(());
                }
                self.requests.missing(Request::Layout(ty.clone()), cancel)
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
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        let interface = &call.interface;
        let ty = Ty::interface(interface.clone());
        if !ty.is_concrete() {
            return Err(UpdateError::InvalidEvidence);
        }
        ty.check_leaf(cancel)
    }

    fn construction(
        &mut self,
        application: &InterfaceTableApplication,
        cancel: &CancellationToken,
    ) -> Result<(), UpdateError> {
        application.check_leaf(cancel)?;
        for available in self.coverage.constructions {
            cancel.check()?;
            if available == application {
                return Ok(());
            }
        }
        self.requests
            .missing(Request::Construction(application.clone()), cancel)
    }
}
