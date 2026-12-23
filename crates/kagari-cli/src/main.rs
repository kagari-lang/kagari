use kagari_base::observe;
use kagari_cli::kg;
#[cfg(windows)]
use mimalloc::MiMalloc;
use std::process;

// Parallel compilation frequently releases a worker's allocations on
// another thread. Keep allocator selection local to the CLI executable.
#[cfg(windows)]
#[global_allocator]
static ALLOCATOR: MiMalloc = MiMalloc;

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
