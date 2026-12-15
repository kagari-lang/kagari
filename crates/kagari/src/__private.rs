//! Paths for generated implementations, limited to the derive contracts.
pub use kagari_runtime::{
    compact::{
        DtoCarrier, DtoDefinition, DtoFieldType, DtoKind, DtoReader, DtoRecord, DtoRegistration,
        DtoShape, DtoWriter, HostType, InstallError, ManagedType, ModuleRelative, NativeData,
        NativeFault, NativeIdentity, NativeTarget, SharedField, SharedType, Snapshot,
        SnapshotFields,
    },
    host::HostField,
};

#[cfg(feature = "serde")]
pub use kagari_runtime::compact::{SerdeDto, SerdeFieldType};

pub use kagari_types::ty::Ty;
