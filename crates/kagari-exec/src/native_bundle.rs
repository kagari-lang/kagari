//! Address-free metadata for sparse, independently admitted Compact images.

use crate::abi::{
    native_call::EXECUTION_CANCELLATION,
    version::{KAGARI_RUNTIME_ABI_VERSION, KAGARI_RUNTIME_HELPER_ABI_VERSION},
    wasm::Context,
};
use kagari_base::identity::PackageId;
use std::sync::Arc;

pub const MAGIC: [u8; 4] = *b"KGAO";
pub const FORMAT: u16 = 1;
/// The fixed x86_64 Windows MSVC target uses baseline SSE2.
pub const TARGET: &str = "x86_64-pc-windows-msvc";
/// Maximum mapped PE32+ x64 image size, including machine text.
pub const MAX_PE_IMAGE_BYTES: u64 = 1 << 31;
/// Deployment cap; Runtime also checks actual stack headroom on each call.
pub const MAX_STACK_BYTES: u32 = 8 * 1024 * 1024;
pub const MANIFEST_FILE: &str = "native.kgm";
pub const BYTECODE_FILE: &str = "program.kbc";
pub const IMAGE_FILE: &str = "program.dll";

/// Ordinals avoid resolving a package ID as a filesystem path.
pub fn companion_file(index: usize) -> String {
    format!("dependency-{index}.kbc")
}

/// One exact body of the digest-bound Compact program, not a dispatch slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateMode {
    /// The installation accepts no successors.
    Static,
    /// Ordinary calls select the adopted implementation.
    Reloadable,
}

/// Host authority for a reloadable deployment. Explicit IDs are strictly ordered.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReloadScope(pub Option<Arc<[PackageId]>>);

impl ReloadScope {
    pub fn writable(&self, package: &PackageId) -> bool {
        !matches!(package.as_str(), "core" | "alloc" | "std")
            && self
                .0
                .as_ref()
                .is_none_or(|ids| ids.binary_search(package).is_ok())
    }
}

/// Target-independent contracts and a sparse table in wire order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleIdentity<B> {
    pub magic: [u8; 4],
    pub format: u16,
    pub build_contract: String,
    pub runtime_abi: String,
    pub helper_abi: String,
    pub cancellation: bool,
    pub updates: UpdateMode,
    pub bytecode_digest: [u8; 32],
    pub bodies: Vec<B>,
}

impl<B> BundleIdentity<B> {
    pub fn new(
        build_contract: &str,
        updates: UpdateMode,
        bytecode_digest: [u8; 32],
        bodies: Vec<B>,
    ) -> Self {
        Self {
            magic: MAGIC,
            format: FORMAT,
            build_contract: build_contract.into(),
            runtime_abi: KAGARI_RUNTIME_ABI_VERSION.into(),
            helper_abi: KAGARI_RUNTIME_HELPER_ABI_VERSION.into(),
            cancellation: EXECUTION_CANCELLATION,
            updates,
            bytecode_digest,
            bodies,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodyIdentity {
    pub function: u32,
    pub module: u32,
    pub entry_pc: u32,
}

impl NativeBody {
    pub fn identity(self) -> BodyIdentity {
        BodyIdentity {
            function: self.function,
            module: self.module,
            entry_pc: self.entry_pc,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsDeployment {
    pub companions: Vec<[u8; 32]>,
    pub scope: ReloadScope,
    pub target: String,
    pub image_digest: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeBundleManifest {
    pub identity: BundleIdentity<NativeBody>,
    pub deployment: WindowsDeployment,
}

impl NativeBundleManifest {
    /// The publisher fills the image digest after linking the DLL.
    pub fn new(
        build_contract: &str,
        updates: UpdateMode,
        bytecode_digest: [u8; 32],
        bodies: Vec<NativeBody>,
    ) -> Self {
        Self {
            identity: BundleIdentity::new(build_contract, updates, bytecode_digest, bodies),
            deployment: WindowsDeployment {
                companions: Vec::new(),
                scope: ReloadScope::default(),
                target: TARGET.into(),
                image_digest: [0; 32],
            },
        }
    }
}

pub const WASM_TARGET: &str = "wasm32-unknown-unknown";
pub const CHILD_FILE: &str = "program.wasm";
pub const RUNTIME_FILE: &str = "runtime.wasm";

/// Feature bits in order: multi-value, sign extension, nontrapping
/// float-to-int, bulk memory and reference types, on top of Core 1.
pub const CORE_FEATURES: u32 = 0b11111;
pub const SLOT_CONTRACT: &str = "kagari.fixed.v1/driver.select+enter/entry_N/run(i32)->i32";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmDeployment {
    pub target: String,
    pub image_digest: [u8; 32],
    pub runtime_digest: [u8; 32],
    pub features: u32,
    pub memory_min_pages: u32,
    pub table_min_entries: u32,
    pub context_bytes: u32,
    pub slot_contract: String,
}

impl WasmDeployment {
    pub fn new(image_digest: [u8; 32], runtime_digest: [u8; 32]) -> Self {
        Self {
            target: WASM_TARGET.into(),
            image_digest,
            runtime_digest,
            features: CORE_FEATURES,
            memory_min_pages: 1,
            table_min_entries: 0,
            context_bytes: size_of::<Context>() as u32,
            slot_contract: SLOT_CONTRACT.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmBundleManifest {
    pub identity: BundleIdentity<BodyIdentity>,
    pub deployment: WasmDeployment,
}

/// The single DLL data export for a reloadable native image.
pub const RELOADABLE_TABLE: &str = "kagari_entries";
/// Each Windows x64 row contains the function slot, Core flag and relocated entry.
pub const RELOADABLE_ROW_BYTES: usize = 16;

/// COFF body symbol and static LLVM export for a program-wide function slot.
pub fn symbol(function: u32) -> String {
    format!("kagari_compact_{function}")
}

/// Bind an installed-operation requirement to the actual static DLL export.
pub fn static_symbol(function: u32, requires_core: bool) -> String {
    if requires_core {
        format!("kagari_compact_{function}_core")
    } else {
        symbol(function)
    }
}
