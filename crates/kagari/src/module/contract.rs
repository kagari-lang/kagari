//! SDK registrations and explicit source bindings share the same portable facts.

mod decode;
mod validation;

use super::{
    HostContract, ProviderSpec,
    fingerprint::{self, Records},
    source,
};
use crate::{Error, Result};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_compiler::source::COMPILER_FINGERPRINT;
use kagari_exec::{
    declarations::{collection::CollectionDemand, executable::ExecutableModule},
    record_io::Buffer,
};
use kagari_source::source_database::SourceSnapshot;
use postcard::to_io;
use serde::Serialize;
use std::{
    fmt::Display,
    io::{self, Error as IoError, Write},
};

const MAGIC: &[u8] = b"KHST\x01";
type Projection = (SourceSnapshot, Vec<ExecutableModule>, Vec<CollectionDemand>);

impl HostContract {
    /// Maximum size of one complete contract, including its framing.
    pub const MAX_BYTES: usize = 8 * 1024 * 1024;

    pub(super) fn registered(
        specs: Vec<ProviderSpec>,
        demands: &[CollectionDemand],
        cancel: &CancellationToken,
    ) -> Result<Self> {
        // Script-owned record authorizations remain local to the installed engine.
        let registered = demands
            .iter()
            .filter(|demand| {
                specs
                    .binary_search_by(|spec| spec.executable.identity.cmp(demand.owner.module()))
                    .is_ok()
            })
            .cloned()
            .collect::<Vec<_>>();
        let fingerprint = fingerprint::registered(&specs, &registered, cancel)?;
        Ok(Self {
            specs: specs.into(),
            demands: registered.into(),
            fingerprint,
        })
    }

    /// Digest of the canonical declarations, independent of callbacks and aliases.
    /// A digest match alone grants no execution authority.
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Distinct top-level package identities, in canonical order.
    pub fn packages(&self) -> impl Iterator<Item = &PackageId> {
        self.specs
            .chunk_by(|left, right| {
                left.executable.identity.package() == right.executable.identity.package()
            })
            .map(|group| group[0].executable.identity.package())
    }

    /// Export the complete registration for another source session. Returns an
    /// error on cancellation or if the declarations exceed the portable limits.
    pub fn to_bytes(&self, cancel: &CancellationToken) -> Result<Vec<u8>> {
        cancel.check()?;
        let mut bytes = Vec::new();
        let mut output = Buffer::new(&mut bytes, Self::MAX_BYTES);
        output.write_all(MAGIC)?;
        output.write_all(COMPILER_FINGERPRINT.as_bytes())?;
        let offset = MAGIC.len() + COMPILER_FINGERPRINT.len();
        output.write_all(&[0; 32])?;
        fingerprint::write_registered(&mut output, &self.specs, &self.demands, cancel)?;
        let payload = &bytes[offset + 32..];
        // The writer owns order and framing. Check the transfer limits on
        // the actual dictionaries without projecting the declarations twice.
        decode::declarations(payload, cancel)?;
        let checksum = digest(payload, cancel)?;
        bytes[offset..offset + 32].copy_from_slice(&checksum);
        Ok(bytes)
    }

    /// Decode a complete, bounded contract from the same compiler. Rejects
    /// malformed, inconsistent or noncanonical declarations and cancellation.
    /// The receiving session still checks provider availability and admission.
    pub fn from_bytes(bytes: &[u8], cancel: &CancellationToken) -> Result<Self> {
        decode::read(bytes, cancel)
    }

    pub(crate) fn project(&self, cancel: &CancellationToken) -> Result<Projection> {
        cancel.check()?;
        let demands = self
            .demands
            .iter()
            .map(|demand| ((demand.owner.clone(), demand.field.clone()), demand.clone()))
            .collect();
        let snapshot = source::render(&self.specs, &demands, cancel)?;
        let mut evidence = Vec::with_capacity(self.specs.len());
        for spec in self.specs.iter() {
            cancel.check()?;
            evidence.push(spec.executable.clone());
        }
        Ok((snapshot, evidence, self.demands.to_vec()))
    }
}

fn invalid(message: impl Display) -> Error {
    Error::Configuration(format!("invalid Host contract: {message}"))
}

fn digest(payload: &[u8], cancel: &CancellationToken) -> Result<[u8; 32]> {
    let mut hash = Hasher::new();
    for chunk in payload.chunks(64 * 1024) {
        cancel.check()?;
        hash.update(chunk);
    }
    Ok(*hash.finalize().as_bytes())
}

impl Records for Buffer<'_> {
    fn record(&mut self, value: &impl Serialize) -> io::Result<()> {
        to_io(value, self).map(|_| ()).map_err(IoError::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "derive")]
    use crate::{
        CallbackRoot, HostRoot, HostType, NativeCtx, NativeType, SharedType, advanced::NativeRoot,
    };
    use crate::{
        Completion, Engine,
        engine::source::SourceSession,
        module::{child, definition, owner},
    };
    use kagari_base::identity::DefinitionKind;
    use kagari_exec::declarations::{TypeDeclaration, TypeDefKind};
    use kagari_types::{
        language::binding,
        scalar::BuiltinType,
        ty::{NominalTy, Ty, TyKind},
    };
    use std::sync::Arc;

    const HEADER: usize = MAGIC.len() + COMPILER_FINGERPRINT.len();

    fn seal(bytes: &mut [u8]) {
        let mut hash = Hasher::new();
        hash.update(&bytes[HEADER + 32..]);
        bytes[HEADER..HEADER + 32].copy_from_slice(hash.finalize().as_bytes());
    }

    // Bypass the SDK writer's validation to exercise untrusted contract import.
    fn import_modified(
        original: &[u8],
        contract: &HostContract,
        cancel: &CancellationToken,
    ) -> Result<HostContract> {
        let mut bytes = original[..HEADER + 32].to_vec();
        let mut output = Buffer::new(&mut bytes, HostContract::MAX_BYTES);
        fingerprint::write_registered(&mut output, &contract.specs, &contract.demands, cancel)?;
        seal(&mut bytes);
        HostContract::from_bytes(&bytes, cancel)
    }

    fn callback(params: Vec<Ty>, result: Ty) -> Ty {
        Ty::new(TyKind::Function {
            params,
            result: Box::new(result),
        })
    }

    #[test]
    fn callback_inputs_preserve_nested_values_package_scope_and_unit_in_source() -> Result<()> {
        let cancel = CancellationToken::default();
        let engine = Engine::builder()
            .module("app", |m| m.func("subscribe", |_: i32, _: i32| ()))?
            .module("events::model", |_| Ok(()))?
            .build()?;
        let bytes = engine.host_contract().unwrap().to_bytes(&cancel)?;
        let mut contract = HostContract::from_bytes(&bytes, &cancel)?;
        let specs = Arc::get_mut(&mut contract.specs).unwrap();
        let declaration = child(&owner("events::model")?, DefinitionKind::Struct, "Event")?;
        specs[1].records.push(TypeDeclaration {
            declaration: declaration.clone(),
            definition: definition("Event", TypeDefKind::Struct),
        });
        let event = Ty::structure(NominalTy {
            declaration,
            arguments: vec![],
            associated_types: Default::default(),
        });
        let signature = &mut specs[0].executable.native_declarations[0]
            .function
            .signature;
        signature.params[0].ty = callback(
            vec![binding::option(Ty::array(Box::new(event.clone())))],
            binding::result(Ty::tuple(vec![event]), Ty::builtin(BuiltinType::String)),
        );
        signature.params[1].ty = callback(vec![], Ty::builtin(BuiltinType::Unit));

        let bytes = contract.to_bytes(&cancel)?;
        let decoded = HostContract::from_bytes(&bytes, &cancel)?;
        assert_eq!(decoded.to_bytes(&cancel)?, bytes);
        let (source, _, _) = decoded.project(&cancel)?;
        let app = owner("app")?;
        assert_eq!(
            source.module(app.module()).unwrap().text(),
            concat!(
                "pub native fn subscribe(arg0: fn(core::option::Option<[events::model::Event]>) -> ",
                "core::result::Result<(events::model::Event,), alloc::string::String>, ",
                "arg1: fn() -> ());\n"
            )
        );
        let scope = source.packages().scope(app.module().package()).unwrap();
        assert_eq!(scope.dependency_aliases["events"].as_str(), "events");
        SourceSession::core(Some("/"), &cancel)
            .unwrap()
            .bind_host_contract("app", decoded, &cancel)
            .unwrap();
        Ok(())
    }

    #[test]
    fn callback_parameters_require_the_declared_record_category_on_import() -> Result<()> {
        let cancel = CancellationToken::default();
        let engine = Engine::builder()
            .module("app", |m| m.func("listen", |_: i32| ()))?
            .build()?;
        let bytes = engine.host_contract().unwrap().to_bytes(&cancel)?;
        let declaration = child(&owner("app")?, DefinitionKind::Struct, "Event")?;
        for kind in [TypeDefKind::Struct, TypeDefKind::ValueStruct] {
            for is_value in [false, true] {
                let mut contract = HostContract::from_bytes(&bytes, &cancel)?;
                let spec = &mut Arc::get_mut(&mut contract.specs).unwrap()[0];
                spec.records.push(TypeDeclaration {
                    declaration: declaration.clone(),
                    definition: definition("Event", kind),
                });
                let event = Ty::script_struct(
                    NominalTy {
                        declaration: declaration.clone(),
                        arguments: vec![],
                        associated_types: Default::default(),
                    },
                    is_value,
                );
                let signature = &mut spec.executable.native_declarations[0].function.signature;
                signature.params[0].ty =
                    callback(vec![binding::option(event)], Ty::builtin(BuiltinType::Unit));
                let imported = import_modified(&bytes, &contract, &cancel);
                if is_value == (kind == TypeDefKind::ValueStruct) {
                    imported?;
                } else {
                    assert!(
                        matches!(imported, Err(Error::Configuration(message))
                        if message.contains("missing or unsupported provider type")),
                        "{kind:?}, is_value={is_value}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn callback_inputs_require_known_types_and_a_direct_synchronous_position() -> Result<()> {
        let cancel = CancellationToken::default();
        let engine = Engine::builder()
            .module("app", |m| {
                m.func("listen", |_: i32| ())?;
                m.pending_func(
                    "query",
                    |_: Completion<i32>, _: CancellationToken, _: i32| Ok(()),
                )
            })?
            .build()?;
        let bytes = engine.host_contract().unwrap().to_bytes(&cancel)?;
        let missing = Ty::structure(NominalTy {
            declaration: child(&owner("events")?, DefinitionKind::Struct, "Event")?,
            arguments: vec![],
            associated_types: Default::default(),
        });
        let unit = Ty::builtin(BuiltinType::Unit);
        let notify = callback(vec![], unit.clone());
        let detached_result = Ty::native_object(NominalTy {
            declaration: binding::future_declaration(),
            arguments: vec![binding::option(notify.clone())],
            associated_types: Default::default(),
        });
        let scalar = Ty::builtin(BuiltinType::I32);
        for (index, input, output) in [
            (
                0,
                callback(vec![binding::option(missing.clone())], unit.clone()),
                None,
            ),
            (0, callback(vec![], binding::option(missing)), None),
            (0, binding::option(notify.clone()), None),
            (0, binding::result(scalar.clone(), notify.clone()), None),
            (0, Ty::array(Box::new(notify.clone())), None),
            (0, Ty::tuple(vec![notify.clone()]), None),
            (0, callback(vec![notify.clone()], unit), None),
            (0, callback(vec![], notify.clone()), None),
            (0, scalar.clone(), Some(notify.clone())),
            (0, scalar.clone(), Some(binding::option(notify.clone()))),
            (1, notify.clone(), None),
            (1, Ty::array(Box::new(notify)), None),
            (1, scalar, Some(detached_result)),
        ] {
            let mut contract = HostContract::from_bytes(&bytes, &cancel)?;
            let specs = Arc::get_mut(&mut contract.specs).unwrap();
            let signature = &mut specs[0].executable.native_declarations[index]
                .function
                .signature;
            signature.params[0].ty = input;
            if let Some(output) = output {
                signature.return_type = output;
            }
            let imported = import_modified(&bytes, &contract, &cancel);
            assert!(
                matches!(&imported, Err(Error::Configuration(message))
                if message.contains("missing or unsupported provider type")),
                "{:?}: {imported:?}",
                contract.specs[0].executable.native_declarations[index]
                    .function
                    .signature
            );
        }
        Ok(())
    }

    #[test]
    fn framing_and_record_limits_are_independent_of_the_digest() -> Result<()> {
        let cancel = CancellationToken::default();
        let engine = Engine::builder()
            .module("game", |m| m.func("score", || 42i32))?
            .build()?;
        let contract = engine.host_contract().unwrap();
        let mut bytes = contract.to_bytes(&cancel)?;
        let reject = |bytes: &[u8], reason: &str| {
            let error = HostContract::from_bytes(bytes, &cancel).unwrap_err();
            assert!(
                matches!(&error, Error::Configuration(message) if message.contains(reason)),
                "{error}"
            );
        };
        bytes.push(0);
        reject(&bytes, "fingerprint mismatch");
        seal(&mut bytes);
        reject(&bytes, "trailing bytes");
        bytes.pop();
        let pos = HEADER + 32;
        assert_eq!(bytes[pos], 1);
        bytes.splice(pos..=pos, [0x81, 0]);
        seal(&mut bytes);
        reject(&bytes, "noncanonical declaration encoding");
        bytes.splice(pos..pos + 2, [0xff, 0xff, 0xff, 0xff, 0x0f]);
        seal(&mut bytes);
        reject(&bytes, "record count limit");
        cancel.cancel();
        assert!(matches!(
            HostContract::from_bytes(&bytes, &cancel),
            Err(Error::Cancelled)
        ));
        assert!(matches!(contract.to_bytes(&cancel), Err(Error::Cancelled)));
        Ok(())
    }

    #[cfg(feature = "derive")]
    #[test]
    fn retained_host_callbacks_require_conservative_effects_on_import() -> Result<()> {
        #[derive(HostType)]
        struct Player {
            level: i32,
        }

        #[derive(Clone, Copy, Debug, NativeType)]
        struct Inventory;

        type Hook = CallbackRoot<(HostRoot<Player>, NativeRoot<Inventory>), ()>;

        let cancel = CancellationToken::default();
        let engine = Engine::builder()
            .module("app", |m| {
                m.func_with_ctx("listen", |_: &mut NativeCtx<'_, '_>, _: Hook| ())
            })?
            .module("game", |m| {
                m.host_type::<Player>()?;
                m.native_type::<Inventory>()
            })?
            .build()?;
        let bytes = engine.host_contract().unwrap().to_bytes(&cancel)?;
        let reject = |modified: &HostContract, reason: &str| {
            let error = import_modified(&bytes, modified, &cancel).unwrap_err();
            assert!(
                matches!(&error, Error::Configuration(message) if message.contains(reason)),
                "{error}"
            );
        };
        let mut contract = HostContract::from_bytes(&bytes, &cancel)?;
        let specs = Arc::get_mut(&mut contract.specs).unwrap();
        let function = &mut specs[0].executable.native_declarations[0].function;
        let effects = &mut function.host_policy.as_mut().unwrap().effects;
        assert!(effects.may_allocate);
        effects.may_allocate = false;
        reject(&contract, "invalid retained Host callback");

        let mut missing = HostContract::from_bytes(&bytes, &cancel)?;
        Arc::get_mut(&mut missing.specs).unwrap()[1]
            .executable
            .native_storage
            .clear();
        reject(&missing, "invalid retained Host callback");

        // Wrapping the callback is invalid even with the original conservative effects.
        for may_allocate in [true, false] {
            let mut wrapped = HostContract::from_bytes(&bytes, &cancel)?;
            let specs = Arc::get_mut(&mut wrapped.specs).unwrap();
            let function = &mut specs[0].executable.native_declarations[0].function;
            function.host_policy.as_mut().unwrap().effects.may_allocate = may_allocate;
            let ty = &mut function.signature.params[0].ty;
            *ty = binding::option(ty.clone());
            reject(&wrapped, "missing or unsupported provider type");
        }
        Ok(())
    }

    #[cfg(feature = "derive")]
    #[test]
    fn native_methods_cannot_receive_retained_callbacks() -> Result<()> {
        #[derive(Clone, Copy, Debug, NativeType)]
        struct Listener;

        let cancel = CancellationToken::default();
        let engine = Engine::builder()
            .module("app", |m| {
                m.native_type::<Listener>()?;
                m.method("listen", |_: &Listener, _: i32| ())
            })?
            .build()?;
        let bytes = engine.host_contract().unwrap().to_bytes(&cancel)?;
        let mut contract = HostContract::from_bytes(&bytes, &cancel)?;
        let specs = Arc::get_mut(&mut contract.specs).unwrap();
        let method = &mut specs[0].executable.native_declarations[0].function;
        method.signature.params[1].ty = callback(vec![], Ty::builtin(BuiltinType::Unit));
        assert!(
            matches!(import_modified(&bytes, &contract, &cancel), Err(Error::Configuration(message))
            if message.contains("missing or unsupported provider type"))
        );
        Ok(())
    }

    #[cfg(feature = "derive")]
    #[test]
    fn snapshot_projections_are_checked_before_rendering() -> Result<()> {
        #[derive(SharedType)]
        struct Rules {
            values: Vec<i32>,
        }

        let cancel = CancellationToken::default();
        let engine = Engine::builder()
            .module("game", |m| m.shared_type::<Rules>())?
            .build()?;
        let bytes = engine.host_contract().unwrap().to_bytes(&cancel)?;
        let mut contract = HostContract::from_bytes(&bytes, &cancel)?;
        assert!(!contract.specs[0].index_impls.is_empty());
        let getter = contract.specs[0].snapshots["Rules"]["values"];
        let specs = Arc::get_mut(&mut contract.specs).unwrap();
        specs[0].executable.native_declarations[getter]
            .function
            .signature
            .return_type = callback(vec![], Ty::builtin(BuiltinType::Unit));
        assert!(
            matches!(import_modified(&bytes, &contract, &cancel), Err(Error::Configuration(message))
            if message.contains("missing or unsupported provider type"))
        );

        let mut contract = HostContract::from_bytes(&bytes, &cancel)?;
        let specs = Arc::get_mut(&mut contract.specs).unwrap();
        specs[0]
            .snapshots
            .get_mut("Rules")
            .unwrap()
            .insert("values".into(), usize::MAX);
        assert!(
            matches!(import_modified(&bytes, &contract, &cancel), Err(Error::Configuration(message))
            if message.contains("missing snapshot getter"))
        );
        Ok(())
    }
}
