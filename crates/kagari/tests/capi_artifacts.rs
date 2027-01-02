//! Produce real, disposable inputs for the external C11 host (from the workspace root).
#![cfg(feature = "source")]

#[path = "support/patch.rs"]
mod patch;

use kagari::{
    ArtifactInput, Engine, NativeCtx, NativeFault, NativeRef, advanced::CancellationToken,
};
use kagari_bytecode::artifact::CompactArtifact;
use std::{fs, path::Path};

fn decorate<'call>(
    ctx: &mut NativeCtx<'call, '_>,
    value: NativeRef<'call, str>,
) -> Result<String, NativeFault> {
    Ok(format!("{}!", ctx.string(&value)?))
}

#[test]
#[ignore = "writes target/ffi01 for the C11 harness"]
fn produce() -> kagari::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = root.join("../../target/ffi01");
    fs::create_dir_all(&out)?;
    let engine = Engine::builder().require_patch_support().build()?;
    let fixture =
        |name: &str| fs::read_to_string(root.join("../kagari-capi/tests/fixtures").join(name));
    let values = engine.export_bytes(&fixture("values.kgr")?)?;
    engine.load_bytes(&values)?;
    fs::write(out.join("values.kbc"), values)?;

    // Match the C descriptor's context effects without depending on dynamic registration.
    let provider = Engine::builder()
        .module("game", |m| m.func_with_ctx("decorate", decorate))?
        .build()?;
    let bytes = provider.export_bytes(&fixture("provider.kgr")?)?;
    let program = provider.load_bytes(&bytes)?;
    let greet = program.bind::<(), String>("greet")?;
    assert_eq!(program.actor().call(greet, ())?, "hello!");
    fs::write(out.join("provider.kbc"), bytes)?;

    let entry = engine.export_bytes(include_str!("fixtures/embedding/entry-result.kgr"))?;
    fs::write(out.join("entry.kbc"), entry)?;

    let manifest = root.join("tests/fixtures/sdk/graph/Kagari.toml");
    let app = engine.export_app(&manifest)?;
    let packages = engine.export_package(&manifest)?;
    assert_eq!(packages.len(), 4);
    assert!(packages[0].root);
    let deps: Vec<_> = packages[1..].iter().map(|p| p.bytes.as_slice()).collect();
    let package = ArtifactInput::bytes(&packages[0].bytes).with_dependencies(&deps);
    for program in [engine.load(package)?, engine.load_bytes(&app)?] {
        assert_eq!(program.actor().run_entry()?.scalar::<i32>(), Some(42));
    }
    fs::write(out.join("graph.kapp"), app)?;
    for (i, package) in packages.iter().enumerate() {
        fs::write(out.join(format!("graph-{i}.kbc")), &package.bytes)?;
    }

    let v1 = fixture("v1.kgr")?;
    let v2 = fixture("v2.kgr")?;
    let base = engine.export_bytes(&v2)?;
    let loaded = engine.load_bytes(&base)?;
    fs::write(out.join("v2.kbc"), base)?;
    let reloaded = engine.compile(&v1)?;

    // Relocate only the independently compiled replacement, not a full installation.
    let cancel = CancellationToken::default();
    let v3 = engine.export_bytes(&fixture("v3.kgr")?)?;
    let artifact = CompactArtifact::from_bytes(&v3, &cancel)?;
    let product = artifact.program().program();
    let index = product
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("version"))
        .unwrap();
    let (patch, owners) = patch::replacement(product, index, &cancel);
    let owner = product.functions[index].identity.module();
    assert!(owner.is_root());
    fs::write(out.join("owner"), owner.package().as_str())?;
    for (name, program, reload) in [("loaded", loaded, false), ("reloaded", reloaded, true)] {
        let version = program.bind::<(), i32>("version")?;
        let saved = program.bind::<(), i32>("saved")?;
        let mut actor = program.actor();
        if reload {
            assert_eq!(actor.call(saved, ())?, 11);
            program.reload_source(&v2)?;
        }
        assert_eq!(actor.call(version, ())?, 2);
        assert_eq!(actor.call(saved, ())?, if reload { 12 } else { 22 });
        let predecessor = program.patch_predecessor().unwrap();
        let bytes = patch.encode(predecessor, &cancel).unwrap();
        program.publish(program.prepare_patch(&bytes, &owners, &cancel)?)?;
        assert_eq!(actor.call(version, ())?, 3);
        assert_eq!(actor.call(saved, ())?, if reload { 13 } else { 23 });
        fs::write(out.join(format!("{name}.predecessor")), predecessor)?;
        fs::write(out.join(format!("{name}.patch")), bytes)?;
    }
    Ok(())
}
