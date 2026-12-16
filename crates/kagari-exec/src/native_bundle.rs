//! Address-free metadata for a baseline Windows x64 Compact native image.

use crate::{
    abi::{
        native_call::EXECUTION_CANCELLATION,
        version::{KAGARI_RUNTIME_ABI_VERSION, KAGARI_RUNTIME_HELPER_ABI_VERSION},
    },
    decode_limits,
};
use serde::{Deserialize, Deserializer, Serialize, de::Error};

pub const MAGIC: [u8; 4] = *b"KGAO";
pub const FORMAT: u16 = 1;
/// The fixed x86_64 Windows MSVC target uses baseline SSE2.
pub const TARGET: &str = "x86_64-pc-windows-msvc";
pub const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// Deployment cap; Runtime also checks actual stack headroom on each call.
pub const MAX_STACK_BYTES: u32 = 8 * 1024 * 1024;
pub const MANIFEST_FILE: &str = "native.kgm";
pub const BYTECODE_FILE: &str = "program.kbc";
pub const IMAGE_FILE: &str = "program.dll";

/// One exact body of the digest-bound Compact program, not a dispatch slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeBody {
    /// Program-wide function slot.
    pub function: u32,
    /// Owning module slot in the same program.
    pub module: u32,
    /// First executable word PC, after any closure capture declarations.
    pub entry_pc: u32,
    /// Native stack bound before entering a Runtime helper.
    pub stack_bytes: u32,
    /// Emitted machine text bytes, including the prologue.
    pub code_bytes: u32,
}

/// Which script bindings the producer can assume for the life of this image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateMode {
    /// The installation accepts no successors.
    Static,
    /// Ordinary calls select the adopted implementation.
    Reloadable,
}

/// Metadata for one image and its complete bytecode product. The bodies are
/// sorted by function slot and may cover only a subset of the program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeBundleManifest {
    pub magic: [u8; 4],
    pub format: u16,
    #[serde(deserialize_with = "contract_string")]
    pub build_contract: String,
    #[serde(deserialize_with = "contract_string")]
    pub runtime_abi: String,
    #[serde(deserialize_with = "contract_string")]
    pub helper_abi: String,
    #[serde(deserialize_with = "contract_string")]
    pub target: String,
    /// Execution cancellation policy of the native-code producer.
    pub cancellation: bool,
    pub updates: UpdateMode,
    pub bytecode_digest: [u8; 32],
    pub image_digest: [u8; 32],
    #[serde(deserialize_with = "decode_limits::functions")]
    pub bodies: Vec<NativeBody>,
}

impl NativeBundleManifest {
    /// Prepare fixed deployment metadata without sorting or admitting bodies.
    /// The publisher fills `image_digest` after linking the image.
    pub fn new(
        build_contract: &str,
        updates: UpdateMode,
        bytecode_digest: [u8; 32],
        bodies: Vec<NativeBody>,
    ) -> Self {
        Self {
            magic: MAGIC,
            format: FORMAT,
            build_contract: build_contract.into(),
            runtime_abi: KAGARI_RUNTIME_ABI_VERSION.into(),
            helper_abi: KAGARI_RUNTIME_HELPER_ABI_VERSION.into(),
            target: TARGET.into(),
            cancellation: EXECUTION_CANCELLATION,
            updates,
            bytecode_digest,
            image_digest: [0; 32],
            bodies,
        }
    }
}

/// DLL export name derived from a program-wide function slot.
pub fn symbol(function: u32) -> String {
    format!("kagari_compact_{function}")
}

fn contract_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    // The wire decoder borrows from its input slice; only copy a bounded value.
    let value = <&str>::deserialize(deserializer)?;
    if value.len() > 64 {
        return Err(Error::custom("native manifest contract string too long"));
    }
    Ok(value.into())
}
