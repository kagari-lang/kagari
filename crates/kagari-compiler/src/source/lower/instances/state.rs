//! Owned planner inventories survive processing contexts and candidate snapshots.

use crate::source::lower::{
    BoxingProofs,
    instances::{Instance, InstanceKey, InterfaceBridgeRequest, lexical_sites::LexicalSites},
    layouts::LayoutRoot,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    exec_types::InterfaceTableApplication, native_import::NativeImport, statics::StaticDescriptor,
};
use kagari_types::ty::Ty;

use kagari_mir::ids::InstanceId;
use kagari_source::diagnostic::Diagnostic;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Default)]
pub(in crate::source::lower) struct InstanceState {
    pub instances: Vec<Instance>,
    pub static_slots: Vec<StaticDescriptor<InstanceId>>,
    pub layout_roots: Vec<LayoutRoot>,
    pub host_types: BTreeSet<DefinitionId>,
    pub interface_bridges: Vec<InterfaceBridgeRequest>,
    pub native_targets: Vec<NativeImport>,
    pub interface_instances: Vec<InterfaceTableApplication>,
    pub boxing_proofs: Vec<BoxingProofs>,
    pub keys: HashMap<InstanceKey, InstanceId>,

    pub(super) lexical_sites: LexicalSites,
    pub generic_count: usize,
    pub interfaces: HashSet<(DefinitionId, Vec<Ty>)>,
    pub instruction_count: usize,
    pub failure: Option<Diagnostic>,
}
