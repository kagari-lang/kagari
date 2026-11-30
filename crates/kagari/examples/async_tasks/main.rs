//! Run with `cargo run -p kagari --example async_tasks --no-default-features --features stdlib`.
mod host;
mod provider;
mod source;

use provider::FakeIo;
use std::{env, error::Error, fs, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    let io = FakeIo::default();
    let (engine, checked) = source::compile(&io)?;
    // The optional destination emits the exact product for source-free hosts.
    if let Some(destination) = env::args_os().nth(1) {
        let destination = Path::new(&destination);
        if let Some(parent) = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(destination, source::artifact_bytes(&engine, &checked)?)?;
        println!("Wrote {}", destination.display());
        Ok(())
    } else {
        let program = engine
            .prepare(&checked, Default::default())
            .map_err(|error| format!("{error:?}"))?;
        host::run_with_runtime(
            engine.runtime(Default::default()),
            program.into_program(),
            io,
        )
    }
}
