//! A single owned Rust result, encoded only by the receiving actor.

use std::sync::Arc;

use crate::{
    code::CodeLease,
    vm::{Execution, Fault, TypedRoot, dto::element::Write},
};

type Encode =
    Box<dyn FnOnce(&mut Execution<'_>, Arc<CodeLease>) -> Result<TypedRoot, Fault> + Send>;

/// Keep the execution capability private to the VM. Only the Rust payload
/// crosses threads. The actor supplies its retained lease at consumption.
pub(crate) struct OwnedReply(Encode);

impl OwnedReply {
    pub(crate) fn new<T: Write + Send + 'static>(value: T) -> Self {
        Self(Box::new(move |execution, lease| {
            execution.encode_pending(value, lease)
        }))
    }

    pub(super) fn encode(
        self,
        execution: &mut Execution<'_>,
        lease: Arc<CodeLease>,
    ) -> Result<TypedRoot, Fault> {
        (self.0)(execution, lease)
    }
}
