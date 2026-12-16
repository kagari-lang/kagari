//! Wire codec and pre-load admission for multi-body Compact bundles.

use super::{
    jit::{CallPolicy, project},
    scalar::ProjectionError,
};
use crate::{
    verify::{ClosureEntry, VerifiedCompactProgram},
    word::MAX_FUNCTION_WORDS,
};
use bincode::{DefaultOptions, Error as CodecError, Options};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::version::{KAGARI_RUNTIME_ABI_VERSION, KAGARI_RUNTIME_HELPER_ABI_VERSION},
    decode_limits::{MAX_FUNCTIONS, MAX_MODULES},
    ids::FunctionRef,
    jit::roots::LocalRoots,
    native_bundle::{
        FORMAT, MAGIC, MAX_IMAGE_BYTES, MAX_MANIFEST_BYTES, MAX_STACK_BYTES, NativeBody,
        NativeBundleManifest, TARGET,
    },
};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BundleError {
    #[error("native manifest exceeds its byte limit")]
    Size,
    #[error("invalid native manifest encoding: {0}")]
    Encoding(#[from] CodecError),
    #[error("incompatible native format/build contract")]
    Build,
    #[error("incompatible native ABI")]
    Abi,
    #[error("unsupported native target (expected baseline Windows x64)")]
    Target,
    #[error("native manifest must contain between 1 and {MAX_FUNCTIONS} bodies")]
    BodyCount,
    #[error("native body {function} is not strictly ordered after body {previous}")]
    BodyOrder { function: u32, previous: u32 },
    #[error("native body {function} has out-of-bounds {field}: {value}")]
    BodyBounds {
        function: u32,
        field: &'static str,
        value: u32,
    },
    #[error("native body {function} makes total code bytes exceed the image limit")]
    TotalCodeBytes { function: u32 },
    #[error("native body {function} does not name a verified Compact function")]
    UnknownFunction { function: u32 },
    #[error("native body {function} module mismatch: expected {expected}, found {actual}")]
    Owner {
        function: u32,
        expected: usize,
        actual: u32,
    },
    #[error("native body {function} entry word PC mismatch: expected {expected}, found {actual}")]
    EntryPc {
        function: u32,
        expected: usize,
        actual: u32,
    },
    #[error("native body {function} does not support the synchronous Compact native projection")]
    Unsupported { function: u32 },
    #[error("native body {function} failed Compact native projection: {source}")]
    Projection {
        function: u32,
        source: ProjectionError,
    },
    #[error("Compact native bundle verification cancelled")]
    Cancelled,
}

/// Encode a bounded manifest. This does not check the digests or attest the
/// entries against a verified program.
pub fn encode_manifest(
    manifest: &NativeBundleManifest,
    build_contract: &str,
) -> Result<Vec<u8>, BundleError> {
    validate_manifest(manifest, build_contract)?;
    Ok(codec().serialize(manifest)?)
}

/// Immutable, structurally checked metadata. File digests and exact
/// program correspondence still require admission before loading.
#[derive(Debug)]
pub struct DecodedManifest(NativeBundleManifest);

impl DecodedManifest {
    pub fn metadata(&self) -> &NativeBundleManifest {
        &self.0
    }
}

/// An export and the local shadow slots derived from its verified bytecode.
/// No root maps are accepted from the native producer.
#[derive(Debug)]
pub struct VerifiedBody {
    pub metadata: NativeBody,
    pub local_roots: Option<Arc<LocalRoots>>,
}

/// Decode the complete manifest and check the build, ABI, target and body bounds.
/// The caller must also check both file digests and admit the body table.
pub fn decode_manifest(bytes: &[u8], build_contract: &str) -> Result<DecodedManifest, BundleError> {
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(BundleError::Size);
    }
    let manifest = codec().deserialize(bytes)?;
    validate_manifest(&manifest, build_contract)?;
    Ok(DecodedManifest(manifest))
}

fn codec() -> impl Options {
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
        .reject_trailing_bytes()
        .with_limit(MAX_MANIFEST_BYTES)
}

/// Check deployment metadata without encoding it or opening an image.
fn validate_manifest(
    manifest: &NativeBundleManifest,
    build_contract: &str,
) -> Result<(), BundleError> {
    if manifest.magic != MAGIC
        || manifest.format != FORMAT
        || manifest.build_contract.len() != 64
        || manifest.build_contract != build_contract
    {
        return Err(BundleError::Build);
    }
    if manifest.runtime_abi != KAGARI_RUNTIME_ABI_VERSION
        || manifest.helper_abi != KAGARI_RUNTIME_HELPER_ABI_VERSION
    {
        return Err(BundleError::Abi);
    }
    if manifest.target != TARGET {
        return Err(BundleError::Target);
    }
    validate_body_table(manifest)
}

fn validate_body_table(manifest: &NativeBundleManifest) -> Result<(), BundleError> {
    if manifest.bodies.is_empty() || manifest.bodies.len() > MAX_FUNCTIONS {
        return Err(BundleError::BodyCount);
    }
    let mut previous = None;
    let mut total_code = 0;
    for body in &manifest.bodies {
        let function = body.function;
        if let Some(previous) = previous
            && function <= previous
        {
            return Err(BundleError::BodyOrder { function, previous });
        }
        previous = Some(function);
        for (field, value, valid) in [
            ("function ID", function, (function as usize) < MAX_FUNCTIONS),
            (
                "module ID",
                body.module,
                (body.module as usize) < MAX_MODULES,
            ),
            (
                "entry word PC",
                body.entry_pc,
                (body.entry_pc as usize) < MAX_FUNCTION_WORDS,
            ),
            (
                "stack bytes",
                body.stack_bytes,
                (1..=MAX_STACK_BYTES).contains(&body.stack_bytes),
            ),
            (
                "code bytes",
                body.code_bytes,
                (1..=MAX_IMAGE_BYTES).contains(&u64::from(body.code_bytes)),
            ),
        ] {
            if !valid {
                return Err(BundleError::BodyBounds {
                    function,
                    field,
                    value,
                });
            }
        }
        total_code += u64::from(body.code_bytes);
        if total_code > MAX_IMAGE_BYTES {
            return Err(BundleError::TotalCodeBytes { function });
        }
    }
    Ok(())
}

/// Check every listed body against the independent seal of the digest-bound
/// bytecode. Bodies may be sparse, including closures and non-entry functions.
/// An omitted body need not project: the Runtime selects callees independently.
/// This checks native eligibility and coordinates, not the machine code or the
/// accuracy of its reported sizes. The loader must establish trust in the image.
pub fn verify_bodies(
    manifest: DecodedManifest,
    program: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<Vec<VerifiedBody>, BundleError> {
    let check = || cancel.check().map_err(|_| BundleError::Cancelled);
    check()?;
    let mut verified = Vec::with_capacity(manifest.0.bodies.len());
    for body in manifest.0.bodies {
        check()?;
        let function = body.function;
        let id = FunctionRef::new(function as usize);
        let expected = program
            .owner_module(id)
            .ok_or(BundleError::UnknownFunction { function })?
            .index();
        if expected != body.module as usize {
            return Err(BundleError::Owner {
                function,
                expected,
                actual: body.module,
            });
        }
        let expected = program.closure_entry(id).map_or(0, ClosureEntry::entry_pc);
        if expected != body.entry_pc as usize {
            return Err(BundleError::EntryPc {
                function,
                expected,
                actual: body.entry_pc,
            });
        }
        match project(program, id, CallPolicy::Canonical, cancel) {
            Ok(Some(projected)) => verified.push(VerifiedBody {
                metadata: body,
                local_roots: projected.ssa.local_roots.map(|facts| facts.map),
            }),
            Ok(None) => return Err(BundleError::Unsupported { function }),
            Err(ProjectionError::Cancelled) => return Err(BundleError::Cancelled),
            Err(source) => return Err(BundleError::Projection { function, source }),
        }
    }
    check()?;
    Ok(verified)
}

#[cfg(test)]
mod tests {
    use super::{
        BundleError, DecodedManifest, codec, decode_manifest, encode_manifest, verify_bodies,
    };
    use crate::{
        artifact::CompactArtifact,
        evidence::project_evidence,
        program::{CompactFunction, CompactModule, CompactProgram, ModuleRef, Origin, PcOrigin},
        verify::VerifiedCompactProgram,
        word::{Opcode, Operands, ResultSlot, encode, formatting::BuiltinFormat},
    };
    use bincode::Options;
    use kagari_base::{
        cancellation::CancellationToken,
        identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    };
    use kagari_exec::{
        abi::representation::SlotType,
        declarations::{FnDecl, TraitDef, TypeDef, TypeDefKind, callable::CallableImplementation},
        exec_types::{
            ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, PublicItem,
            named::{NamedContract, NamedDeclaration},
        },
        exports::ExportNamespace,
        native_bundle::{
            MAX_IMAGE_BYTES, MAX_STACK_BYTES, NativeBody, NativeBundleManifest, UpdateMode, symbol,
        },
        updates::{BodyClassification, BodyRecord, BodyRequirement, SourceRecord, UpdateEvidence},
    };
    use kagari_types::{
        callable::Signature,
        declaration::{FnSignatureCore, Param},
        language::{Protocol, constructors::NativeTypeConstructor},
        scalar::BuiltinType,
        ty::{Ty, TyKind},
        visibility::Visibility,
    };

    const BUILD: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn manifest() -> NativeBundleManifest {
        let caller = NativeBody {
            function: 0,
            module: 0,
            entry_pc: 0,
            stack_bytes: 128,
            code_bytes: 42,
        };
        let callee = NativeBody {
            function: 1,
            entry_pc: 1,
            ..caller
        };
        NativeBundleManifest::new(BUILD, UpdateMode::Static, [1; 32], vec![caller, callee])
    }

    fn decode_raw(manifest: &NativeBundleManifest) -> Result<DecodedManifest, BundleError> {
        decode_manifest(&codec().serialize(manifest).unwrap(), BUILD)
    }

    #[test]
    fn manifest_checks_framing_and_contracts() {
        let mut manifest = manifest();
        assert_eq!(manifest.image_digest, [0; 32]);
        manifest.image_digest = [2; 32];
        let mut bytes = encode_manifest(&manifest, BUILD).unwrap();
        assert_eq!(
            decode_manifest(&bytes, BUILD).unwrap().metadata(),
            &manifest
        );
        assert_eq!(symbol(manifest.bodies[1].function), "kagari_compact_1");
        assert!(matches!(
            decode_manifest(&bytes, "different build"),
            Err(BundleError::Build)
        ));
        assert!(matches!(
            decode_manifest(&bytes[..bytes.len() - 1], BUILD),
            Err(BundleError::Encoding(_))
        ));
        bytes.push(0);
        assert!(matches!(
            decode_manifest(&bytes, BUILD),
            Err(BundleError::Encoding(_))
        ));
        bytes.pop();
        // Fixed-int bincode puts the u64 count immediately before the five-u32 records.
        bytes.truncate(bytes.len() - 2 * 5 * 4 - 8);
        bytes.extend_from_slice(&u64::MAX.to_le_bytes());
        let error = decode_manifest(&bytes, BUILD).unwrap_err();
        assert!(
            matches!(&error, BundleError::Encoding(cause) if cause.to_string() == "function count limit exceeded")
        );

        manifest.helper_abi.push('!');
        assert!(matches!(decode_raw(&manifest), Err(BundleError::Abi)));
        manifest.helper_abi.pop();
        manifest.target.push('!');
        assert!(matches!(decode_raw(&manifest), Err(BundleError::Target)));
        manifest.build_contract.push('!');
        assert!(
            matches!(decode_raw(&manifest), Err(BundleError::Encoding(cause))
            if cause.to_string() == "native manifest contract string too long")
        );
    }

    #[test]
    fn manifest_checks_order_and_resource_bounds() {
        let mut manifest = manifest();
        manifest.bodies.swap(0, 1);
        assert!(matches!(
            encode_manifest(&manifest, BUILD),
            Err(BundleError::BodyOrder {
                function: 0,
                previous: 1
            })
        ));
        manifest.bodies.swap(0, 1);
        let callee = manifest.bodies[1];
        manifest.bodies[1].function = 0;

        assert!(matches!(
            decode_raw(&manifest),
            Err(BundleError::BodyOrder {
                function: 0,
                previous: 0
            })
        ));
        manifest.bodies[1] = NativeBody {
            stack_bytes: MAX_STACK_BYTES + 1,
            ..callee
        };
        assert!(matches!(
            decode_raw(&manifest),
            Err(BundleError::BodyBounds {
                function: 1,
                field: "stack bytes",
                ..
            })
        ));
        manifest.bodies[1] = NativeBody {
            code_bytes: 0,
            ..callee
        };
        assert!(matches!(
            decode_raw(&manifest),
            Err(BundleError::BodyBounds {
                function: 1,
                field: "code bytes",
                value: 0
            })
        ));
        manifest.bodies[1] = NativeBody {
            code_bytes: MAX_IMAGE_BYTES as u32,
            ..callee
        };
        assert!(matches!(
            decode_raw(&manifest),
            Err(BundleError::TotalCodeBytes { function: 1 })
        ));
        manifest.bodies[1].code_bytes -= manifest.bodies[0].code_bytes;
        assert!(encode_manifest(&manifest, BUILD).is_ok());
    }

    #[test]
    fn source_free_admission_checks_the_callee_not_just_the_named_caller() {
        let cancel = CancellationToken::default();
        let artifact = artifact(false, &cancel);
        let program = artifact.program();
        let root = &program.program().modules[0].identity;
        assert!(program.program().exports.function(root, "run").is_some());
        assert!(program.program().exports.entry.is_none());
        assert!(artifact.source_package().is_none());

        let mut manifest = manifest();
        let admit = |manifest: &NativeBundleManifest| {
            let bytes = encode_manifest(manifest, BUILD).unwrap();
            verify_bodies(decode_manifest(&bytes, BUILD).unwrap(), program, &cancel)
        };
        admit(&manifest).unwrap();
        manifest.bodies[1].module = 1;
        assert!(matches!(
            admit(&manifest),
            Err(BundleError::Owner {
                function: 1,
                expected: 0,
                actual: 1
            })
        ));
        manifest.bodies[1].module = 0;
        for actual in [0, 2] {
            // Both are instruction starts: a capture declaration and the return.
            manifest.bodies[1].entry_pc = actual;
            assert!(
                matches!(admit(&manifest), Err(BundleError::EntryPc { function: 1, expected: 1, actual: pc }) if pc == actual)
            );
        }
        manifest.bodies[1].entry_pc = 1;
        manifest.bodies[1].function = 2;
        assert!(matches!(
            admit(&manifest),
            Err(BundleError::UnknownFunction { function: 2 })
        ));
    }

    #[test]
    fn source_free_admission_allows_an_omitted_unprojectable_callee() {
        let cancel = CancellationToken::default();
        let artifact = artifact(true, &cancel);
        let mut manifest = manifest();
        let program = artifact.program();
        assert!(matches!(
            verify_bodies(decode_raw(&manifest).unwrap(), program, &cancel),
            Err(BundleError::Unsupported { function: 1 })
        ));
        manifest.bodies.pop();
        verify_bodies(decode_raw(&manifest).unwrap(), program, &cancel).unwrap();
        cancel.cancel();
        assert!(matches!(
            verify_bodies(decode_raw(&manifest).unwrap(), program, &cancel),
            Err(BundleError::Cancelled)
        ));
    }

    fn artifact(unsupported_callee: bool, cancel: &CancellationToken) -> CompactArtifact {
        let protocol = Protocol::Display;
        let mut root = module(ModuleIdentity::single_file("root"));
        let mut display = module(protocol.module());
        let string = NativeTypeConstructor::String;
        let mut text = module(string.declaration().module().clone());
        text.contract.public_items.push(PublicItem::Type(TypeDef {
            name: "String".into(),
            kind: TypeDefKind::Native(string),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        }));
        display.dependencies.push(ModuleRef::new(2));
        let owner = DefinitionId::root(root.identity.clone()).unwrap();
        let run = owner.child(DefinitionKind::Function, "run", 0).unwrap();
        let i64_ty = Ty::builtin(BuiltinType::I64);
        let declaration = FnDecl {
            signature: FnSignatureCore {
                name: "run".into(),
                params: vec![param("x", i64_ty.clone())],
                return_type: i64_ty.clone(),
                generic_params: vec![],
                bounds: vec![],
            },
            implementation: CallableImplementation::Script,
            host_policy: None,
            method_policy: Default::default(),
        };
        root.contract
            .public_items
            .push(PublicItem::Function(declaration.clone()));
        root.contract.named_declarations.push(NamedDeclaration {
            declaration: run.clone(),
            visibility: Visibility::Public,
            contract: NamedContract::Function(declaration),
            ambiguous_local_body: None,
        });
        root.dependencies.push(ModuleRef::new(1));
        display
            .contract
            .public_items
            .push(PublicItem::Trait(TraitDef {
                name: protocol.name().into(),
                methods: vec![FnDecl {
                    signature: FnSignatureCore {
                        name: "display".into(),
                        params: vec![param("self", Ty::self_type(protocol.definition()))],
                        return_type: Ty::builtin(BuiltinType::String),
                        generic_params: vec![],
                        bounds: vec![],
                    },
                    implementation: CallableImplementation::Required,
                    host_policy: None,
                    method_policy: Default::default(),
                }],
                associated_consts: vec![],
                associated_types: vec![],
                supertraits: vec![],
                generic_params: vec![],
                bounds: vec![],
                conversion_adapter: None,
            }));

        let caller_id = ConcreteFunctionIdentity {
            declaration: run.clone(),
            arguments: vec![],
            generated: None,
        };
        let closure_id = ConcreteFunctionIdentity {
            declaration: owner,
            arguments: vec![],
            generated: Some(
                GeneratedEntry::Closure {
                    owner: caller_id.clone().into(),
                    site: 0,
                    kind: ClosureKind::Sync,
                }
                .into(),
            ),
        };
        let mut caller = function(caller_id, vec![i64_ty.clone()], i64_ty.clone());
        caller.refs.push(SlotType::Value(Ty::new(TyKind::Function {
            params: vec![],
            result: Box::new(i64_ty.clone()),
        })));
        caller.max_out_scalars = 1;
        emit(
            &mut caller,
            Opcode::MoveToOutScalar,
            Operands::Ab { a: 1, b: 0 },
        );
        emit(
            &mut caller,
            Opcode::MakeClosure,
            Operands::MakeClosure {
                ref_base: 0,
                scalar_base: 1,
                dst: 0,
                target: 1,
            },
        );
        emit(
            &mut caller,
            Opcode::CallClosure,
            Operands::CallClosure {
                receiver: 0,
                ref_base: 0,
                scalar_base: 0,
                result: ResultSlot::Scalar(0),
            },
        );
        emit(&mut caller, Opcode::ReturnScalar, Operands::A { a: 0 });
        let mut closure = function(closure_id, vec![], i64_ty.clone());
        emit(&mut closure, Opcode::CaptureScalar, Operands::A { a: 0 });
        if unsupported_callee {
            closure
                .refs
                .push(SlotType::Value(Ty::builtin(BuiltinType::String)));
            emit(
                &mut closure,
                Opcode::FormatBuiltin,
                Operands::Abc {
                    a: 0,
                    b: 0,
                    c: BuiltinFormat {
                        ty: BuiltinType::I64,
                        debug: false,
                    }
                    .encode()
                    .unwrap(),
                },
            );
        } else {
            emit(
                &mut closure,
                Opcode::AddI64,
                Operands::Abc { a: 0, b: 0, c: 0 },
            );
        }
        emit(&mut closure, Opcode::ReturnScalar, Operands::A { a: 0 });

        let bodies = vec![
            record(&caller, BodyClassification::Named(run.clone()), vec![]),
            record(
                &closure,
                BodyClassification::Closure(caller.identity.clone()),
                vec![i64_ty],
            ),
        ];
        let source = SourceRecord {
            declaration: run.clone(),
            tokens: vec![],
            inputs: vec![],
            calls: vec![],
            bodies: vec![caller.identity.clone(), closure.identity.clone()],
        };
        let mut program = CompactProgram {
            overflow: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![root, display, text],
            functions: vec![caller, closure],
            exports: Default::default(),
            source_manifest: None,
            update_evidence: UpdateEvidence {
                source_manifest: None,
                sources: vec![source],
                bodies,
                initializers: vec![],
                targets: vec![],
                selections: vec![],
            },
        };
        program.exports.namespaces.insert(
            program.modules[0].identity.clone(),
            ExportNamespace {
                functions: [("run".into(), run)].into(),
                ..Default::default()
            },
        );
        project_evidence(&mut program, cancel).unwrap();
        let sealed = VerifiedCompactProgram::new(program, cancel).unwrap();
        let bytes = CompactArtifact::from_verified(sealed, cancel)
            .unwrap()
            .to_bytes(cancel)
            .unwrap();
        CompactArtifact::from_bytes(&bytes, cancel).unwrap()
    }

    fn module(identity: ModuleIdentity) -> CompactModule {
        CompactModule {
            identity,
            dependencies: vec![],
            contract: Default::default(),
            external_types: vec![],
            structures: vec![],
            enumerations: vec![],
            constants: vec![],
            statics: vec![],
            vtables: vec![],
            native_imports: vec![],
            host_fields: vec![],
        }
    }

    fn param(name: &str, ty: Ty) -> Param {
        Param {
            name: name.into(),
            ty,
            mutable: false,
        }
    }

    fn function(
        identity: ConcreteFunctionIdentity,
        params: Vec<Ty>,
        result: Ty,
    ) -> CompactFunction {
        CompactFunction {
            identity,
            scalars: vec![SlotType::Value(result.clone())],
            signature: Signature { params, result },
            refs: vec![],
            max_out_refs: 0,
            max_out_scalars: 0,
            is_async: false,
            words: vec![],
            switches: vec![],
            interface_calls: vec![],
            debug: Default::default(),
        }
    }

    fn emit(body: &mut CompactFunction, opcode: Opcode, operands: Operands) {
        let pc = body.words.len() as u32;
        body.words
            .extend_from_slice(encode(opcode, operands).unwrap().as_words());
        body.debug.origins.push(PcOrigin {
            pc,
            origin: Origin::Synthetic,
        });
    }

    fn record(
        body: &CompactFunction,
        classification: BodyClassification,
        captures: Vec<Ty>,
    ) -> BodyRecord {
        let mut signature = body.signature.clone();
        signature.params.splice(..0, captures.iter().cloned());
        BodyRecord {
            requirement: BodyRequirement {
                origin: body.identity.clone(),
                calls: vec![],
            },
            classification,
            signature,
            captures,
            initializer_code: None,
            actual_format: 0,
            actual_instructions: vec![],
        }
    }
}
