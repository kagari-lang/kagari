//! Dynamic LSP registration for the declaration tree selected by this workspace.
use crate::protocol::source_uri;
use lsp_server::{Message, Request, RequestId, Response};
use lsp_types::{
    Uri,
    notification::{DidChangeWatchedFiles, Notification},
    request::{RegisterCapability, Request as RequestMethod, UnregisterCapability},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(PartialEq, Eq)]
enum Scope {
    Ancestor(PathBuf),
    Tree,
}

struct Registration {
    id: RequestId,
    scope: Scope,
}

pub(crate) struct DeclarationWatch {
    base: PathBuf,
    base_uri: Uri,
    directory: PathBuf,
    relative: bool,
    sequence: u64,
    active: Option<Registration>,
    pending: Option<Registration>,
}

impl DeclarationWatch {
    pub(crate) fn new(root: &Path, directory: &Path, relative: bool) -> Option<Self> {
        // An external export keeps its own parent base, not a watch on ancestors of the workspace.
        let base = if directory.starts_with(root) {
            root
        } else {
            directory.parent()?
        };
        Some(Self {
            base: base.to_owned(),
            base_uri: source_uri(base.to_str()?)?,
            directory: directory.to_owned(),
            relative,
            sequence: 0,
            active: None,
            pending: None,
        })
    }

    fn desired(&self) -> Scope {
        // Registering the final tree before its ignored parents exist can leave it unscanned
        // in Zed even after a later registration. Probe only the literal parent chain.
        let mut path = self.base.clone();
        let relative = self
            .directory
            .strip_prefix(&path)
            .expect("watch path below base");
        for component in relative.components() {
            path.push(component);
            if path == self.directory {
                break;
            }
            if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                return Scope::Ancestor(path);
            }
        }
        Scope::Tree
    }

    pub(crate) fn observes(&self, path: &Path) -> bool {
        // Notifications carry no registration ID. Ignore superseded ancestor probes;
        // the next acknowledgement catches changes before its registration became active.
        self.active
            .as_ref()
            .is_some_and(|active| match &active.scope {
                Scope::Ancestor(ancestor) => self.pending.is_none() && path == ancestor,
                Scope::Tree => path.starts_with(&self.directory),
            })
    }

    fn next_id(&mut self) -> RequestId {
        self.sequence += 1;
        format!("kagari-declaration-watch-{}", self.sequence).into()
    }

    pub(crate) fn reconcile(&mut self, outgoing: &mut Vec<Message>) {
        if self.pending.is_some() {
            return;
        }
        let scope = self.desired();
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.scope == scope)
        {
            return;
        }
        let path = match &scope {
            Scope::Ancestor(path) => path,
            Scope::Tree => &self.directory,
        };
        let pattern_path = if self.relative {
            path.strip_prefix(&self.base)
                .expect("watch path below base")
        } else {
            path
        };
        let literal = literal_pattern(
            &pattern_path
                .to_str()
                .expect("UTF-8 declaration path")
                .replace('\\', "/"),
        );
        let mut patterns = vec![literal.clone()];
        if scope == Scope::Tree {
            patterns.push(format!("{literal}/**/*"));
        }
        let watchers: Vec<_> = patterns
            .into_iter()
            .map(|pattern| {
                let glob = if self.relative {
                    json!({"baseUri": self.base_uri, "pattern": pattern})
                } else {
                    json!(pattern)
                };
                json!({"globPattern": glob})
            })
            .collect();
        let id = self.next_id();
        outgoing.push(Request::new(id.clone(), RegisterCapability::METHOD.into(), json!({
            "registrations": [{"id": id, "method": DidChangeWatchedFiles::METHOD, "registerOptions": {"watchers": watchers}}]
        })).into());
        self.pending = Some(Registration { id, scope });
    }

    /// Returns true only when a newly acknowledged watch needs a declaration rescan.
    pub(crate) fn acknowledge(&mut self, response: Response, outgoing: &mut Vec<Message>) -> bool {
        if self
            .pending
            .as_ref()
            .is_none_or(|pending| pending.id != response.id)
        {
            // Retirement replies and late/duplicate responses cannot advance the frontier.
            if let Err(error) = response.response_result {
                eprintln!(
                    "kagari-analyzer: client request {} failed: {}",
                    response.id, error.message
                );
            }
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
                    "kagari-analyzer: could not register declaration watcher: {}",
                    error.message
                );
                return false;
            }
        }
        if let Some(old) = self.active.replace(next) {
            outgoing.push(Request::new(self.next_id(), UnregisterCapability::METHOD.into(), json!({
                "unregisterations": [{"id": old.id, "method": DidChangeWatchedFiles::METHOD}]
            })).into());
        }
        self.reconcile(outgoing);
        true
    }
}

fn literal_pattern(path: &str) -> String {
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
    pattern
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env, process,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn take_request(messages: &mut Vec<Message>, method: &str) -> Request {
        let [Message::Request(request)] = messages.as_slice() else {
            panic!("expected one request: {messages:?}")
        };
        assert_eq!(request.method, method);
        let request = request.clone();
        messages.clear();
        request
    }

    #[test]
    fn delayed_and_rejected_handoffs_do_not_retire_the_live_registration() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = env::temp_dir().join(format!("kagari-watch-{}-{nonce}", process::id()));
        fs::create_dir(&root).unwrap();
        let target = root.join("target");
        let directory = target.join("game/declarations");
        let mut watch = DeclarationWatch::new(&root, &directory, true).unwrap();
        let mut sent = Vec::new();
        watch.reconcile(&mut sent);
        let first = take_request(&mut sent, RegisterCapability::METHOD);
        let registration = &first.params["registrations"][0];
        assert_eq!(
            registration["registerOptions"]["watchers"],
            json!([{"globPattern":{"baseUri":source_uri(root.to_str().unwrap()).unwrap(),"pattern":"target"}}])
        );

        // The entire export parent chain appears while the initial request is in flight.
        fs::create_dir_all(directory.parent().unwrap()).unwrap();
        watch.reconcile(&mut sent);
        assert!(sent.is_empty());
        let ack = |request: &Request| Response::new_ok(request.id.clone(), ());
        assert!(watch.acknowledge(ack(&first), &mut sent));
        let second = take_request(&mut sent, RegisterCapability::METHOD);
        assert_ne!(first.id, second.id);
        assert!(!watch.observes(&target));
        assert!(!watch.acknowledge(ack(&first), &mut sent));
        assert!(!watch.acknowledge(
            Response::new_err(second.id.clone(), -32603, "rejected".into()),
            &mut sent
        ));
        assert!(sent.is_empty());
        assert!(watch.observes(&target));
        assert!(!watch.observes(&directory));
        assert!(!watch.observes(&target.join("other")));

        watch.reconcile(&mut sent);
        let retry = take_request(&mut sent, RegisterCapability::METHOD);
        assert_ne!(second.id, retry.id);
        assert!(!watch.acknowledge(ack(&second), &mut sent));
        assert!(watch.acknowledge(ack(&retry), &mut sent));
        let retire = take_request(&mut sent, UnregisterCapability::METHOD);
        assert_eq!(
            retire.params["unregisterations"][0]["id"],
            registration["id"]
        );
        assert!(!watch.acknowledge(ack(&retire), &mut sent));
        assert!(!watch.observes(&target));
        assert!(watch.observes(&directory.join("api.kgr")));
        watch.reconcile(&mut sent);
        assert!(sent.is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
