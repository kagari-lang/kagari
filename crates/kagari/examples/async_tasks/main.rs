//! Run with `cargo run -p kagari --no-default-features --features source --example async_tasks`.
//! Pass an output path to emit the same program for a source-free host.
mod admission;
mod host;
mod provider;
mod source;

use std::{env, error::Error, fs, path::Path};

use kagari::advanced::CancellationToken;

type HostResult<T> = Result<T, Box<dyn Error>>;

fn main() -> HostResult<()> {
    let cancel = CancellationToken::default();
    let bytes = source::artifact_bytes(&cancel)?;
    if let Some(destination) = env::args_os().nth(1) {
        let destination = Path::new(&destination);
        if let Some(parent) = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(destination, bytes)?;
        println!("Wrote {}", destination.display());
        Ok(())
    } else {
        host::run_artifact(&bytes, &cancel)
    }
}
