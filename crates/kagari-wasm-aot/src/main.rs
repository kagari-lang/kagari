//! The second argument is a publisher pin supplied outside the bundle.
use blake3::Hash;
use kagari_base::cancellation::CancellationToken;
use kagari_wasm_aot::{Bundle, host::Actor};
use std::{env, path::Path};
use wasmtime::{Result, ensure, format_err};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let usage = "usage: kagari-wasm-aot DIR TRUSTED_MANIFEST_HASH [I32]";
    let path = args.next().ok_or_else(|| format_err!("{usage}"))?;
    let pin = Hash::from_hex(
        args.next()
            .and_then(|s| s.into_string().ok())
            .ok_or_else(|| format_err!("{usage}"))?,
    )?;
    let input = args
        .next()
        .map(|n| n.to_string_lossy().parse::<i32>())
        .transpose()?;
    ensure!(args.next().is_none(), "{usage}");
    let bundle = Bundle::read(Path::new(&path))?;
    let mut actor = Actor::load(&bundle, *pin.as_bytes(), &CancellationToken::default())?;
    let result = match input {
        Some(n) => actor.run(n)?,
        None => actor.run_entry()?,
    };
    actor.close();
    println!("{result}");
    Ok(())
}
