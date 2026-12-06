//! Library-owned interpretation of normal outputs; Runtime owns branch lifetimes.
use crate::native::bundled::core::identity;
use crate::{
    error::RuntimeError,
    frame::types::arguments::TypeArgument,
    native::{
        assembly::authoring::{PendingBinding, SealedPreparation},
        binding::{Codec, NativeBinding, NativeResult},
        composition::{PairContext, PairDecision, PairPolicy},
        types::VariantRef,
    },
};
use kagari_base::identity::DefinitionKind;
use kagari_types::ty::TyKind;
use std::sync::Arc;

pub(super) fn pending(fallible: bool) -> PendingBinding {
    PendingBinding::implementation_with_send(move |view| callback(view, fallible))
}

fn callback(preparation: &SealedPreparation<'_>, fallible: bool) -> NativeResult<NativeBinding> {
    let policy: Arc<dyn PairPolicy> = if fallible {
        let result = preparation
            .catalog()
            .type_reference(&identity::type_id("Result", DefinitionKind::Enum))?;
        Arc::new(TryJoin {
            ok: result.variant("Ok")?,
            error: result.variant("Err")?,
        })
    } else {
        Arc::new(Join)
    };
    Ok(NativeBinding::scoped(
        vec![Codec::Value; 2],
        Codec::Value,
        move |cx| {
            let value = cx.compose_pair(policy.clone())?;
            cx.set_result(value)
        },
    ))
}

fn invalid() -> RuntimeError {
    RuntimeError::module_validation("join library type relationship")
}

fn check_pair(
    cx: &PairContext<'_>,
    output: &TypeArgument,
    inputs: [&TypeArgument; 2],
) -> NativeResult<()> {
    if !matches!((output.ty()).kind(), TyKind::Tuple(elements) if elements.len() == 2) {
        return Err(invalid());
    }
    for (index, input) in inputs.into_iter().enumerate() {
        if !cx.compatible(input, &cx.parameter(output, index)?) {
            return Err(invalid());
        }
    }
    Ok(())
}

#[derive(Debug)]
struct Join;

impl PairPolicy for Join {
    fn validate(&self, cx: &PairContext<'_>) -> NativeResult<()> {
        check_pair(cx, cx.output_type(), [cx.input_type(0)?, cx.input_type(1)?])
    }

    fn on_output(&self, cx: &mut PairContext<'_>, _: usize) -> NativeResult<PairDecision> {
        let (Some(left), Some(right)) = (cx.output(0)?, cx.output(1)?) else {
            return Ok(PairDecision::Continue);
        };
        let output = cx.output_type().clone();
        cx.tuple(&output, vec![left, right])
            .map(PairDecision::Finish)
    }
}

#[derive(Debug)]
struct TryJoin {
    ok: VariantRef,
    error: VariantRef,
}

impl PairPolicy for TryJoin {
    fn validate(&self, cx: &PairContext<'_>) -> NativeResult<()> {
        let output = cx.output_type();
        cx.check_variant(output, &self.ok)?;
        cx.check_variant(output, &self.error)?;
        let error = cx.parameter(output, 1)?;
        for index in 0..2 {
            let input = cx.input_type(index)?;
            cx.check_variant(input, &self.ok)?;
            cx.check_variant(input, &self.error)?;
            if !cx.compatible(&error, &cx.parameter(input, 1)?) {
                return Err(invalid());
            }
        }
        check_pair(
            cx,
            &cx.parameter(output, 0)?,
            [
                &cx.parameter(cx.input_type(0)?, 0)?,
                &cx.parameter(cx.input_type(1)?, 0)?,
            ],
        )
    }

    fn on_output(&self, cx: &mut PairContext<'_>, index: usize) -> NativeResult<PairDecision> {
        if cx.is_variant(index, &self.error)? {
            let output = cx.output_type().clone();
            return cx
                .forward_variant(index, &output, &self.error)
                .map(PairDecision::Finish);
        }
        if !cx.is_variant(index, &self.ok)? {
            return Err(invalid());
        }
        if cx.output(0)?.is_none() || cx.output(1)?.is_none() {
            return Ok(PairDecision::Continue);
        }
        let output = cx.output_type().clone();
        let pair_type = cx.parameter(&output, 0)?;
        let left = cx.field(0, &self.ok, 0)?;
        let right = cx.field(1, &self.ok, 0)?;
        let pair = cx.tuple(&pair_type, vec![left, right])?;
        cx.allocate_enum(&output, &self.ok, vec![pair])
            .map(PairDecision::Finish)
    }
}
