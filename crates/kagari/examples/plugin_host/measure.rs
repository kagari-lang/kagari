//! One process per measurement. The parent samples memory while we wait for each ACK.
use std::{
    error::Error,
    fs::{self, File},
    io::{self, Error as IoError, ErrorKind, Write},
    path::Path,
    time::{Duration, Instant},
};

use serde_json::json;

use crate::{
    INDENT, TIMEOUT,
    api::{self, Config},
    output_root,
    plugin::{PluginProgram, Timer},
    registry::{Binding, Host},
    reload::{Edit, Reload},
};

fn report(stage: &str, elapsed: Duration) -> io::Result<()> {
    let ns = elapsed.as_nanos();
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{}", json!({"stage": stage, "ns": ns}))?;
    stdout.flush()?;
    let mut ack = String::new();
    io::stdin().read_line(&mut ack)?;
    if !ack.ends_with('\n') {
        return Err(IoError::new(
            ErrorKind::UnexpectedEof,
            "missing sample acknowledgement",
        ));
    }
    Ok(())
}

fn source(index: usize, revision: i32) -> String {
    INDENT
        .replace("indent.next", &format!("indent.{index}"))
        .replace("column + 1", &format!("column + {revision}"))
}

fn dispatch(host: &mut Host, count: usize, revision: i32) {
    let results = host.dispatch(Binding::Event("save".into()), 2);
    assert_eq!(results.len(), count);
    for (id, result) in results {
        assert_eq!(
            result.unwrap(),
            2 * host.config.tabstop + revision,
            "{id:?}"
        );
    }
    assert!(host.tick().is_empty());
}

pub(crate) fn run(mode: &str, dir: &Path) -> Result<(), Box<dyn Error>> {
    let count = match mode {
        "engine" => 0,
        "one" => 1,
        "uncached" | "cold" | "warm" => 50,
        _ => return Err("expected engine, one, uncached, cold or warm".into()),
    };
    if !dir.is_absolute()
        || !dir.symlink_metadata()?.is_dir()
        || dir.canonicalize()?.parent() != Some(output_root().canonicalize()?.as_path())
    {
        return Err(
            "expected an absolute temporary directory directly under target/plugin-host".into(),
        );
    }
    let cache = matches!(mode, "cold" | "warm").then(|| dir.join("cache"));
    let warm = mode == "warm";
    let mut entries = fs::read_dir(dir)?;
    if warm {
        let store = dir.join("cache");
        if !store.symlink_metadata()?.is_dir()
            || fs::read_dir(store)?.next().transpose()?.is_none()
            || entries.try_fold(0, |n, entry| entry.map(|_| n + 1))? != count + 1
        {
            return Err("warm mode requires the complete directory from a cold run".into());
        }
    } else if entries.next().transpose()?.is_some() {
        return Err("fresh measurement directory must be empty".into());
    }
    let mut paths = Vec::new();
    for index in 0..count {
        let path = dir.join(format!("plugin_{index}.kgr"));
        let expected = source(index, 1);
        if warm {
            let metadata = path.symlink_metadata()?;
            if !metadata.is_file()
                || metadata.len() != expected.len() as u64
                || fs::read(&path)? != expected.as_bytes()
            {
                return Err(format!("unexpected warm input: {}", path.display()).into());
            }
        } else {
            File::create_new(&path)?.write_all(expected.as_bytes())?;
        }
        paths.push(path);
    }

    let start = Instant::now();
    let engine = api::engine(cache.as_deref())?;
    report("engine", start.elapsed())?;
    if count == 0 {
        return Ok(());
    }

    let start = Instant::now();
    let programs = paths
        .into_iter()
        .map(|path| engine.compile_file(path))
        .collect::<kagari::Result<Vec<_>>>()?;
    report("compile", start.elapsed())?;

    let start = Instant::now();
    let mut host = Host::new(Timer::new(TIMEOUT)?, Config::default());
    for program in programs {
        host.register(PluginProgram::Loose(program))?;
    }
    report("register", start.elapsed())?;

    let start = Instant::now();
    dispatch(&mut host, count, 1);
    report("dispatch", start.elapsed())?;

    let start = Instant::now();
    for plugin in host.plugins.values_mut() {
        plugin.collect()?;
    }
    report("collect", start.elapsed())?;

    let rounds: Vec<_> = (2..=4)
        .map(|revision| {
            let edits: Vec<_> = host
                .plugins
                .keys()
                .enumerate()
                .map(|(i, &id)| (id, source(i, revision)))
                .collect();
            (revision, edits)
        })
        .collect();
    // Only the first edit of a cached installation recovers its checked baseline.
    let mut repeated = Duration::ZERO;
    for (revision, edits) in rounds {
        let start = Instant::now();
        for (id, text) in edits {
            host.reload(id, Reload::KeepCallbacks(Edit::Loose(&text)))?;
        }
        let elapsed = start.elapsed();
        dispatch(&mut host, count, revision);
        if revision == 2 {
            report("first_edit", elapsed)?;
        } else {
            repeated += elapsed;
        }
    }
    report("reload", repeated)?;

    let start = Instant::now();
    host.unload_all()?;
    report("unload", start.elapsed())?;
    drop(engine);
    Ok(())
}
