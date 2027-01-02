use kagari_base::cancellation::CancellationToken;
use kagari_wasm_pack::publish;
use std::{env, error::Error, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let usage =
        "usage: kagari-wasm-pack PROGRAM.kbc RUNTIME.wasm OUT [--wasm-opt TOOL] [--omit WIRE]";
    let product = args.next().ok_or(usage)?;
    let runtime = args.next().ok_or(usage)?;
    let output = PathBuf::from(args.next().ok_or(usage)?);
    let mut optimizer = None;
    let mut omit = None;
    while let Some(option) = args.next() {
        let arg = args.next().ok_or(usage)?;
        if option == "--wasm-opt" {
            optimizer = Some(PathBuf::from(arg));
        } else if option == "--omit" {
            omit = Some(arg.to_str().ok_or(usage)?.parse()?);
        } else {
            return Err(usage.into());
        }
    }
    let pin = publish(
        fs::read(product)?,
        fs::read(runtime)?,
        &output,
        optimizer.as_deref(),
        omit,
        &CancellationToken::default(),
    )?;
    println!("{pin}");
    Ok(())
}
