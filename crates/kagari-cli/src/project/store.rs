//! A manifest replacement commits exactly one root. All filesystem users of
//! the store coordinate through the same stable lock, including cleanup.

mod clean;
mod manifest;
mod sessions;
mod snapshot;
#[cfg(test)]
mod tests;
mod verdict;

use self::{
    manifest::{Generation, Owner},
    verdict::Verdict,
};
use crate::{
    CliError,
    args::{ProjectAction, ProjectArgs, ScriptBuild},
    delivery::{Delivery, Encoded},
    project::{locate, package_error},
    report::product::Product,
};
use blake3::{Hasher, hash};
use kagari_base::{cancellation::CancellationToken, identity::PackageId, observe};
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_package::{
    snapshot::ProgramInputs,
    storage::{Store, directory, file, publication::Staged},
    workspace::{MemberSelection, WorkspaceInputs},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{from_slice, to_vec};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
    fs::File,
    io::{ErrorKind, Read},
    iter,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

const MANIFEST: &str = "current.build.json";
const OWNER: &str = "owner.json";
const MAX_OWNER_RECORD: usize = 1024 * 1024;
const TAG: &[u8] =
    b"Signature: 8a477f597d28d172789f06886806bc55\n# Kagari managed build products\n";

pub(crate) struct Target {
    store: Store,
    workspace: String,
    profile: &'static str,
}

pub(super) struct Ticket<'a> {
    target: &'a Target,
    inputs: &'a ProgramInputs,
    owner: Owner,
    action: ProjectAction,
    jobs: NonZeroUsize,
    dir: PathBuf,
    suppliers: BTreeMap<PackageId, Owner>,
    predecessor: Option<String>,
    root_limit: usize,
    pub(super) output_inputs: Option<Vec<u8>>,
    pub(super) program: Option<VerifiedCompactProgram>,
    epoch: u64,
}

type Sessions<T> = BTreeMap<PackageId, T>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reuse {
    Bypass,
    Exact,
    Incremental,
}

pub(super) struct Published {
    pub reused: bool,
    pub program: Option<VerifiedCompactProgram>,
    pub product: Product,
    pub export: Result<(), CliError>,
}

impl Target {
    pub fn open(
        workspace: &Path,
        parent: Option<PathBuf>,
        script: ScriptBuild,
    ) -> Result<Self, CliError> {
        let parent = parent.unwrap_or_else(|| workspace.join("target"));
        let store = Store::open(&parent.join("kagari"), true)?
            .ok_or_else(|| failure("missing managed directory"))?;
        let profile = script.profile_name();
        Ok(Self {
            store,
            workspace: workspace_id(workspace)?,
            profile,
        })
    }

    fn profile_dir(&self) -> PathBuf {
        self.store.root().join(self.profile)
    }

    pub(super) fn begin<'a>(
        &'a self,
        inputs: &'a ProgramInputs,
        action: ProjectAction,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> Result<Ticket<'a>, CliError> {
        let owner = Owner::new(
            &self.workspace,
            self.profile,
            inputs.root(),
            action.kind().extension(),
        );
        let dir = self.profile_dir().join("roots").join(owner.scope()?);
        let _guard = self.store.read(cancel)?;
        let predecessor = revision_checked(&dir, &owner)?;
        Ok(Ticket {
            target: self,
            inputs,
            owner,
            action,
            jobs,
            program: None,
            dir,
            suppliers: BTreeMap::new(),
            predecessor,
            root_limit: sessions::root_limit(inputs, cancel)?,
            output_inputs: None,
            epoch: epoch(&self.store)?,
        })
    }
}

impl Ticket<'_> {
    pub fn build(
        mut self,
        input: String,
        output: Option<&Path>,
        reuse: Reuse,
        project: bool,
        cancel: &CancellationToken,
        compile: impl FnOnce(
            Sessions<Vec<Vec<u8>>>,
            &mut Self,
            Option<(Vec<u8>, Delivery)>,
        ) -> Result<(Encoded, Option<Sessions<Vec<u8>>>), CliError>,
    ) -> Result<Published, CliError> {
        if reuse != Reuse::Bypass
            && let Some(product) = self.restore(&input, output, cancel)?
        {
            observe::count("cache.exact", 1);
            return Ok(product);
        }
        observe::count("cache.compile", 1);
        let (previous, prior) = if reuse == Reuse::Incremental {
            let prior = self.previous_output(cancel)?;
            (self.sessions(!project || prior.is_none(), cancel)?, prior)
        } else {
            (Sessions::default(), None)
        };
        check(cancel)?;
        let (delivery, session) = compile(previous, &mut self, prior)?;
        self.commit(
            input,
            delivery,
            session.filter(|_| reuse == Reuse::Incremental),
            output,
            cancel,
        )
    }

    /// The complete encoded set is admitted before the publication lock. A
    /// stale writer may reuse an identical winner but may not replace it.
    fn commit(
        mut self,
        input: String,
        delivery: Encoded,
        session: Option<Sessions<Vec<u8>>>,
        output: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Published, CliError> {
        let _stage = observe::span("project.commit");
        let delivery = delivery.into_delivery(self.action.kind())?;
        let generation = Generation::new(&self.owner, input, &delivery)?;
        let bytes = json(&generation)?;
        let store = &self.target.store;
        let profile = self.target.profile_dir();
        let _guard = store.write(cancel)?;
        let _writer = observe::span("project.writer");
        check(cancel)?;
        let revision = revision_checked(&self.dir, &self.owner)?;
        let candidate = hash(&bytes);
        let same = revision.as_deref() == Some(candidate.to_hex().as_str());
        if epoch(store)? != self.epoch || (revision != self.predecessor && !same) {
            return Err(failure(
                "stale build, generation changed during compilation",
            ));
        }
        directory(&profile, true)?;
        install(&profile.join("CACHEDIR.TAG"), TAG)?;
        directory(&profile.join("deps"), true)?;
        if !directory(&self.dir, false)? {
            directory(&self.dir, true)?;
            install(&self.dir.join(OWNER), &json(&self.owner)?)?;
        }
        let claims = self.dir.join("claims");
        directory(&claims, true)?;
        let products =
            iter::once(&delivery.root).chain(delivery.dependencies.iter().map(|(_, bytes)| bytes));
        for (entry, data) in generation.entries().zip(products) {
            check(cancel)?;
            let name = entry.file();
            let receipt = claims.join(name);
            let token = claim(&generation.scope, name);
            let object = profile.join("deps").join(name);
            let owned = file(&receipt)? && read(&receipt, 64)? == token.as_bytes();
            if owned && file(&object)? {
                // A matching claim permits repairing damaged managed bytes.
                // Never replace a foreign file or change an inode in place.
                if !identical(&object, data)? {
                    let staged = Staged::write(&object, data)?;
                    check(cancel)?;
                    staged.replace(&object)?;
                }
            } else {
                if file(&object)? && !identical(&object, data)? {
                    return Err(failure(format!(
                        "conflicting unowned product {}",
                        object.display()
                    )));
                }
                install(&receipt, token.as_bytes())?;
                install(&object, data)?;
            }
        }
        // An identical concurrent winner keeps its own history. A repair of
        // the acquired generation can still replace a damaged session.
        let mut history = Vec::new();
        if revision == self.predecessor {
            let owner = Verdict::owner(self.target, self.inputs);
            let mut reference = None;
            if let Some(mut blob) = self.output_inputs.take() {
                blob.extend(candidate.as_bytes());
                if let Some((file, id)) =
                    sessions::stage(&self.dir, &generation.scope, blob, false, cancel)?
                {
                    history.push((self.dir.join(sessions::NAME), file));
                    reference = Some((&owner, Verdict::reference(id, self.action.kind())));
                }
            }
            history.extend(self.target.stage_sessions(
                &self.suppliers,
                session.unwrap_or_default(),
                reference,
                cancel,
            )?);
        }
        if !same {
            let path = self.dir.join(MANIFEST);
            let staged = Staged::write(&path, &bytes)?;
            check(cancel)?;
            staged.replace(&path)?;
        } else {
            check(cancel)?;
        }
        // The optional cache never makes an uncommitted generation visible.
        // Once committed, report the managed paths even on a post-commit error.
        let cached = history
            .into_iter()
            .try_for_each(|(path, file)| file.replace(&path));
        let mut published = self.export(&generation, &delivery.root, output, cancel);
        published.export = published.export.and(cached.map_err(Into::into));
        published.program = self.program;
        Ok(published)
    }

    fn export(
        &self,
        generation: &Generation,
        root: &[u8],
        output: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Published {
        let product = generation.product(&self.target.profile_dir());
        let export = (|| {
            let stable = self.owner.export(&self.dir);
            check(cancel)?;
            file(&stable)?;
            Staged::write(&stable, root)?.replace(&stable)?;
            if let Some(path) = output {
                check(cancel)?;
                let parent = path
                    .parent()
                    .ok_or_else(|| failure("missing export parent"))?
                    .canonicalize()
                    .map_err(|error| {
                        failure(format!("cannot export to {}: {error}", path.display()))
                    })?;
                if parent.starts_with(self.target.store.root()) {
                    return Err(failure(format!(
                        "explicit output {} overlaps the managed store",
                        path.display()
                    )));
                }
                Staged::write(path, root)?.replace(path)?;
            }
            Ok(())
        })();
        Published {
            product,
            export,
            reused: false,
            program: None,
        }
    }
}

fn check_owner(dir: &Path, owner: &Owner) -> Result<(), CliError> {
    let recorded: Owner = decode(&dir.join(OWNER), MAX_OWNER_RECORD)?;
    if recorded != *owner {
        return Err(failure("generation owner mismatch"));
    }
    Ok(())
}

fn revision_checked(dir: &Path, owner: &Owner) -> Result<Option<String>, CliError> {
    if directory(dir, false)? {
        check_owner(dir, owner)?;
        revision(dir)
    } else {
        Ok(None)
    }
}

fn revision(dir: &Path) -> Result<Option<String>, CliError> {
    let path = dir.join(MANIFEST);
    if !file(&path)? {
        return Ok(None);
    }
    let mut hasher = Hasher::new();
    hasher
        .update_reader(File::open(&path).map_err(failure)?)
        .map_err(failure)?;
    Ok(Some(hasher.finalize().to_hex().to_string()))
}

fn epoch(store: &Store) -> Result<u64, CliError> {
    let path = store.root().join(".clean-epoch");
    if !file(&path)? {
        return Ok(0);
    }
    let bytes = read(&path, 8)?;
    Ok(u64::from_le_bytes(
        bytes
            .try_into()
            .map_err(|_| failure("invalid clean epoch"))?,
    ))
}

fn workspace_id(workspace: &Path) -> Result<String, CliError> {
    let path = workspace.canonicalize().map_err(failure)?;
    Ok(digest(path.as_os_str().as_encoded_bytes()))
}

fn digest(bytes: &[u8]) -> String {
    hash(bytes).to_hex().to_string()
}

fn valid_digest(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn claim(scope: &str, name: &str) -> String {
    digest(format!("kagari object claim {scope}/{name}").as_bytes())
}

fn check(cancel: &CancellationToken) -> Result<(), CliError> {
    cancel.check().map_err(|_| failure("build cancelled"))
}

fn json<T: Serialize>(value: &T) -> Result<Vec<u8>, CliError> {
    to_vec(value).map_err(failure)
}

fn decode<T: DeserializeOwned>(path: &Path, max: usize) -> Result<T, CliError> {
    from_slice(&read(path, max)?)
        .map_err(|error| failure(format!("invalid record {}: {error}", path.display())))
}

fn read(path: &Path, max: usize) -> Result<Vec<u8>, CliError> {
    let _stage = observe::span("store.read");
    if !file(path)? {
        return Err(failure(format!("missing managed file {}", path.display())));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(failure)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(failure)?;
    if bytes.len() > max {
        return Err(failure(format!(
            "oversized managed file {}",
            path.display()
        )));
    }
    observe::count("store.read_bytes", bytes.len());
    Ok(bytes)
}

fn identical(path: &Path, bytes: &[u8]) -> Result<bool, CliError> {
    if File::open(path)
        .map_err(failure)?
        .metadata()
        .map_err(failure)?
        .len()
        != bytes.len() as u64
    {
        return Ok(false);
    }
    Ok(read(path, bytes.len())? == bytes)
}

fn install(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    if !file(path)? {
        let staged = Staged::write(path, bytes)?;
        match staged.link(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(failure(error)),
        }
    }
    if read(path, bytes.len())? != bytes {
        return Err(failure(format!(
            "conflicting managed file {}",
            path.display()
        )));
    }
    Ok(())
}

fn failure(error: impl Display) -> CliError {
    CliError::message(1, format!("managed build store: {error}"))
}

#[derive(Default)]
pub(super) struct Removed {
    pub files: usize,
    pub bytes: u128,
}

pub(super) fn clean_project(
    args: &ProjectArgs,
    release: bool,
    cwd: &Path,
    cancel: &CancellationToken,
) -> Result<Removed, CliError> {
    let (source, directory) = locate(args, cwd)?;
    let workspace = WorkspaceInputs::load(
        &source,
        &directory,
        Default::default(),
        Default::default(),
        cancel,
    )
    .map_err(package_error)?;
    let selected = if args.packages.is_empty() {
        None
    } else {
        let members = workspace
            .select(&MemberSelection::Names(args.packages.clone()))
            .map_err(package_error)?;
        Some(
            members
                .into_iter()
                .map(|(_, package)| package.family.package_id().as_str().to_owned())
                .collect::<BTreeSet<_>>(),
        )
    };
    let path = source.root().join(&workspace.directory);
    let parent = args
        .target_dir
        .as_ref()
        .map_or_else(|| path.join("target"), |path| cwd.join(path));
    let Some(store) = Store::open(&parent.join("kagari"), false)? else {
        return Ok(Removed::default());
    };
    clean::remove(
        &store,
        &workspace_id(&path)?,
        selected.as_ref(),
        release,
        cancel,
    )
}
