//! Paths for generated implementations, limited to the derive contracts.
pub use kagari_runtime::{
    compact::{
        HostType, InstallError, ManagedType, ModuleRelative, NativeData, NativeFault,
        NativeIdentity, NativeTarget, Record, RecordCarrier, RecordDefinition, RecordFieldType,
        RecordKind, RecordReader, RecordRegistration, RecordShape, RecordWriter, SharedField,
        SharedType, Snapshot, SnapshotFields,
    },
    host::HostField,
};

#[cfg(feature = "serde")]
pub use kagari_runtime::compact::{SerdeFieldType, SerdeRecord};

pub use kagari_types::ty::Ty;
