use super::*;

fn scope(client: &mut Client) -> (Value, Value) {
    let stack = client.ok("stackTrace", json!({"threadId":1}));
    let frame = stack["stackFrames"][0]["id"].clone();
    let scopes = client.ok("scopes", json!({"frameId":frame}));
    (frame, scopes["scopes"][0].clone())
}

fn locals(client: &mut Client) -> (Value, Value, Value) {
    let (frame, scope) = scope(client);
    let reference = scope["variablesReference"].clone();
    let vars = client.ok("variables", json!({"variablesReference":reference}));
    (frame, reference, vars["variables"].clone())
}

#[test]
fn large_scope_advertises_total_and_requires_explicit_pages() {
    let actor = Arc::<Fake>::default();
    actor.large_scope.store(true, Ordering::SeqCst);
    let mut client = Client::attach(&actor);
    actor.stop(StopReason::Pause);
    client.event("stopped");
    let (_, scope) = scope(&mut client);
    assert_eq!(scope["namedVariables"], MAX_PAGE + 1);
    let id = &scope["variablesReference"];
    client.reject("variables", json!({"variablesReference":id}));
    client.reject("variables", json!({"variablesReference":id,"count":0}));
    let first = client.ok(
        "variables",
        json!({"variablesReference":id,"count":MAX_PAGE}),
    );
    assert_eq!(first["variables"].as_array().unwrap().len(), MAX_PAGE);
    let last = client.ok(
        "variables",
        json!({"variablesReference":id,"start":MAX_PAGE}),
    );
    assert_eq!(last["variables"][0]["name"], format!("x{MAX_PAGE}"));
    assert!(!actor.released.load(Ordering::SeqCst));
    client.disconnect();
}

#[test]
fn handle_pressure_releases_both_tables_without_resuming() {
    let actor = Arc::<Fake>::default();
    let mut client = Client::attach(&actor);
    actor.stop(StopReason::Pause);
    let stop = client.event("stopped");
    for runtime_budget in [false, true] {
        let (frame, scope, vars) = locals(&mut client);
        let array = &vars[2]["variablesReference"];
        assert_eq!(vars[2]["indexedVariables"], ARRAY_LEN);
        client.reject("variables", json!({"variablesReference":array}));
        let page =
            |start: usize| json!({"variablesReference":array,"start":start,"count":MAX_PAGE});
        let start = MAX_HANDLES - MAX_PAGE;
        if runtime_budget {
            actor.budget.store(true, Ordering::SeqCst);
        } else {
            for at in (0..start).step_by(MAX_PAGE) {
                let response = client.ok("variables", page(at));
                assert_eq!(response["variables"][0]["name"], format!("[{at}]"));
            }
        }
        client.send("variables", page(start));
        let error = client.read();
        assert_eq!(error["success"], false);
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("refetch stackTrace")
        );
        assert!(actor.released.swap(false, Ordering::SeqCst));
        assert!(actor.stopped.load(Ordering::SeqCst));
        let (fresh_frame, fresh_scope, fresh) = locals(&mut client);
        assert_ne!(frame, fresh_frame);
        assert_ne!(scope, fresh_scope);
        client.reject("scopes", json!({"frameId":frame}));
        client.reject("variables", json!({"variablesReference":scope}));
        client.reject("variables", page(start));
        let mut retry = page(start);
        retry["variablesReference"] = fresh[2]["variablesReference"].clone();
        retry["stopId"] = stop["stopId"].clone();
        let result = client.ok("variables", retry);
        assert_eq!(result["variables"][0]["name"], format!("[{start}]"));
    }
    client.ok("continue", json!({"threadId":1,"stopId":stop["stopId"]}));
    client.event("continued");
    assert_eq!(*actor.motions.lock().unwrap(), [Motion::Continue]);
    client.disconnect();
}

#[test]
fn nested_reference_edits_report_committed_values_and_expire_aliases() {
    let actor = Arc::<Fake>::default();
    let mut client = Client::attach(&actor);
    actor.stop(StopReason::Pause);
    client.event("stopped");
    let (_, _, vars) = locals(&mut client);
    let empty = &vars[4];
    assert_eq!(empty["variablesReference"], 0);
    assert!(empty["valueReference"].as_i64().unwrap() > 0);
    client.reject(
        "variables",
        json!({"variablesReference":empty["valueReference"]}),
    );
    let target = |client: &mut Client, rows: &Value| {
        let holder = &rows[3]["variablesReference"];
        let fields = client.ok("variables", json!({"variablesReference":holder}));
        assert_eq!(fields["variables"][0]["name"], "items");
        json!({"variablesReference":holder,"name":"items","value":"not the stored value",
            "valueReference":rows[4]["valueReference"]})
    };
    let edit = target(&mut client, &vars);
    let result = client.ok("setVariable", edit);
    assert_eq!(result["value"], "[0]");
    assert_eq!(result["variablesReference"], 0);
    assert_ne!(result["valueReference"], empty["valueReference"]);
    client.reject(
        "variables",
        json!({"variablesReference":vars[3]["variablesReference"]}),
    );
    let (_, _, fresh) = locals(&mut client);
    let mut edit = target(&mut client, &fresh);
    edit["valueReference"] = empty["valueReference"].clone();
    client.reject("setVariable", edit.clone());
    edit["valueReference"] = fresh[2]["valueReference"].clone();
    let result = client.ok("setVariable", edit);
    assert_eq!(result["value"], format!("[{ARRAY_LEN}]"));
    assert_eq!(result["indexedVariables"], ARRAY_LEN);
    let child = &result["variablesReference"];
    assert_ne!(child, &fresh[2]["variablesReference"]);
    let page = client.ok(
        "variables",
        json!({"variablesReference":child,"start":199,"count":1}),
    );
    assert_eq!(page["variables"][0]["name"], "[199]");
    assert_eq!(*actor.edits.lock().unwrap(), ["empty", "a"]);
    client.disconnect();
}
