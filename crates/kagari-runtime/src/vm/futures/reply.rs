//! A single owned Rust result, encoded only by the receiving actor.

use std::sync::Arc;

use crate::{
    code::Descriptors,
    vm::{Execution, Fault, TypedRoot, conversion::element::Write},
};

type Encode =
    Box<dyn FnOnce(&mut Execution<'_>, Arc<Descriptors>) -> Result<TypedRoot, Fault> + Send>;

/// Keep the execution capability private to the VM. Only the Rust payload
/// crosses threads. The actor supplies the original descriptors at consumption.
pub(crate) struct OwnedReply(Encode);

impl OwnedReply {
    pub(crate) fn new<T: Write + Send + 'static>(value: T) -> Self {
        Self(Box::new(move |execution, descriptors| {
            execution.encode_pending(value, descriptors)
        }))
    }

    pub(super) fn encode(
        self,
        execution: &mut Execution<'_>,
        descriptors: Arc<Descriptors>,
    ) -> Result<TypedRoot, Fault> {
        (self.0)(execution, descriptors)
    }
}
