//! A preselected conversion from a native body's concrete result to its interface.
use crate::exec_types::InterfaceTableApplication;
use kagari_types::ty::{GenericParam, Ty, validation::types_in_scope};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NativeResultAdapter {
    pub receiver: Ty,
    pub implementation: InterfaceTableApplication,
}

impl NativeResultAdapter {
    pub fn structurally_valid(&self, parameters: &[GenericParam]) -> bool {
        self.implementation
            .key
            .authored()
            .is_some_and(|id| !id.is_root())
            && self.implementation.arguments.len() <= 4096
            && types_in_scope(
                self.implementation.arguments.iter().chain([&self.receiver]),
                parameters,
                &Default::default(),
            )
    }
}

mod references;
