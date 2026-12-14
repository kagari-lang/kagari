//! Load one source package closure and explicitly call several public entries.

use kagari::engine::source::{SourceSession, prepare};
use kagari_base::cancellation::CancellationToken;
use kagari_package::{
    filesystem::FilesystemSources,
    project::{ProjectInputs, ProjectOptions},
};
use kagari_stdlib::portable;
use std::path::PathBuf;

fn main() {
    let directory =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/package-workspace");
    let sources = FilesystemSources::new(&directory).expect("approved source directory");
    let cancel = CancellationToken::default();
    let project = ProjectInputs::load(&sources, "", &ProjectOptions::default(), &cancel)
        .expect("package project");
    let session = SourceSession::standard(None, &cancel).expect("source session");
    let checked = session
        .compile_package(&project.programs()["gameplay"], &cancel)
        .expect("checked package");
    let verified = prepare(&checked, &Default::default()).expect("verified program");
    let engine = portable::installation(Default::default(), &cancel)
        .expect("standard providers")
        .into_engine();
    let program = engine.link(verified, &cancel).expect("linked program");
    let mut actor = program.runtime(Default::default());
    let login = program.bind::<(), i32>("on_login").expect("public entry");
    let tick = program.bind::<(), i32>("tick").expect("public entry");
    let damage = program.bind::<(i32,), i32>("damage").expect("public alias");
    let login = actor.call_with_cancel(login, (), &cancel).unwrap();
    let tick = actor.call_with_cancel(tick, (), &cancel).unwrap();
    let damage = actor.call_with_cancel(damage, (21,), &cancel).unwrap();
    assert_eq!((login, tick, damage), (40, 2, 42));
    println!("on_login={login}, tick={tick}, damage(21)={damage}");
}
