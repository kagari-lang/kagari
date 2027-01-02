//! The loader graph has no SDK, compiler or Wasm producer, even for tests.
//! The publisher runs in a different process with its own dependencies.
use blake3::{Hash, hash};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::native::bundle::wasm;
use kagari_exec::native_bundle::{CORE_FEATURES, UpdateMode};
use kagari_wasm_aot::{BUILD_CONTRACT, Bundle, host::Actor};
use std::{
    borrow::Cow,
    env, fs,
    path::Path,
    process::{self, Command},
};
use wasm_encoder::{ConstExpr, DataSection, ElementSection, Elements, Section, StartSection};
use wasmparser::{Parser, Payload};

fn publish() -> (Bundle, [u8; 32]) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let out = root.join(format!("static-{}", process::id()));
    let cargo = || Command::new(env!("CARGO"));
    let mut guest = cargo();
    guest.args([
        "build",
        "--locked",
        "--target",
        "wasm32-unknown-unknown",
        "-p",
        "kagari-wasm-runtime",
    ]);
    let mut producer = cargo();
    producer.args([
        "run",
        "--locked",
        "-p",
        "kagari-wasm-pack",
        "--example",
        "fixture",
    ]);
    if cfg!(feature = "cancellation") {
        for cmd in [&mut guest, &mut producer] {
            cmd.args(["--features", "cancellation"]);
        }
    }
    assert!(guest.status().unwrap().success());
    producer
        .arg("--")
        .arg(root.join("wasm32-unknown-unknown/debug/kagari_wasm_runtime.wasm"))
        .arg(&out);
    if let Some(tool) = env::var_os("KAGARI_WASM_OPT") {
        producer.arg(tool);
    }
    let result = producer.output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let pin = Hash::from_hex(String::from_utf8(result.stdout).unwrap().trim()).unwrap();
    let bundle = Bundle::read(&out).unwrap();
    fs::remove_dir_all(out).unwrap();
    (bundle, *pin.as_bytes())
}

fn insert_after_exports(bytes: &mut Vec<u8>, section: impl Section) {
    let offset = Parser::new(0)
        .parse_all(bytes)
        .find_map(|p| match p.unwrap() {
            Payload::ExportSection(exports) => Some(exports.range().end),
            _ => None,
        })
        .unwrap();
    let tail = bytes.split_off(usize::try_from(offset).unwrap());
    section.append_to(bytes);
    bytes.extend(tail);
}

fn reject(bundle: &Bundle, reason: &str) {
    let error = Actor::load(
        bundle,
        *hash(&bundle.manifest).as_bytes(),
        &CancellationToken::default(),
    )
    .err()
    .expect("unexpected admission");
    assert!(
        error.to_string().contains(reason),
        "{error:?} expected {reason}"
    );
}

fn replace(bytes: &mut [u8], pattern: &[u8], change: &[u8]) {
    let at = bytes
        .windows(pattern.len())
        .position(|w| w == pattern)
        .unwrap();
    bytes[at..at + pattern.len()].copy_from_slice(change);
}

#[test]
fn static_actor_and_independent_admission() {
    let (mut bundle, pin) = publish();
    let cancel = CancellationToken::default();
    let mut actor = Actor::load(&bundle, pin, &cancel).unwrap();
    assert_eq!(actor.counts().unwrap(), (0, 0));
    assert_eq!(actor.run(20).unwrap(), 42);
    assert_eq!(actor.counts().unwrap(), (1, 1));
    assert!(
        actor
            .publish(&[])
            .unwrap_err()
            .to_string()
            .contains("Static")
    );
    assert_eq!(actor.run(-5).unwrap(), -8);
    assert_eq!(actor.counts().unwrap(), (2, 2));
    assert_eq!(actor.run_entry().unwrap(), 42);
    assert_eq!(actor.counts().unwrap(), (4, 3));
    // Deep ordinary recursion must spill into the iterative VM before
    // exhausting the engine stack. Subsequent calls can still enter Wasm.
    assert_eq!(actor.run(256).unwrap(), 256);
    let (compiled, interpreted) = actor.counts().unwrap();
    assert!(compiled > 4 && interpreted > 3);
    assert_eq!(compiled + interpreted, 7 + 258);
    assert_eq!(actor.run(20).unwrap(), 42);
    assert_eq!(actor.counts().unwrap(), (compiled + 1, interpreted + 1));
    actor.close();
    assert!(actor.run(1).unwrap_err().to_string().contains("retired"));

    assert!(
        Actor::load(&bundle, [0; 32], &cancel)
            .err()
            .unwrap()
            .to_string()
            .contains("untrusted")
    );
    for (which, reason) in ["bytecode digest", "child digest", "Runtime digest"]
        .into_iter()
        .enumerate()
    {
        let flip = |b: &mut Bundle| match which {
            0 => b.bytecode[0] ^= 1,
            1 => b.child[0] ^= 1,
            _ => b.runtime[0] ^= 1,
        };
        flip(&mut bundle);
        reject(&bundle, reason);
        flip(&mut bundle);
    }
    let metadata = wasm::decode(&bundle.manifest, BUILD_CONTRACT).unwrap();
    assert_eq!(metadata.identity.updates, UpdateMode::Static);
    // A valid pin and recomputed digest cannot substitute for a matching
    // Runtime build. Change only the guest's build identifier.
    let contract = Parser::new(0)
        .parse_all(&bundle.runtime)
        .find_map(|p| match p.unwrap() {
            Payload::CustomSection(s) if s.name() == "kagari.build" => {
                assert_eq!(s.data(), BUILD_CONTRACT.as_bytes());
                Some(usize::try_from(s.data_offset()).unwrap())
            }
            _ => None,
        })
        .expect("guest build contract");
    let mut bad = metadata.clone();
    bundle.runtime[contract] ^= 1;
    bad.deployment.runtime_digest = *hash(&bundle.runtime).as_bytes();
    let good = bundle.manifest.clone();
    bundle.manifest = wasm::encode(&bad, BUILD_CONTRACT).unwrap();
    reject(&bundle, "guest build contract");
    bundle.runtime[contract] ^= 1;
    bundle.manifest = good;
    bad = metadata.clone();
    bad.identity.updates = UpdateMode::Reloadable;
    assert!(wasm::encode(&bad, BUILD_CONTRACT).is_err());
    let original = bundle.manifest.clone();
    let digest = bundle
        .manifest
        .windows(32)
        .position(|s| s == metadata.identity.bytecode_digest)
        .unwrap();
    for offset in [digest - 5, digest - 4, digest + 96] {
        bundle.manifest[offset] ^= 1;
        reject(&bundle, "policy");
        bundle.manifest.clone_from(&original);
    }
    assert_eq!(metadata.deployment.features, CORE_FEATURES);
    bad = metadata.clone();
    bad.identity.bodies[0].module = u32::MAX;
    bundle.manifest = wasm::encode(&bad, BUILD_CONTRACT).unwrap();
    reject(&bundle, "module mismatch");
    // Authenticate modified images deliberately to exercise the structural
    // checks independently of file integrity.
    let original_child = bundle.child.clone();
    let mut changed = |modify: fn(&mut Vec<u8>), reason| {
        bundle.child.clone_from(&original_child);
        modify(&mut bundle.child);
        let mut m = metadata.clone();
        m.deployment.image_digest = *hash(&bundle.child).as_bytes();
        bundle.manifest = wasm::encode(&m, BUILD_CONTRACT).unwrap();
        reject(&bundle, reason);
    };
    changed(
        |b| replace(b, b"kagari_transfer", b"forged_transfer"),
        "unauthorized child import",
    );
    changed(
        |b| replace(b, b"entry_", b"bogus_"),
        "unauthorized child export",
    );
    changed(
        |b| replace(b, b"memory\x02\x00\x01", b"memory\x02\x00\x02"),
        "memory contract",
    );
    changed(
        |b| replace(b, b"dispatch\x01\x70\x00\x00", b"dispatch\x01\x70\x00\x01"),
        "table contract",
    );
    changed(
        |b| {
            let mut data = DataSection::new();
            data.active(0, &ConstExpr::i32_const(0), [1]).append_to(b);
        },
        "segments",
    );
    changed(
        |b| {
            let mut elements = ElementSection::new();
            elements.active(
                None,
                &ConstExpr::i32_const(0),
                Elements::Functions(Cow::Borrowed(&[0])),
            );
            insert_after_exports(b, elements);
        },
        "segments",
    );
    changed(
        |b| insert_after_exports(b, StartSection { function_index: 0 }),
        "start function",
    );
}
