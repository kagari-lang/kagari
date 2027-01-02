//! Dynamic LSP declaration watches. Workers probe; the MainLoop commits targets and owns registrations.

use crate::protocol::source_uri;
use kagari_analyzer::workspace::standalone::WatchKind;
use kagari_source::declaration_tree::profile;
use lsp_server::{Message, Request, RequestId, Response};
use lsp_types::{
    Uri,
    notification::{DidChangeWatchedFiles, Notification},
    request::{RegisterCapability, Request as RequestMethod, UnregisterCapability},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, MAIN_SEPARATOR, Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Exact,
    Host,
    Ancestor,
    Tree,
}

/// The export watch frontier observed by a discovery worker, not a live filesystem view.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct WatchTarget(Vec<Frontier>);

#[derive(Clone, PartialEq, Eq)]
struct Frontier {
    scope: Scope,
    path: PathBuf,
    base_uri: Uri,
    relative_pattern: String,
    absolute_pattern: String,
}

impl WatchTarget {
    pub(crate) fn probe(root: &Path, directory: &Path) -> Option<Self> {
        Some(Self(vec![Frontier::probe(root, directory)?]))
    }

    pub(crate) fn standalone(root: &Path, paths: &BTreeMap<PathBuf, WatchKind>) -> Option<Self> {
        let targets = paths
            .iter()
            .map(|(path, kind)| {
                let base = if path != root && path.starts_with(root) {
                    root
                } else {
                    path.parent()?
                };
                Some(Frontier {
                    scope: match kind {
                        WatchKind::Entry => Scope::Exact,
                        WatchKind::Host => Scope::Host,
                    },
                    path: path.clone(),
                    // A bare drive root is a directory URI, not a document key.
                    base_uri: if cfg!(windows) && base.parent().is_none() {
                        format!("file:///{}", base.to_str()?.replace(MAIN_SEPARATOR, "/"))
                            .parse()
                            .ok()?
                    } else {
                        source_uri(base.to_str()?)?
                    },
                    relative_pattern: path_pattern(path.strip_prefix(base).ok()?)?,
                    absolute_pattern: path_pattern(path)?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        (!targets.is_empty()).then_some(Self(targets))
    }

    fn watchers(&self, relative: bool) -> Vec<Value> {
        self.0
            .iter()
            .flat_map(|entry| entry.watchers(relative))
            .collect()
    }
}

impl Frontier {
    /// Probe only the literal intermediate directories, without following symlinks.
    /// Call off-loop with normalized absolute paths. The export directory itself may
    /// be absent; an external export keeps its own parent as the relative pattern base.
    pub(crate) fn probe(root: &Path, directory: &Path) -> Option<Self> {
        if !root.is_absolute()
            || !directory.is_absolute()
            || [root, directory]
                .into_iter()
                .any(|path| path.components().any(|part| part == Component::ParentDir))
        {
            return None;
        }
        directory.to_str()?;
        let base = if directory.starts_with(root) {
            root
        } else {
            directory.parent()?
        };
        let base_uri = source_uri(base.to_str()?)?;
        let mut path = base.to_owned();
        let mut scope = Scope::Tree;
        // Zed can miss a tree registered before its ignored parents exist.
        for component in directory.strip_prefix(base).ok()?.components() {
            path.push(component);
            if path == directory {
                break;
            }
            if !fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir()) {
                scope = Scope::Ancestor;
                break;
            }
        }
        let relative_pattern = path_pattern(path.strip_prefix(base).ok()?)?;
        let absolute_pattern = path_pattern(&path)?;
        Some(Self {
            scope,
            path,
            base_uri,
            relative_pattern,
            absolute_pattern,
        })
    }

    fn watchers(&self, relative: bool) -> Vec<Value> {
        let literal = if relative {
            &self.relative_pattern
        } else {
            &self.absolute_pattern
        };
        let watcher = |pattern: &str| {
            let glob = if relative {
                json!({"baseUri": self.base_uri, "pattern": pattern})
            } else {
                json!(pattern)
            };
            json!({"globPattern": glob})
        };
        let mut watchers = vec![watcher(literal)];
        if self.scope == Scope::Host {
            for suffix in ["declarations", "declarations/**/*", "std-profile.toml"] {
                watchers.push(watcher(&format!("{literal}/{suffix}")));
            }
        }
        if self.scope == Scope::Tree {
            let pattern = if literal.ends_with('/') || literal.is_empty() {
                format!("{literal}**/*")
            } else {
                format!("{literal}/**/*")
            };
            watchers.push(watcher(&pattern));
            // The directory prefix is already escaped for the client's glob syntax.
            let (parent, _) = literal.rsplit_once('/').unwrap_or(("", literal));
            let sibling = profile::path(&self.path);
            let name = path_pattern(Path::new(sibling.file_name().expect("profile filename")))
                .expect("UTF-8 profile name");
            let pattern = if parent.is_empty() {
                name
            } else {
                format!("{parent}/{name}")
            };
            watchers.push(watcher(&pattern));
        }
        watchers
    }
}

struct Registration {
    id: RequestId,
    target: WatchTarget,
}

pub(crate) struct DeclarationWatch {
    root_id: u64,
    relative: bool,
    sequence: u64,
    target: Option<WatchTarget>,
    active: Option<Registration>,
    pending: Option<Registration>,
    retired: bool,
}

impl DeclarationWatch {
    /// Create one watch for a root on a client supporting dynamic registration.
    /// The root ID must be unique for the session, including removals and re-additions.
    pub(crate) fn new(root_id: u64, relative: bool) -> Self {
        Self {
            root_id,
            relative,
            sequence: 0,
            target: None,
            active: None,
            pending: None,
            retired: false,
        }
    }

    /// Apply a probe only for the current discovery, even on a malformed publication. `None` withdraws
    /// the export watch without retiring the root or resetting its request sequence.
    pub(crate) fn update_target(
        &mut self,
        target: Option<WatchTarget>,
        outgoing: &mut Vec<Message>,
    ) {
        if !self.retired {
            self.target = target;
            self.reconcile(outgoing);
        }
    }

    /// Test a normalized local path against the acknowledged frontier, not the latest probe.
    pub(crate) fn observes(&self, path: &Path) -> bool {
        // Notifications carry no registration ID. An acknowledgement triggers a new
        // discovery to catch changes hidden during registration and ancestor handoffs.
        self.active.as_ref().is_some_and(|active| {
            active.target.0.iter().any(|entry| match entry.scope {
                Scope::Exact => path == entry.path,
                Scope::Host => path.starts_with(&entry.path),
                Scope::Ancestor => self.pending.is_none() && path == entry.path,
                Scope::Tree => path.starts_with(&entry.path) || path == profile::path(&entry.path),
            })
        })
    }

    /// Retry or advance the frontier using only the latest committed target.
    pub(crate) fn reconcile(&mut self, outgoing: &mut Vec<Message>) {
        let Some(target) = &self.target else {
            self.unregister_active(outgoing);
            return;
        };
        if self.pending.is_some()
            || self
                .active
                .as_ref()
                .is_some_and(|active| active.target == *target)
        {
            return;
        }
        let watchers = target.watchers(self.relative);
        let target = target.clone();
        let id = self.next_id();
        outgoing.push(Request::new(id.clone(), RegisterCapability::METHOD.into(), json!({
            "registrations": [{"id": id, "method": DidChangeWatchedFiles::METHOD, "registerOptions": {"watchers": watchers}}]
        })).into());
        self.pending = Some(Registration { id, target });
    }

    /// Match an outstanding registration even after root retirement. Unregistration
    /// replies do not change the frontier and do not need to be routed to the watch.
    pub(crate) fn owns_response(&self, id: &RequestId) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.id == *id)
    }

    /// Returns true when the MainLoop must schedule fresh discovery for this root.
    /// Even if the committed target is unchanged, files may have appeared before the
    /// client installed the watch. Reconcile may also send a newer committed target.
    pub(crate) fn acknowledge(&mut self, response: Response, outgoing: &mut Vec<Message>) -> bool {
        if !self.owns_response(&response.id) {
            return false;
        }
        let next = self.pending.take().expect("matched pending registration");
        match response.response_result {
            Ok(Value::Null) => {}
            Ok(_) => {
                eprintln!(
                    "kagari-analyzer: expected null registration result for {}",
                    response.id
                );
                return false;
            }
            Err(error) => {
                eprintln!(
                    "kagari-analyzer: could not register declaration watcher {}: {}",
                    response.id, error.message
                );
                return false;
            }
        }
        if self.target.is_none() {
            // Unregister only once the client has confirmed it knows this registration.
            self.unregister(next.id, outgoing);
            return false;
        }
        self.unregister_active(outgoing);
        self.active = Some(next);
        self.reconcile(outgoing);
        true
    }

    /// Stop observing immediately and unregister the active watch. Retain this object
    /// for reply routing while `has_pending_registration()` is true; a late success
    /// emits only an unregistration, never a rescan or another registration.
    pub(crate) fn retire(&mut self, outgoing: &mut Vec<Message>) {
        self.retired = true;
        self.target = None;
        self.unregister_active(outgoing);
    }

    pub(crate) fn has_pending_registration(&self) -> bool {
        self.pending.is_some()
    }

    fn next_id(&mut self) -> RequestId {
        self.sequence += 1;
        format!(
            "kagari-declaration-watch-{}-{}",
            self.root_id, self.sequence
        )
        .into()
    }

    fn unregister_active(&mut self, outgoing: &mut Vec<Message>) {
        if let Some(active) = self.active.take() {
            self.unregister(active.id, outgoing);
        }
    }

    fn unregister(&mut self, id: RequestId, outgoing: &mut Vec<Message>) {
        // The spelling of `unregisterations` is part of the LSP wire format.
        outgoing.push(
            Request::new(
                self.next_id(),
                UnregisterCapability::METHOD.into(),
                json!({
                    "unregisterations": [{"id": id, "method": DidChangeWatchedFiles::METHOD}]
                }),
            )
            .into(),
        );
    }
}

fn path_pattern(path: &Path) -> Option<String> {
    let path = path.to_str()?.replace('\\', "/");
    let mut pattern = String::with_capacity(path.len());
    for ch in path.chars() {
        match ch {
            '[' => pattern.push_str("[[]"),
            ']' => pattern.push_str("[]]"),
            '*' | '?' | '{' | '}' => {
                pattern.push('[');
                pattern.push(ch);
                pattern.push(']');
            }
            _ => pattern.push(ch),
        }
    }
    Some(pattern)
}

#[cfg(test)]
mod tests;
