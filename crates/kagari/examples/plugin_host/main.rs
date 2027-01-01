//! Run with `cargo run -p kagari --features cancellation --example plugin_host`.
mod api;
mod measure;
mod plugin;
mod registry;
mod reload;
#[cfg(test)]
mod tests;

use std::{
    env, error,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    result,
    time::Duration,
};

use kagari::Engine;

use crate::{
    plugin::Timer,
    registry::{Binding, Host, Result},
    reload::{Edit, Reload, Replacement},
};

const TIMEOUT: Duration = Duration::from_secs(2);
const INDENT: &str = include_str!("sample/plugins/indent.kgr");
const PROJECT: &str = include_str!("sample/plugins/project_tools/src/lib.kgr");

fn output_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("target/plugin-host")
}

struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn new(prefix: &str) -> Result<Self> {
        let root = output_root();
        fs::create_dir_all(&root)?;
        let path = root.join(format!("{prefix}-{}", fastrand::u64(..)));
        // Only a successful exclusive create gives us ownership for cleanup.
        fs::create_dir(&path)?;
        Ok(Self { path })
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.path) {
            eprintln!("failed to remove {}: {error}", self.path.display());
        }
    }
}

fn materialize(path: &Path, text: &str) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    File::create_new(path)?.write_all(text.as_bytes())?;
    Ok(())
}

fn stage_package(dir: &Path, source: &str) -> Result<()> {
    materialize(
        &dir.join("Kagari.toml"),
        include_str!("sample/plugins/project_tools/Kagari.toml"),
    )?;
    materialize(&dir.join("src/lib.kgr"), source)
}

fn sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/plugin_host/sample")
}

fn load(engine: &Engine, root: &Path) -> Result<Host> {
    let timer = Timer::new(TIMEOUT)?;
    let config = plugin::configure(engine.compile_file(root.join("init.kgr"))?, &timer)?;
    let mut host = Host::new(timer, config);
    for path in plugin::discover(&root.join("plugins"))? {
        match plugin::compile(engine, &path)
            .map_err(Into::into)
            .and_then(|p| host.register(p))
        {
            Ok(id) => println!("{id:?}: {}", path.display()),
            Err(error) => eprintln!("{}: {error}", path.display()),
        }
    }
    Ok(host)
}

fn demo() -> Result<()> {
    let scratch = ScratchDir::new("demo")?;
    let root = &scratch.path;
    for file in ["init.kgr", "plugins/build.kgr", "plugins/indent.kgr"] {
        materialize(&root.join(file), &fs::read_to_string(sample().join(file))?)?;
    }
    stage_package(&root.join("plugins/project_tools"), PROJECT)?;
    let engine = api::engine(Some(&root.join("cache")))?;
    engine.export_declarations(root.join(".kagari-host/declarations"))?;
    let mut host = load(&engine, root)?;
    let save = Binding::Event("save".into());
    let events = host.dispatch(save.clone(), 2);
    let [(indent, Ok(9))] = events.as_slice() else {
        panic!("unexpected save: {events:?}")
    };
    let keys = host.dispatch(Binding::Shortcut("Ctrl+B".into()), 40);
    assert!(matches!(keys.as_slice(), [(_, Ok(40))]));
    let builds = host.tick();
    assert!(matches!(builds.as_slice(), [Ok(41)]));
    println!("save: column 9; Ctrl+B: queued project 40, build returned 41");

    let changed = INDENT
        .replace("column + 1", "column + 2")
        .replace("level * width", "level * width + 10");
    host.reload(*indent, Reload::KeepCallbacks(Edit::Loose(&changed)))?;
    assert!(matches!(
        host.dispatch(save.clone(), 2).as_slice(),
        [(_, Ok(10))]
    ));
    host.reload(
        *indent,
        Reload::Reregister(&engine, Replacement::Loose(&changed)),
    )?;
    assert!(matches!(host.dispatch(save, 2).as_slice(), [(_, Ok(20))]));
    println!("KeepCallbacks: column 10; Reregister: column 20");

    let build = Binding::Command("project.build".into());
    let calls = host.dispatch(build.clone(), 40);
    let [(project, Ok(42))] = calls.as_slice() else {
        panic!("unexpected build: {calls:?}")
    };
    let changed = PROJECT.replace("BUILDS += 1", "BUILDS += 2");
    host.reload(
        *project,
        Reload::KeepCallbacks(Edit::PackageFile("src/lib.kgr", &changed)),
    )?;
    assert!(matches!(
        host.dispatch(build.clone(), 40).as_slice(),
        [(_, Ok(44))]
    ));
    let staged = root.join("staged/project_tools");
    stage_package(&staged, &changed)?;
    host.reload(
        *project,
        Reload::Reregister(&engine, Replacement::PackageDir(&staged)),
    )?;
    assert!(matches!(host.dispatch(build, 40).as_slice(), [(_, Ok(42))]));
    println!("Package build: retained counter 4; fresh counter 2");
    host.unload_all()
}

fn main() -> result::Result<(), Box<dyn error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => demo()?,
        [flag, mode, dir] if flag == "--measure" => {
            measure::run(mode.to_str().ok_or("invalid mode")?, Path::new(dir))?;
        }
        _ => return Err("usage: plugin_host [--measure MODE DIR]".into()),
    }
    Ok(())
}
