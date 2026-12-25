//! Create package inputs without resolving dependencies or editing parent workspaces.

use crate::{
    CliError,
    args::{CreateArgs, Destination},
    storage::link,
};
use kagari_package::manifest::{DEFAULT_ROOT, MANIFEST_NAME, is_package_name};
use std::{
    fs::{self, File, FileType},
    io::{self, ErrorKind, Write},
    path::Path,
};

const APP_ROOT: &str = "src/main.kgr";
const APP: &str = include_str!("create/main.kgr");
const LIB: &str = include_str!("create/lib.kgr");

#[derive(Default)]
struct Existing {
    src: bool,
    ignore: bool,
    root: Option<&'static str>,
}

fn package_name(directory: &Path, explicit: Option<String>) -> Result<String, CliError> {
    let resolved;
    let name = if let Some(name) = explicit {
        name
    } else {
        let path = if directory.file_name().is_none() {
            resolved = directory
                .canonicalize()
                .map_err(|error| failure(directory, error))?;
            &resolved
        } else {
            directory
        };
        path.file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| invalid(directory, "cannot infer a package name. Supply --name"))?
            .to_owned()
    };
    if !is_package_name(&name) {
        return Err(CliError::message(
            1,
            format!(
                "invalid package name {name:?}\nhelp: supply --name with 1 to 256 ASCII letters, digits, underscores or hyphens. Start with a letter or underscore and avoid a lone underscore."
            ),
        ));
    }

    Ok(name)
}

pub(crate) fn run(destination: Destination, options: CreateArgs) -> Result<(), CliError> {
    let (directory, name, existing) = match destination {
        Destination::New(path) => {
            let name = package_name(&path, options.name)?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|error| failure(parent, error))?;
            }
            fs::create_dir(&path).map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists => invalid(
                    &path,
                    "already exists. Use `kg init` in an existing directory",
                ),
                _ => failure(&path, error),
            })?;
            (path, name, Existing::default())
        }
        Destination::Existing(path) => {
            let existing = inspect(&path, options.lib)?;
            let name = package_name(&path, options.name)?;
            (path, name, existing)
        }
    };
    let root = if let Some(root) = existing.root {
        root
    } else {
        let (root, source) = if options.lib {
            (DEFAULT_ROOT, LIB)
        } else {
            (APP_ROOT, APP)
        };
        if !existing.src {
            let src = directory.join("src");
            fs::create_dir(&src).map_err(|error| failure(&src, error))?;
        }
        write_new(&directory.join(root), source)?;
        root
    };
    if !existing.ignore {
        write_new(&directory.join(".gitignore"), "/target/\n")?;
    }
    // Publish the manifest last so discovery cannot see a missing starter source.
    let contents =
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nroot = \"{root}\"\n");
    write_new(&directory.join(MANIFEST_NAME), &contents)?;
    writeln!(
        io::stderr().lock(),
        "Created package `{name}` in {}",
        directory.display()
    )
    .map_err(|error| CliError::message(1, error.to_string()))
}

fn inspect(directory: &Path, lib: bool) -> Result<Existing, CliError> {
    if !entry(directory)?.is_some_and(|kind| kind.is_dir()) {
        return Err(invalid(directory, "expected an existing directory"));
    }
    let manifest = directory.join(MANIFEST_NAME);
    if entry(&manifest)?.is_some() {
        return Err(invalid(&manifest, "package manifest already exists"));
    }
    let src = directory.join("src");
    let mut existing = Existing {
        src: match entry(&src)? {
            Some(kind) if kind.is_dir() => true,
            Some(_) => return Err(invalid(&src, "expected a directory")),
            None => false,
        },
        ignore: regular_file(&directory.join(".gitignore"))?,
        root: None,
    };
    let candidates = if lib {
        &[DEFAULT_ROOT, "lib.kgr"][..]
    } else {
        &[APP_ROOT, "main.kgr", DEFAULT_ROOT, "lib.kgr"][..]
    };
    for &root in candidates {
        if regular_file(&directory.join(root))? {
            existing.root = Some(root);
            break;
        }
    }
    Ok(existing)
}

fn entry(path: &Path) -> Result<Option<FileType>, CliError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if link(&metadata) => {
            Err(invalid(path, "links and reparse points are not allowed"))
        }
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failure(path, error)),
    }
}

fn regular_file(path: &Path) -> Result<bool, CliError> {
    match entry(path)? {
        Some(kind) if kind.is_file() => Ok(true),
        Some(_) => Err(invalid(path, "expected a regular file")),
        None => Ok(false),
    }
}

fn write_new(path: &Path, contents: &str) -> Result<(), CliError> {
    let mut file = File::create_new(path).map_err(|error| failure(path, error))?;
    if let Err(error) = file.write_all(contents.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(failure(path, error));
    }
    Ok(())
}

fn invalid(path: &Path, message: &str) -> CliError {
    CliError::message(
        1,
        format!("cannot initialize `{}`: {message}", path.display()),
    )
}

fn failure(path: &Path, error: io::Error) -> CliError {
    invalid(path, &error.to_string())
}
