use crate::tests::common;
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_bytecode::{
    artifact::{
        ArtifactBuildOptions, ArtifactCompatibility, ArtifactFingerprint, ArtifactSectionId,
        ArtifactValidationError, DebugMetadata, DependencyFingerprint, KBC_MAGIC, KbcArtifact,
    },
    instruction::{
        BinaryOp, BytecodeInstruction, CallTarget, FieldRef, JumpTarget, PathId, RuntimeHelper,
        Slot, StructId, UnaryOp,
    },
    module::{BytecodeFunction, BytecodeModule, FunctionMetadata, SafeDebugPointKind},
    verifier::{BytecodeVerificationError, verify_module},
};
use kagari_exec::{
    abi::representation::ValueType, declarations::TypeDefKind, exec_types::PublicItem,
    ids::FunctionRef,
};

mod artifacts;
mod byte_literals;
mod closed_artifact;
mod host_contracts;
mod identities;
mod interfaces;
mod lowering;
mod path_fixtures;
mod placement;
mod tail_calls;
mod validation;
