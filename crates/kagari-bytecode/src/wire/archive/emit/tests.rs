//! F5: an adversarial writer can keep the installed pool and ordinal while
//! changing the consumer's dictionaries, local tables or resolved callees.

use super::*;
use crate::{
    artifact::{CompactArtifact, framing},
    program::{ConstantOperand, ModuleRef, TypedConstant, sections::Reload},
    verify::{VerifiedCompactProgram, VerifyError},
    wire::{self, chapter_14::standalone},
    word::{Opcode, Operands, ResultSlot, encode as instruction},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::{scalar::BuiltinType, visibility::Visibility};

fn application(cancel: &CancellationToken) -> CompactProgram {
    let mut program = wire::decode(&standalone(), cancel).unwrap();
    let module = &mut program.modules[0];
    module.identity = ModuleIdentity::root("kagari-core").child("sample").unwrap();
    module.constants.push(TypedConstant {
        ty: BuiltinType::I32,
        value: ConstantOperand::I32(42),
    });
    let owner = DefinitionId::root(module.identity.clone()).unwrap();
    let template = program.functions[0].clone();
    for (i, name) in ["entry", "callee", "other"].into_iter().enumerate() {
        let mut body = template.clone();
        body.identity.declaration = owner.child(DefinitionKind::Function, name, 0).unwrap();
        let first = match i {
            0 => instruction(
                Opcode::CallDirect,
                Operands::CallDirect {
                    target: 1,
                    ref_base: 0,
                    scalar_base: 0,
                    result: ResultSlot::Scalar(0),
                },
            )
            .unwrap(),
            1 => instruction(Opcode::LoadConst, Operands::Index { reg: 0, index: 0 }).unwrap(),
            _ => instruction(Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 23 }).unwrap(),
        };
        body.words.splice(..1, first.as_words().iter().copied());
        if i == 0 {
            program.functions[0] = body;
        } else {
            program.functions.push(body);
        }
    }
    program
}

// Write the first function as a supplier loan regardless of eligibility.
// The other records, their digests and every local map remain consistent.
fn borrow_entry(
    program: &CompactProgram,
    platform: &Platform<'_>,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let mut graph = Graph::build(Input::Raw(program), Delivery::Package, cancel).unwrap();
    let entry = graph.records.remove(1).subject;
    let pools = graph
        .partition(Delivery::Package, &Catalog::new(&[]))
        .unwrap();
    let location = graph.header.location_mut(entry);
    location.supplier = 1;
    location.ordinal = 1;
    graph.header.packages.push(Package {
        id: platform.directory.id.clone(),
        supply: Supply::Platform(platform.directory.key),
    });
    let manifest = manifest::pack(&graph.manifest(program).unwrap(), cancel).unwrap();
    directory::write(
        Role::Root,
        &graph.header.packages[0].id,
        &manifest,
        &pools[0],
        digest(&pools[0], cancel).unwrap(),
        cancel,
    )
    .unwrap()
}

#[test]
fn supplier_index_cannot_skip_outer_section_framing() {
    let cancel = CancellationToken::default();
    let mut bytes = standalone();
    bytes[0x0c..0x10].copy_from_slice(b"KSYS");
    let index = |bytes: &[u8]| {
        let catalog = Catalog::new(&[("p", bytes)]);
        catalog
            .platform("p", &cancel)
            .map(|platform| platform.is_some())
    };
    assert_eq!(index(&bytes), Ok(true));
    // The raw manifest ends immediately after the section count.
    bytes[0x58] = 1;
    assert_eq!(index(&bytes), Err(Error::Invalid("truncated vector")));
}

#[test]
fn byte_codec_siblings_borrow_from_the_same_platform_but_never_from_self() {
    for name in ["bytes", "binary", "hex", "base64"] {
        let owner = ModuleIdentity::root("kagari-std").child(name).unwrap();
        assert_eq!(Delivery::Package.supplier(&owner), Some("bytes"));
        assert_eq!(Delivery::Platform("bytes").supplier(&owner), None);
        let other = ModuleIdentity::root("application").child(name).unwrap();
        assert_eq!(Delivery::Package.supplier(&other), None);
    }
}

#[test]
fn installed_caller_checks_relocated_operands_and_transitive_local_tables() {
    let cancel = CancellationToken::default();
    let original = application(&cancel);
    let verified = VerifiedCompactProgram::new(original.clone(), &cancel).unwrap();
    let artifact = CompactArtifact::from_verified(verified, &cancel).unwrap();
    let (bytes, _) = artifact.build_provider("core", &[], &cancel).unwrap();
    let catalog = Catalog::new(&[("core", &bytes)]);
    let platform = catalog.platform("core", &cancel).unwrap().unwrap();
    let read = |input: &[u8]| wire::archive::decode(input, &[], &catalog, &cancel);
    let valid = borrow_entry(&original, platform, &cancel);
    assert!(
        read(&valid)
            .unwrap()
            .summary
            .iter()
            .any(|s| s.contains("platform:"))
    );
    let mut rebound = original.clone();
    rebound.functions[0].words[1].0 = (rebound.functions[0].words[1].0 & 0xff00_0000) | 2;
    let mut direct = original.clone();
    direct.functions[1].words = original.functions[2].words.clone();
    let mut constant = original;
    constant.modules[0].constants[0].value = ConstantOperand::I32(43);
    for (edited, reason) in [
        (
            rebound,
            "platform owner or relocation differs from installed record",
        ),
        (
            direct,
            "platform record dependency differs from installation",
        ),
        (
            constant,
            "platform record dependency differs from installation",
        ),
    ] {
        let malicious = borrow_entry(&edited, platform, &cancel);
        assert!(matches!(read(&malicious), Err(Error::Invalid(label)) if label == reason));
        let (mut files, _) =
            encode(Input::Raw(&edited), Delivery::Package, &catalog, &cancel).unwrap();
        let emitted = framing::encode(files.remove(0).bytes, None, &cancel).unwrap();
        let (delivery, _) = framing::decode(&emitted).unwrap();
        let decoded = read(delivery).unwrap().program;
        assert_eq!(decoded.functions[0].words, edited.functions[0].words);
        assert_eq!(decoded.functions[1].words, edited.functions[1].words);
        assert_eq!(decoded.modules[0].constants, edited.modules[0].constants);
        VerifiedCompactProgram::new(decoded, &cancel).unwrap();
    }
}

#[test]
fn publication_reuses_first_use_ordinals_across_short_and_long_maps() {
    let cancel = CancellationToken::default();
    let mut program = application(&cancel);
    program.reload = Some(Reload::default());
    let root = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    for i in 3..=10 {
        let mut body = program.functions[2].clone();
        body.identity.declaration = root.child(DefinitionKind::Function, "extra", i).unwrap();
        program.functions.push(body);
    }
    let caller = &mut program.functions[0];
    let end = caller.words.pop().unwrap();
    caller.words.clear();
    // Change extensions on both sides of the fingerprint word buffer.
    for target in [10, 3, 4, 5, 6, 7, 8, 9, 3, 1, 2, 10]
        .into_iter()
        .cycle()
        .take(2050)
    {
        let call = instruction(
            Opcode::CallDirect,
            Operands::CallDirect {
                target,
                ref_base: 0,
                scalar_base: 0,
                result: ResultSlot::Scalar(0),
            },
        )
        .unwrap();
        caller.words.extend_from_slice(call.as_words());
    }
    caller.words.push(end);
    let verified = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let program = verified.program();
    let mut graph = Graph::build(Input::Raw(program), Delivery::Application, &cancel).unwrap();
    let pools = graph
        .partition(Delivery::Application, &Catalog::new(&[]))
        .unwrap();
    assert_eq!(
        graph.header.functions[0].location.maps.functions,
        [10, 3, 4, 5, 6, 7, 8, 9, 1, 2]
    );
    let mut emitted =
        Graph::build(Input::Verified(&verified), Delivery::Application, &cancel).unwrap();
    assert_eq!(
        emitted
            .partition(Delivery::Application, &Catalog::new(&[]))
            .unwrap(),
        pools
    );
    let manifest = graph.manifest(program).unwrap();
    assert_eq!(emitted.manifest(program).unwrap(), manifest);
    let material = [b"KBC2\x02\0".as_slice(), &manifest, &pools[0]].concat();
    assert_eq!(
        canonical(Canonical::Publication(&verified), &cancel).unwrap(),
        blake3::derive_key("kagari compact publication base", &material)
    );
    cancel.cancel();
    assert!(matches!(
        canonical(Canonical::Publication(&verified), &cancel),
        Err(Error::Cancelled)
    ));
}

#[test]
fn package_access_uses_the_directory_even_for_qualified_local_names() {
    let cancel = CancellationToken::default();
    let mut program = application(&cancel);
    let mut sibling = program.modules[0].clone();
    sibling.identity = ModuleIdentity::root("kagari-core").child("@1!q").unwrap();
    program.functions[1].identity.declaration = DefinitionId::root(sibling.identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "callee", 0)
        .unwrap();
    program.functions[1].access = Visibility::PublicCrate;
    program.modules[0].dependencies.push(ModuleRef::new(1));
    program.modules.push(sibling);
    let catalog = Catalog::new(&[]);
    let mut graph = Graph::build(Input::Raw(&program), Delivery::Package, &cancel).unwrap();
    let pools = graph.partition(Delivery::Package, &catalog).unwrap();
    let mut manifest = graph.manifest(&program).unwrap();
    // With one local package and no tools, the uncompressed delivery is
    // exactly the executable input. The first call's map must not leak into
    // the next body just because the digest writer reuses scratch storage.
    let context = "kagari compact executable";
    let material = [b"KBC2\x02\0".as_slice(), &manifest, &pools[0]].concat();
    let verified = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    assert_eq!(
        canonical(Canonical::Executable(&verified), &cancel).unwrap(),
        blake3::derive_key(context, &material)
    );
    // Independent local spelling, without the Kagari writer's quotation.
    let start = manifest.windows(4).position(|w| w == b"@1!q").unwrap();
    manifest[start + 2] = b':';
    let packed = manifest::pack(&manifest, &cancel).unwrap();
    let input = directory::write(
        Role::Root,
        &graph.header.packages[0].id,
        &packed,
        &pools[0],
        digest(&pools[0], &cancel).unwrap(),
        &cancel,
    )
    .unwrap();
    let decoded = wire::archive::decode(&input, &[], &catalog, &cancel)
        .unwrap()
        .program;
    VerifiedCompactProgram::new(decoded.clone(), &cancel).unwrap();
    let bytes = wire::encode(&decoded, &cancel).unwrap();
    let roundtrip = wire::decode(&bytes, &cancel).unwrap();
    assert_eq!(roundtrip.modules[1].identity, decoded.modules[1].identity);
    let checked = VerifiedCompactProgram::new(roundtrip, &cancel).unwrap();
    let artifact = CompactArtifact::from_verified(checked, &cancel).unwrap();
    let app = artifact.to_application_bytes(&cancel).unwrap();
    let packed = CompactArtifact::from_bytes(&app, &cancel).unwrap();
    assert_eq!(
        packed.executable_fingerprint(&cancel).unwrap(),
        artifact.executable_fingerprint(&cancel).unwrap()
    );
    let mut separate = decoded;
    separate.modules[1].realization_of = None;
    let (files, _) = encode(Input::Raw(&separate), Delivery::Package, &catalog, &cancel).unwrap();
    assert_eq!(files[1].id, "q");
    let different = wire::archive::decode(&files[0].bytes, &[&files[1].bytes], &catalog, &cancel)
        .unwrap()
        .program;
    assert!(matches!(
        VerifiedCompactProgram::new(different, &cancel),
        Err(VerifyError::InvalidProduct {
            reason: "direct call target visibility",
            ..
        })
    ));
}
