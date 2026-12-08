//! Object emission retains symbolic metadata, never executable process addresses.
use kagari_exec::native::ExecutableFunctionArtifact;

#[derive(Debug)]
pub struct NativeObjectProduct {
    pub artifact: ExecutableFunctionArtifact,
    pub bytes: Vec<u8>,
}
