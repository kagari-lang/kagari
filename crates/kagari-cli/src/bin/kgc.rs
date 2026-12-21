use kagari_base::observe;
use std::process::ExitCode;

use kagari_cli::kgc;

fn main() -> ExitCode {
    let _observation = observe::start();
    let _stage = observe::span("cli.total");
    kgc()
}
