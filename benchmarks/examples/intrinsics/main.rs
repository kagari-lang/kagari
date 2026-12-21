//! Matched execution of one stripped package on the three Windows engines.

#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
mod measure;

#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
use std::error::Error;

#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
fn main() -> Result<(), Box<dyn Error>> {
    measure::run()
}

#[cfg(not(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc")))]
fn main() {
    eprintln!("Reloadable Cranelift AOT requires x86-64 Windows MSVC.");
}
