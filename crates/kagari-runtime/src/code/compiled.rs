use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::{
    ids::FunctionRef,
    jit::{JitEntry, JitImage},
};

use crate::compact::jit::{JitPreparationConfig, JitPreparationError};

use super::{BodyIndex, LinkError};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeTier {
    Jit,
    Aot,
}

#[derive(Debug)]
pub(crate) enum CompiledCode {
    Bytecode,
    Jit(JitImage),
    AotRequired(JitImage),
    // A raw successor has no native code of its own, but exact leases in its
    // lineage can still enter old AOT bodies.
    AotFallback(Option<JitImage>),
}

impl CompiledCode {
    pub(crate) fn dispatch_enabled(&self) -> bool {
        !matches!(self, Self::Bytecode)
    }

    pub(crate) fn is_jit(&self) -> bool {
        matches!(self, Self::Jit(_))
    }

    pub(crate) fn requires_aot_entry(&self) -> bool {
        matches!(self, Self::AotRequired(_))
    }

    pub(super) fn is_aot(&self) -> bool {
        matches!(self, Self::AotRequired(_) | Self::AotFallback(_))
    }

    pub(crate) fn entry(&self, index: BodyIndex) -> Option<(NativeTier, &JitEntry)> {
        let tier = match self {
            Self::Bytecode => return None,
            Self::Jit(_) => NativeTier::Jit,
            Self::AotRequired(_) | Self::AotFallback(_) => NativeTier::Aot,
        };
        Some((tier, self.image()?.entry(index.index() as usize)?))
    }

    pub(crate) fn code_bytes(&self) -> usize {
        self.image().map_or(0, JitImage::code_bytes)
    }

    pub(crate) fn image(&self) -> Option<&JitImage> {
        match self {
            Self::Bytecode => None,
            Self::Jit(image) | Self::AotRequired(image) => Some(image),
            Self::AotFallback(image) => image.as_ref(),
        }
    }
}

pub(super) enum CodePreparation<'a> {
    Jit(&'a JitPreparationConfig),
    AotMount {
        image: JitImage,
        require_entry: bool,
    },
    AotFallbackSuccessor,
}

impl CodePreparation<'_> {
    pub(super) fn prepare(
        self,
        product: &VerifiedCompactProgram,
        entry: Option<FunctionRef>,
        cancel: &CancellationToken,
    ) -> Result<(CompiledCode, JitPreparationConfig), LinkError> {
        match self {
            Self::AotMount {
                image,
                require_entry,
            } => {
                let code = if require_entry {
                    CompiledCode::AotRequired(image)
                } else {
                    CompiledCode::AotFallback(Some(image))
                };
                Ok((code, JitPreparationConfig::default()))
            }
            Self::AotFallbackSuccessor => Ok((
                CompiledCode::AotFallback(None),
                JitPreparationConfig::default(),
            )),
            Self::Jit(config) => {
                let image =
                    config
                        .prepare(product, entry, cancel)
                        .map_err(|error| match error {
                            JitPreparationError::Cancelled => LinkError::Cancelled,
                            error => LinkError::Jit(error),
                        })?;
                Ok((
                    image.map_or(CompiledCode::Bytecode, CompiledCode::Jit),
                    config.clone(),
                ))
            }
        }
    }
}
