//! EL00 models for enum layout, transport, and retention costs.
//! Historical Vec-backed runtime measurements are documented in the enum layout design.

mod model;

use std::{env, process::ExitCode};

fn main() -> ExitCode {
    if env::args_os().skip(1).ne(["model"]) {
        eprintln!("usage: enum_layout_baseline model");
        return ExitCode::FAILURE;
    }
    model::run();
    ExitCode::SUCCESS
}
