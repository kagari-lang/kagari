use kagari_base::observe;
use kagari_cli::kg;
use std::process;

fn main() {
    // Drop the runtime and finish CLI output before handing the full i32 to the OS.
    let status = {
        let _observation = observe::start();
        let _stage = observe::span("cli.total");
        kg()
    };
    if status != 0 {
        process::exit(status);
    }
}
