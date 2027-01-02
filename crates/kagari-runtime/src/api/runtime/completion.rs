//! Actor-local Future inputs paired with detached, one-shot producers.

use std::marker::PhantomData;

use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::Ty;

use crate::{
    api::value::{FutureRoot, StringRoot},
    host::HostError,
    scalar::Scalar,
    task::Completion as Endpoint,
    vm::{
        ExecutionError, Fault, Value,
        conversion::element::{Element, Types},
        futures::reply::OwnedReply,
    },
};

use super::{
    Runtime,
    conversion::{Aggregate, CallResult, Root},
    dynamic::{ValType, Value as DynamicValue},
};

impl Runtime {
    /// Create an input for this actor and a producer that may move to another
    /// thread. Scalars use their own carrier. `pending::<String>()` returns
    /// a `FutureRoot<StringRoot>` and keeps string allocation on the actor.
    /// Structural replies use `FutureRoot<Root<T>>`. The installed schema
    /// must describe a detached value, including every nested field.
    pub fn pending<T: PendingValue>(
        &mut self,
    ) -> Result<(FutureRoot<T::Carrier>, Completion<T>), ExecutionError> {
        if T::NEEDS_LEASE {
            self.vm.admit(&CancellationToken::default())?;
        }
        let ty = T::pending_type(self.vm.conversion_types()).ok_or(Fault::InvalidCompletion)?;
        let (root, endpoint) = if T::NEEDS_LEASE {
            self.vm.pending_owned(ty)?
        } else {
            self.vm.pending_future(ty)?
        };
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

/// A one-shot, detached producer for a dynamic pending provider. Dropping it
/// unfinished cancels the wait. No operation touches the actor or runs script.
pub struct DynamicCompletion(pub(crate) Endpoint);

impl DynamicCompletion {
    /// Publish an exact scalar or owned string. Invalid values leave the endpoint
    /// open. A valid reply returns false if already completed or retired.
    pub fn complete(&self, value: DynamicValue) -> Result<bool, ExecutionError> {
        let expected =
            ValType::builtin(self.0.builtin_result()?).map_err(|_| Fault::InvalidCompletion)?;
        let actual = value.ty();
        if actual != expected {
            return Err(Fault::ArgumentTypeMismatch {
                index: 0,
                expected,
                actual,
            }
            .into());
        }
        Ok(match value {
            DynamicValue::String(text) => self.0.complete_string(text)?,
            DynamicValue::Unit => self.0.complete(Value::Unit)?,
            scalar => {
                let bits = scalar.scalar_bits().ok_or(Fault::InvalidCompletion)?;
                self.0.complete(Value::Scalar(bits))?
            }
        })
    }

    /// Publish a Host failure. Returns true only if this failure won.
    pub fn fail(&self, error: HostError) -> bool {
        self.0.fail(error)
    }

    /// Cancel the input and signal its producer token. Returns true only if this call won.
    pub fn cancel(&self) -> bool {
        self.0.cancel()
    }
}

/// Exact mapping from a detached Rust result to its actor-local carrier.
#[allow(private_bounds, reason = "only Runtime defines completion transport")]
pub trait PendingValue: Publish + Send + 'static {
    type Carrier: CallResult;
}

pub(crate) trait Publish: Element {
    const NEEDS_LEASE: bool;

    fn pending_type(mut types: Types<'_>) -> Option<Ty> {
        types.element::<Self>().filter(|ty| types.detached(ty))
    }

    fn publish(self, endpoint: &Endpoint) -> Result<bool, Fault>;
}

macro_rules! scalars {
    ($($ty:ty),+ $(,)?) => {$(
        impl PendingValue for $ty {
            type Carrier = Self;
        }

        impl Publish for $ty {
            const NEEDS_LEASE: bool = false;

            fn publish(self, endpoint: &Endpoint) -> Result<bool, Fault> {
                let value = if Self::TYPE == <() as Scalar>::TYPE {
                    Value::Unit
                } else {
                    Value::Scalar(self.encode())
                };
                endpoint.complete(value)
            }
        }
    )+};
}

scalars!(
    (),
    bool,
    char,
    i8,
    i16,
    i32,
    i64,
    u8,
    u16,
    u32,
    u64,
    f32,
    f64
);

impl PendingValue for String {
    type Carrier = StringRoot;
}

impl Publish for String {
    const NEEDS_LEASE: bool = false;

    fn publish(self, endpoint: &Endpoint) -> Result<bool, Fault> {
        endpoint.complete_string(self)
    }
}

impl<T: Aggregate + Send> PendingValue for T {
    type Carrier = Root<T>;
}

impl<T: Aggregate + Send> Publish for T {
    const NEEDS_LEASE: bool = true;

    fn publish(self, endpoint: &Endpoint) -> Result<bool, Fault> {
        endpoint.complete_owned(OwnedReply::new(self))
    }
}

#[cfg(test)]
mod tests {
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    use crate::task::{PendingFuture, PendingOutcome};

    use super::{DynamicCompletion, DynamicValue};

    #[test]
    fn dynamic_completion_checks_the_tag_before_preserving_nan_bits() {
        let (pending, endpoint) = PendingFuture::new(Ty::builtin(BuiltinType::F64)).unwrap();
        let done = DynamicCompletion(endpoint);
        let bits = 0xfff8_0000_0000_0042;
        assert!(done.complete(DynamicValue::U64(bits)).is_err());
        assert!(pending.outcome().is_none());
        assert!(
            done.complete(DynamicValue::F64(f64::from_bits(bits)))
                .unwrap()
        );
        assert!(matches!(pending.outcome(), Some(PendingOutcome::Scalar(value)) if value == bits));
        assert!(!done.cancel());
    }
}
