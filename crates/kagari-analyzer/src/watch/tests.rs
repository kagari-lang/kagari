use super::*;
use std::{
    env, mem, process,
    time::{SystemTime, UNIX_EPOCH},
};

struct TestRoot(PathBuf);

impl TestRoot {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = env::temp_dir().join(format!("kagari-watch-{}-{nonce}-{label}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn take_request(messages: &mut Vec<Message>, method: &str) -> Request {
    let mut messages = mem::take(messages).into_iter();
    let Some(Message::Request(request)) = messages.next() else {
        panic!("expected a {method} request");
    };
    assert_eq!(request.method, method);
    assert!(messages.next().is_none());
    request
}

fn ack(request: &Request) -> Response {
    Response::new_ok(request.id.clone(), ())
}

fn assert_unregister(messages: &mut Vec<Message>, registration: &Request) -> Request {
    let unregister = take_request(messages, UnregisterCapability::METHOD);
    assert_eq!(
        unregister.params["unregisterations"],
        json!([{
            "id": registration.params["registrations"][0]["id"],
            "method": DidChangeWatchedFiles::METHOD,
        }])
    );
    unregister
}

#[test]
fn delayed_and_rejected_handoffs_do_not_retire_the_live_registration() {
    let TestRoot(root) = &TestRoot::new("handoff");
    let target = root.join("target");
    let directory = target.join("game/declarations");
    let mut watch = DeclarationWatch::new(1, true);
    let mut sent = Vec::new();
    watch.update_target(WatchTarget::probe(root, &directory), &mut sent);
    let first = take_request(&mut sent, RegisterCapability::METHOD);
    assert_eq!(
        first.params["registrations"][0]["registerOptions"]["watchers"],
        json!([{"globPattern":{"baseUri":source_uri(root.to_str().unwrap()).unwrap(),"pattern":"target"}}])
    );

    // Simulate the initial acknowledgement requesting a new discovery after the entire
    // tree appeared, with no notification guaranteed while registration was pending.
    fs::create_dir_all(&directory).unwrap();
    assert!(!watch.observes(&target));
    assert!(watch.acknowledge(ack(&first), &mut sent));
    assert!(sent.is_empty(), "acknowledgement must not re-probe disk");
    assert!(watch.observes(&target));
    watch.update_target(WatchTarget::probe(root, &directory), &mut sent);
    let second = take_request(&mut sent, RegisterCapability::METHOD);
    assert_ne!(first.id, second.id);
    let base = source_uri(root.to_str().unwrap()).unwrap();
    assert_eq!(
        second.params["registrations"][0]["registerOptions"]["watchers"],
        json!([
            {"globPattern":{"baseUri":base,"pattern":"target/game/declarations"}},
            {"globPattern":{"baseUri":base,"pattern":"target/game/declarations/**/*"}},
            {"globPattern":{"baseUri":base,"pattern":"target/game/std-profile.toml"}}
        ])
    );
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
    let retire = assert_unregister(&mut sent, &first);
    assert!(!watch.owns_response(&retire.id));
    assert!(!watch.observes(&target));
    assert!(watch.observes(&directory.join("api.kgr")));
    watch.reconcile(&mut sent);
    assert!(sent.is_empty());
}

#[test]
fn root_retirement_waits_for_its_own_registration_before_unregistering_it() {
    let TestRoot(root_a) = &TestRoot::new("root-a");
    let TestRoot(root_b) = &TestRoot::new("root-b");
    let ancestor_a = root_a.join("target");
    let directory_a = ancestor_a.join("declarations");
    let directory_b = root_b.join("declarations");
    let mut a = DeclarationWatch::new(11, true);
    let mut b = DeclarationWatch::new(12, false);
    let mut sent = Vec::new();

    a.update_target(WatchTarget::probe(root_a, &directory_a), &mut sent);
    let first_a = take_request(&mut sent, RegisterCapability::METHOD);
    b.update_target(WatchTarget::probe(root_b, &directory_b), &mut sent);
    let first_b = take_request(&mut sent, RegisterCapability::METHOD);
    assert_ne!(first_a.id, first_b.id);
    assert_ne!(
        first_a.params["registrations"][0]["id"],
        first_b.params["registrations"][0]["id"]
    );
    assert!(a.owns_response(&first_a.id));
    assert!(b.owns_response(&first_b.id));
    assert!(!a.owns_response(&first_b.id));
    assert!(!b.acknowledge(ack(&first_a), &mut sent));
    assert!(sent.is_empty());

    // A newer discovery can commit before an old client reply. The old reply starts
    // the already-committed handoff and still requests a fresh discovery.
    fs::create_dir_all(&directory_a).unwrap();
    let target_a = WatchTarget::probe(root_a, &directory_a);
    a.update_target(target_a.clone(), &mut sent);
    assert!(sent.is_empty());
    assert!(a.acknowledge(ack(&first_a), &mut sent));
    let pending_a = take_request(&mut sent, RegisterCapability::METHOD);
    a.retire(&mut sent);
    let unregister_a = assert_unregister(&mut sent, &first_a);
    assert!(!a.observes(&ancestor_a));
    assert!(a.has_pending_registration());
    assert!(a.owns_response(&pending_a.id));
    assert!(!a.owns_response(&unregister_a.id));
    assert!(b.acknowledge(ack(&first_b), &mut sent));
    assert!(b.observes(&directory_b.join("lib.kgr")));
    assert!(sent.is_empty());

    assert!(!a.acknowledge(ack(&pending_a), &mut sent));
    assert_unregister(&mut sent, &pending_a);
    assert!(!a.has_pending_registration());
    assert!(!a.owns_response(&pending_a.id));
    assert!(!a.acknowledge(ack(&pending_a), &mut sent));
    assert!(!a.observes(&directory_a));
    a.update_target(target_a, &mut sent);
    a.retire(&mut sent);
    assert!(sent.is_empty());
    assert!(b.observes(&directory_b));
}
