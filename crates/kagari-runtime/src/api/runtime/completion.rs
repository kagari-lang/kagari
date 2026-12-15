//! Actor-local Future inputs paired with detached, one-shot producers.

use std::marker::PhantomData;

use crate::{
    api::value::{FutureRoot, Parameter, StringRoot, ValueType},
    host::HostError,
    scalar::Scalar,
    task::Completion as Endpoint,
    vm::{ExecutionError, Fault, Value},
};

use super::Runtime;

impl Runtime {
    /// Create an input for this actor and a producer that may move to another
    /// thread. Scalars use their own carrier. `pending::<String>()` returns
    /// a `FutureRoot<StringRoot>` and keeps string allocation on the actor.
    pub fn pending<T: PendingValue>(
        &mut self,
    ) -> Result<(FutureRoot<T::Carrier>, Completion<T>), ExecutionError> {
        let (root, endpoint) = self.vm.pending_future(<T::Carrier as Parameter>::ty())?;
        Ok((FutureRoot::new(root), Completion::new(endpoint)))
    }

    /// Create a separate one-shot input in this actor for an existing producer.
    /// Cancelling a wait does not cancel the producer or its other inputs.
    /// An input created after completion observes the original Rust string.
    pub fn pending_string_waiter(
        &mut self,
        producer: &Completion<String>,
    ) -> Result<FutureRoot<StringRoot>, ExecutionError> {
        Ok(FutureRoot::new(
            self.vm.pending_string_waiter(&producer.endpoint)?,
        ))
    }
}

/// A detached producer. Dropping it unfinished cancels its outstanding inputs.
/// The endpoint holds Rust data only and cannot run script or access the heap.
pub struct Completion<T> {
    endpoint: Endpoint,
    output: PhantomData<fn(T)>,
}

impl<T: PendingValue> Completion<T> {
    pub(crate) fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            output: PhantomData,
        }
    }

    /// Publish once. Acceptance does not guarantee successful actor conversion.
    /// Returns false if completion, failure or retirement already won.
    pub fn complete(&self, value: T) -> Result<bool, ExecutionError> {
        value.publish(&self.endpoint).map_err(Into::into)
    }

    /// Publish a Host failure to all outstanding inputs in the same one-shot race.
    pub fn fail(&self, error: HostError) -> bool {
        self.endpoint.fail(error)
    }
}

/// Exact mapping from a detached Rust result to its actor-local carrier.
#[allow(private_bounds, reason = "only Runtime defines completion transport")]
pub trait PendingValue: Publish + Send + 'static {
    type Carrier: ValueType;
}

trait Publish {
    fn publish(self, endpoint: &Endpoint) -> Result<bool, Fault>;
}

impl<T: Scalar + Send> PendingValue for T {
    type Carrier = T;
}

impl<T: Scalar> Publish for T {
    fn publish(self, endpoint: &Endpoint) -> Result<bool, Fault> {
        let value = if T::TYPE == <() as Scalar>::TYPE {
            Value::Unit
        } else {
            Value::Scalar(self.encode())
        };
        endpoint.complete(value)
    }
}

impl PendingValue for String {
    type Carrier = StringRoot;
}

impl Publish for String {
    fn publish(self, endpoint: &Endpoint) -> Result<bool, Fault> {
        endpoint.complete_string(self)
    }
}
