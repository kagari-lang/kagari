use kagari::RuntimeErrorKind;

use super::*;
use crate::{
    api::{Config, MAX_HOOKS, MAX_NAME_BYTES},
    plugin::PluginProgram,
    registry::{Error, MAX_COMMANDS_PER_TICK, PluginId},
};

fn staged_package(source: &str) -> Result<ScratchDir> {
    let dir = ScratchDir::new("test")?;
    stage_package(&dir.path, source)?;
    Ok(dir)
}

fn save() -> Binding {
    Binding::Event("save".into())
}

fn build() -> Binding {
    Binding::Command("project.build".into())
}

fn single(host: &mut Host, key: Binding, argument: i32, expected: i32) -> PluginId {
    let results = host.dispatch(key, argument);
    let [(id, Ok(value))] = results.as_slice() else {
        panic!("unexpected results: {results:?}")
    };
    assert_eq!(*value, expected);
    *id
}

fn queue_build(host: &mut Host) -> PluginId {
    single(host, Binding::Shortcut("Ctrl+B".into()), 40, 40)
}

fn execution(error: Error, expected: RuntimeErrorKind) {
    let Error::Script(kagari::Error::Execution(failure)) = error else {
        panic!("unexpected error: {error}")
    };
    assert_eq!(failure.kind(), expected);
}

#[test]
fn discovered_shortcut_defers_package_work_and_checks_both_owners() -> Result<()> {
    let engine = api::engine(None)?;
    let mut host = load(&engine, &sample())?;
    assert_eq!(host.plugins.len(), 3);
    assert_eq!(host.config.tabstop, 4);
    assert!(host.config.build_shortcut);
    let sender = queue_build(&mut host);
    // A synchronous run_command would already have incremented BUILDS.
    let target = single(&mut host, build(), 0, 1);
    assert_ne!(sender, target);
    assert!(matches!(host.tick().as_slice(), [Ok(42)]));
    assert!(host.tick().is_empty());

    let changed = PROJECT.replace("BUILDS += 1", "BUILDS += 3");
    queue_build(&mut host);
    host.reload(
        target,
        Reload::KeepCallbacks(Edit::PackageFile("src/lib.kgr", &changed)),
    )?;
    assert!(matches!(host.tick().as_slice(), [Ok(45)]));
    assert!(matches!(
        host.reload(
            target,
            Reload::Reregister(&engine, Replacement::Loose(PROJECT))
        ),
        Err(Error::WrongInput)
    ));
    let staged = staged_package(PROJECT)?;
    queue_build(&mut host);
    host.reload(
        target,
        Reload::Reregister(&engine, Replacement::PackageDir(&staged.path)),
    )?;
    assert!(matches!(host.tick().as_slice(), [Err(Error::Stale)]));
    single(&mut host, build(), 0, 1);
    queue_build(&mut host);
    host.unload(sender)?;
    assert!(matches!(host.tick().as_slice(), [Err(Error::Stale)]));
    single(&mut host, build(), 0, 2);
    host.unload_all()
}

#[test]
fn tick_bounds_fifo_work_and_defers_new_requests_with_their_original_owner() -> Result<()> {
    let engine = api::engine(None)?;
    let mut host = Host::new(Timer::new(TIMEOUT)?, Config::default());
    let relay = PROJECT
        .replace("Config, command", "Config, command, run_command")
        .replace(
            "BUILDS += 1;",
            r#"BUILDS += 1; if project <= 0 { run_command("indent.next", project); }"#,
        );
    for source in [include_str!("sample/plugins/build.kgr"), INDENT] {
        host.register(PluginProgram::Loose(engine.compile(source)?))?;
    }
    let project = host.register(PluginProgram::Loose(engine.compile(&relay)?))?;
    let budget = i32::try_from(MAX_COMMANDS_PER_TICK).unwrap();
    for arg in (0..budget).chain([-1]) {
        single(&mut host, Binding::Shortcut("Ctrl+B".into()), arg, arg);
    }
    let first = host.tick().into_iter().collect::<Result<Vec<_>>>()?;
    assert_eq!(
        first,
        (0..budget).map(|arg| 2 * arg + 1).collect::<Vec<_>>()
    );

    // The last build precedes indent.next(0); its own indent.next(-1) must wait.
    let second = host.tick().into_iter().collect::<Result<Vec<_>>>()?;
    assert_eq!(second, [budget, 1]);
    host.reload(
        project,
        Reload::Reregister(&engine, Replacement::Loose(PROJECT)),
    )?;
    assert!(matches!(host.tick().as_slice(), [Err(Error::Stale)]));
    assert!(host.tick().is_empty());
    host.unload_all()
}

#[test]
fn retained_closure_calls_current_code_and_only_valid_staging_swaps_routes() -> Result<()> {
    let engine = api::engine(None)?;
    let mut host = load(&engine, &sample())?;
    let id = single(&mut host, save(), 2, 9);
    let changed = INDENT
        .replace("column + 1", "column + 2")
        .replace("level * width", "level * width + 10");
    host.reload(id, Reload::KeepCallbacks(Edit::Loose(&changed)))?;
    host.plugins.get_mut(&id).unwrap().collect()?;
    single(&mut host, save(), 2, 10);
    single(&mut host, Binding::Command("indent.next".into()), 2, 4);

    let candidate = changed
        .replace("column + 2", "column + 3")
        .replace("indent.next", "indent.new");
    let duplicate = candidate.replace(
        "command(\"indent.new\", next_column);",
        "command(\"indent.new\", next_column); command(\"indent.new\", next_column);",
    );
    execution(
        host.reload(
            id,
            Reload::Reregister(&engine, Replacement::Loose(&duplicate)),
        )
        .unwrap_err(),
        RuntimeErrorKind::HostCallFailure,
    );
    let conflict = candidate.replace("indent.new", "project.build");
    assert!(
        matches!(host.reload(id, Reload::Reregister(&engine, Replacement::Loose(&conflict))), Err(Error::Conflict(key)) if key == build())
    );
    assert!(
        host.dispatch(Binding::Command("indent.new".into()), 0)
            .is_empty()
    );
    single(&mut host, save(), 2, 10);
    single(&mut host, build(), 0, 1);
    single(&mut host, Binding::Command("indent.next".into()), 2, 4);

    host.reload(
        id,
        Reload::Reregister(&engine, Replacement::Loose(&candidate)),
    )?;
    assert_eq!(single(&mut host, save(), 2, 21), id);
    assert!(
        host.dispatch(Binding::Command("indent.next".into()), 0)
            .is_empty()
    );
    single(&mut host, Binding::Command("indent.new".into()), 2, 5);
    host.unload_all()
}

#[test]
fn failing_teardown_cannot_leave_live_or_retargetable_routes() -> Result<()> {
    let engine = api::engine(None)?;
    let mut host = load(&engine, &sample())?;
    let id = single(&mut host, build(), 0, 1);
    let staged = staged_package(&PROJECT.replace("BUILDS += 1", "BUILDS += 2"))?;
    host.reload(
        id,
        Reload::Reregister(&engine, Replacement::PackageDir(&staged.path)),
    )?;
    single(&mut host, build(), 0, 2);
    let broken = PROJECT.replace("BUILDS = 0;", "command(\"project.build\", build);");
    host.reload(
        id,
        Reload::KeepCallbacks(Edit::PackageFile("src/lib.kgr", &broken)),
    )?;
    single(&mut host, build(), 0, 3);
    queue_build(&mut host);
    execution(
        host.unload(id).unwrap_err(),
        RuntimeErrorKind::HostCallFailure,
    );
    assert!(!host.plugins.contains_key(&id));
    assert!(host.dispatch(build(), 0).is_empty());
    let fresh = host.register(plugin::compile(
        &engine,
        &sample().join("plugins/project_tools"),
    )?)?;
    assert_ne!(fresh, id);
    assert!(matches!(host.tick().as_slice(), [Err(Error::Stale)]));
    single(&mut host, build(), 0, 1);
    single(&mut host, save(), 2, 9);
    host.unload_all()
}

#[test]
fn oversized_names_and_excess_registrations_do_not_publish_partial_hooks() -> Result<()> {
    let engine = api::engine(None)?;
    let mut host = Host::new(Timer::new(TIMEOUT)?, Config::default());
    let too_long = INDENT.replace("indent.next", &"x".repeat(MAX_NAME_BYTES + 1));
    let commands = (0..MAX_HOOKS)
        .map(|i| format!("command(\"c{i}\", next_column);"))
        .collect::<String>();
    let too_many = INDENT.replace("command(\"indent.next\", next_column);", &commands);
    for source in [too_long, too_many] {
        let program = PluginProgram::Loose(engine.compile(&source)?);
        execution(
            host.register(program).unwrap_err(),
            RuntimeErrorKind::HostCallFailure,
        );
        assert!(host.plugins.is_empty());
        assert!(host.dispatch(save(), 0).is_empty());
    }
    host.unload_all()
}

#[test]
fn watchdog_interrupts_running_script_without_poisoning_later_calls() -> Result<()> {
    let engine = api::engine(None)?;
    let mut host = Host::new(Timer::new(Duration::from_millis(100))?, Config::default());
    let runaway = INDENT
        .replace("indent.next", "slow.next")
        .replace("column + 1", "if column == 0 { loop {} } column + 1");
    let slow = host.register(PluginProgram::Loose(engine.compile(&runaway)?))?;
    let healthy = host.register(PluginProgram::Loose(engine.compile(INDENT)?))?;
    let mut results = host.dispatch(save(), 0).into_iter();
    let (id, failure) = results.next().unwrap();
    assert_eq!(id, slow);
    execution(failure.unwrap_err(), RuntimeErrorKind::Cancelled);
    assert!(matches!(results.next(), Some((id, Ok(1))) if id == healthy));
    assert!(results.next().is_none());
    assert!(matches!(
        host.dispatch(save(), 1).as_slice(),
        [(_, Ok(9)), (_, Ok(9))]
    ));
    host.unload_all()
}
