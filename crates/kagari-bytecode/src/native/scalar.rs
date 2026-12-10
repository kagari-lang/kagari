use kagari_exec::ids::FunctionRef;
use thiserror::Error;

/// Failure to project a sealed Compact body into the synchronous native ABI.
#[derive(Debug, Error)]
pub enum ProjectionError {
    #[error("invalid Compact function reference or projection coordinates for {0:?}")]
    Function(FunctionRef),
    #[error("Compact native projection cancelled")]
    Cancelled,
}
