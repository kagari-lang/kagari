//! Measure one stripped package on the VM, JIT and supported reloadable AOT.
mod measure;

#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
use kagari::{Engine, Program};
use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    measure::run()
}

#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
fn aot(vm: &Engine, b: &[u8]) -> Result<Program, Box<dyn Error>> {
    use kagari::{
        advanced::{AotBundle, AotPolicy, CancellationToken},
        program::aot::{AotBackend, AotBuild},
    };
    use kagari_bytecode::artifact::CompactArtifact;
    use std::{fs, num::NonZeroUsize, time::Instant};
    use tempfile::tempdir;

    let c = CancellationToken::default();
    let t = Instant::now();
    let art = CompactArtifact::from_bytes(b, &c)?;
    let build = AotBuild::prepare(
        art,
        AotBackend::Cranelift {
            jobs: NonZeroUsize::MIN,
        },
        &c,
    )?
    .unwrap();
    println!("aot_prepare {:?}", t.elapsed());
    let tmp = tempdir()?;
    let dir = tmp.path().join("bundle");
    let t = Instant::now();
    build.publish(&dir, &c)?;
    println!("aot_produce {:?}", t.elapsed());
    for file in fs::read_dir(&dir)? {
        let file = file?;
        println!("bundle {:?} {} B", file.file_name(), file.metadata()?.len());
    }
    let t = Instant::now();
    // SAFETY: private fresh output generated above with these exact bytes.
    let bundle = unsafe { AotBundle::load(&dir, &c) }?;
    println!("aot_load {:?}", t.elapsed());
    let t = Instant::now();
    let r = vm.link_aot(bundle, AotPolicy::AllowFallback, &c)?;
    println!("aot_link {:?}", t.elapsed());
    Ok(r)
}
