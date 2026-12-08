// The fixture also serves the library's wire-level tests.
#[allow(dead_code)]
#[path = "../src/test_tls.rs"]
mod test_tls;

use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use test_tls::{SlowServer, TLS_NAME, TestIdentity};

struct CliFixture(PathBuf);

impl CliFixture {
    fn new(server: &SlowServer, identity: TestIdentity) -> Self {
        let root = std::env::temp_dir().join(format!("harklight-cli-fixture-{}", Uuid::new_v4()));
        let enrollment = root.join("identity");
        fs::create_dir_all(&enrollment).unwrap();
        let ca = server.ca_pem.as_bytes();
        fs::write(root.join("ca.pem"), ca).unwrap();
        fs::write(enrollment.join("identity.pem"), identity.certificate).unwrap();
        fs::write(enrollment.join("identity.key"), identity.key).unwrap();
        fs::write(
            enrollment.join("enrollment.json"),
            r#"{"device_id":"fixture"}"#,
        )
        .unwrap();
        fs::write(
            enrollment.join("server.json"),
            json!({
                "address":"127.0.0.1",
                "name":TLS_NAME,
                "port":1,
                "device_port":server.port,
                "ca_sha256":hex::encode(Sha256::digest(ca)),
            })
            .to_string(),
        )
        .unwrap();
        Self(root)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_harklight-agent"));
        command
            .env("HOME", &self.0)
            .env_remove("CODEX_HOME")
            .env_remove("HARKLIGHT_DEVICE_PORT")
            .arg("--identity-dir")
            .arg(self.0.join("identity"))
            .arg("--ca-file")
            .arg(self.0.join("ca.pem"))
            .arg("--state-dir")
            .arg(self.0.join("state"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
}

impl Drop for CliFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn binary_uses_the_device_listener_for_the_historical_message_selector() {
    let (server, identity) = SlowServer::mutual_tls(
        r#"{"rev":12,"revision":{"request_revision":2,"message":{"title":"Old","created_at":10},"files":[]}}"#,
    );
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&["message-get", "--item-id", "opaque/item", "--revision", "2"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["revision"]["request_revision"], 2);
    assert_eq!(
        server.request_line().trim_end(),
        "GET /v2/agent/messages/opaque%2Fitem/revisions/2 HTTP/1.1"
    );
}

fn account_search_response(body: Value) -> test_tls::FixtureResponse {
    test_tls::FixtureResponse {
        headers: &[("Harklight-Account-Search", "1")],
        ..test_tls::FixtureResponse::json(body)
    }
}

#[test]
fn binary_searches_the_account_on_the_device_listener() {
    let session = Uuid::new_v4().to_string();
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![account_search_response(
        json!({"rev":3,"items":[],"next_page":"opaque-page"}),
    )]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&[
        "search",
        "--session",
        &session,
        "--sender",
        "app:second",
        "--message-id",
        "legacy-id",
        "--state",
        "retracted",
    ]);

    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["next_page"], "opaque-page");

    let line = server.request_line();
    assert!(line.starts_with("GET /v2/search?"), "{line}");
    for filter in [
        format!("session={session}"),
        "sender=app%3Asecond".into(),
        "message_id=legacy-id".into(),
        "state=retracted".into(),
    ] {
        assert!(line.contains(&filter), "{line}");
    }
}

#[test]
fn sender_qualified_message_get_uses_account_search_and_reads_the_item() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        account_search_response(json!({
            "rev":4,
            "items":[{"item_id":"i23","rev":4,"sender":"app:second",
                      "message":{"message_id":"reference"}}]
        })),
        FixtureResponse::json(json!({"rev":4,"item":{"item_id":"i23"}})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&[
        "message-get",
        "--sender-id",
        "app:second",
        "--message-id",
        "reference",
    ]);

    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["view"], "account");
    assert_eq!(result["item"]["item_id"], "i23");
    let requests = server.requests();
    assert_eq!(
        requests[0].line.trim_end(),
        "GET /v2/search?sender=app%3Asecond&message_id=reference HTTP/1.1"
    );
    assert_eq!(requests[1].line.trim_end(), "GET /v2/items/i23 HTTP/1.1");
}

#[test]
fn binary_marks_foreign_message_get_as_an_account_view() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        FixtureResponse {
            status: "404 Not Found",
            ..FixtureResponse::json(json!({
                "error":"not_found", "retryable":false, "request_id":"fixture-404"
            }))
        },
        FixtureResponse::json(json!({
            "rev":4,
            "item":{
                "item_id":"i23", "rev":4, "sender":"app:second",
                "request_revision":1, "message":{"title":"Other sender"},
                "seen":false, "files":[], "terminal":null
            }
        })),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&["message-get", "--item-id", "i23"]);

    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["view"], "account");
    assert_eq!(result["item"]["item_id"], "i23");
    let requests = server.requests();
    assert_eq!(
        requests[0].line.trim_end(),
        "GET /v2/agent/messages/i23 HTTP/1.1"
    );
    assert_eq!(requests[1].line.trim_end(), "GET /v2/items/i23 HTTP/1.1");
}

#[test]
fn binary_refuses_to_retract_an_id_with_matches_across_pages() {
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        account_search_response(json!({
            "rev":4, "next_page":"another",
            "items":[{"item_id":"i4", "rev":4, "message":{"message_id":"shared"}}]
        })),
        account_search_response(json!({
            "rev":4,
            "items":[{"item_id":"i2", "rev":2, "message":{"message_id":"shared"}}]
        })),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&["retract", "--message-id", "shared"]);

    assert_eq!(output.status.code(), Some(2));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["error"], "ambiguous_message_id");
    assert!(String::from_utf8_lossy(&output.stderr).contains("matches multiple items"));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0]
            .line
            .starts_with("GET /v2/search?message_id=shared ")
    );
    assert!(
        requests[1]
            .line
            .starts_with("GET /v2/search?message_id=shared&page=another ")
    );
}

#[test]
fn account_search_refuses_old_servers_instead_of_accepting_ignored_filters() {
    use test_tls::FixtureResponse;

    for command in [
        &["search", "--message-id", "legacy"][..],
        &["message-get", "--message-id", "legacy"][..],
        &["message-entries", "--message-id", "legacy"][..],
        &["retract", "--message-id", "legacy"][..],
        &[
            "search",
            "--session",
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        ][..],
    ] {
        let response = if command[1] == "--session" {
            FixtureResponse::json(json!({"rev":3,"items":[]}))
        } else {
            FixtureResponse {
                status: "404 Not Found",
                ..FixtureResponse::json(json!({
                    "error":"not_found", "retryable":false, "request_id":"old-server"
                }))
            }
        };
        let (server, identity) = SlowServer::mutual_tls_sequence(vec![response]);
        let fixture = CliFixture::new(&server, identity);
        let output = fixture.run(command);
        assert_eq!(output.status.code(), Some(5), "{output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["error"], "unsupported");
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn retract_lookup_reports_read_failures_without_sending_a_write() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![FixtureResponse {
        status: "503 Service Unavailable",
        ..account_search_response(json!({
            "error":"retry_later", "retryable":true, "request_id":"lookup-busy"
        }))
    }]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&["retract", "--message-id", "legacy"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["kind"], "read_failed");
    assert_eq!(result["error"], "retry_later");
    assert_eq!(result["status"], 503);
    assert_eq!(result["request_id"], "lookup-busy");
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn granted_agent_reads_fall_back_on_a_forbidden_own_view() {
    use test_tls::FixtureResponse;

    for (command, suffix, body) in [
        ("message-get", "", json!({"rev":4,"item":{"item_id":"i23"}})),
        (
            "message-entries",
            "/entries",
            json!({"rev":4,"entries":[],"older":false}),
        ),
    ] {
        let (server, identity) = SlowServer::mutual_tls_sequence(vec![
            FixtureResponse {
                status: "403 Forbidden",
                ..FixtureResponse::json(json!({
                    "error":"forbidden", "retryable":false, "request_id":"granted"
                }))
            },
            FixtureResponse::json(body),
        ]);
        let fixture = CliFixture::new(&server, identity);
        let output = fixture.run(&[command, "--item-id", "i23"]);
        assert!(output.status.success(), "{output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["view"], "account");
        assert_eq!(
            server.requests()[1].line.trim_end(),
            format!("GET /v2/items/i23{suffix} HTTP/1.1")
        );
    }
}

#[test]
fn feed_refuses_missing_or_conflicting_scope_before_io() {
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let session = Uuid::new_v4().to_string();
    for command in [
        &["read"][..],
        &["listen"][..],
        &["listen", "--next"][..],
        &["listen", "--follow"][..],
    ] {
        for start in [&[][..], &["--snapshot"][..], &["--after", "5"][..]] {
            for scope in [&[][..], &["--all-sessions", "--session", &session][..]] {
                let output = Command::new(env!("CARGO_BIN_EXE_harklight-agent"))
                    .arg("--identity-dir")
                    .arg(root.join("identity"))
                    .arg("--ca-file")
                    .arg(root.join("ca.pem"))
                    .arg("--state-dir")
                    .arg(root.join("state"))
                    .args(command)
                    .args(start)
                    .args(scope)
                    .output()
                    .unwrap();
                assert_eq!(output.status.code(), Some(2), "{output:?}");
                assert!(output.stdout.is_empty(), "{output:?}");
                assert_eq!(
                    String::from_utf8(output.stderr).unwrap().trim_end(),
                    "Choose exactly one of --session UUID or --all-sessions. --all-sessions takes every session's waiting work."
                );
                assert!(!root.exists());
            }
        }
    }
}

#[test]
fn shared_identity_reads_pending_replies_separately_by_session() {
    use harklight_agent::journal::JournalStore;
    use test_tls::FixtureResponse;

    let one = Uuid::new_v4().to_string();
    let two = Uuid::new_v4().to_string();
    let responses = [(&one, "reply-one"), (&two, "reply-two")]
        .into_iter()
        .flat_map(|(session, entry)| {
            [
                FixtureResponse::json(json!({"rev":10,"next_page":entry})),
                FixtureResponse::json(json!({"rev":10,"changes":[{
                    "kind":"entry","rev":7,"data":{
                        "entry_id":entry,"item_id":"item","rev":7,
                        "session":session,"author":"person","kind":"reply"
                    }
                }]})),
                FixtureResponse::json(json!({"rev":10,"changes":[],"more":false})),
            ]
        })
        .collect();
    let (server, identity) = SlowServer::mutual_tls_sequence(responses);
    let fixture = CliFixture::new(&server, identity);
    let journal = JournalStore::open(&fixture.0.join("state"), "fixture", Uuid::nil()).unwrap();
    for (session, entry, other) in [(&one, "reply-one", &two), (&two, "reply-two", &one)] {
        let output = fixture.run(&["read", "--session", session]);
        assert!(output.status.success(), "{output:?}");
        let entries: Vec<Value> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|row| row["kind"] == "entry")
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["data"]["entry_id"], entry);
        assert_eq!(journal.v2_feed_cursor(session).unwrap(), Some(10));
        if session == &one {
            assert_eq!(journal.v2_feed_cursor(other).unwrap(), None);
        }
    }
    assert_eq!(journal.v2_feed_cursor("").unwrap(), None);
    for (requests, session) in server.requests().chunks(3).zip([one, two]) {
        for request in requests {
            assert!(request.line.contains(&format!("session={session}")));
        }
    }
}

#[test]
fn binary_session_read_emits_an_empty_caught_up_boundary_from_caller_cursor() {
    let (server, identity) = SlowServer::mutual_tls(r#"{"rev":12,"changes":[],"more":false}"#);
    let fixture = CliFixture::new(&server, identity);
    let session = Uuid::new_v4();
    let output = fixture.run(&["read", "--session", &session.to_string(), "--after", "5"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result, json!({"kind":"caught_up","rev":12}));
    assert_eq!(
        server.request_line().trim_end(),
        format!("GET /v2/agent/changes?after=5&session={session} HTTP/1.1")
    );
}

#[test]
fn ack2_opt_in_covers_the_baseline_json_and_sse_delivery_requests() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        FixtureResponse::json(json!({"rev":5,"next_page":"attempt"})),
        FixtureResponse::json(json!({"rev":5,"changes":[]})),
        FixtureResponse::json(json!({"rev":5,"changes":[],"more":false})),
        FixtureResponse {
            status: "200 OK",
            headers: &[
                ("Content-Type", "text/event-stream"),
                ("Harklight-Ack2", "true"),
            ],
            body: concat!(
                "id: 6\nevent: entry\n",
                r#"data: {"item_id":"item","entry_id":"new","rev":6}"#,
                "\n\n",
            )
            .into(),
            truncate: false,
        },
        FixtureResponse::json(json!({"rev":6,"messages":[]})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&["listen", "--next", "--all-sessions", "--ack2"]);
    assert!(output.status.success(), "{output:?}");
    let rows: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.last().unwrap()["data"]["entry_id"], "new");
    assert!(fixture.run(&["messages"]).status.success());
    let requests = server.requests();
    for request in &requests[..4] {
        assert!(
            request
                .headers
                .contains(&("harklight-ack2".into(), "true".into()))
        );
    }
    assert!(
        !requests[4]
            .headers
            .iter()
            .any(|(name, _)| name == "harklight-ack2")
    );
}

#[test]
fn binary_progress_preserves_attachments_by_omitting_file_ids_under_if_match() {
    use test_tls::FixtureResponse;

    let session = Uuid::new_v4().to_string();
    let operation = Uuid::new_v4().to_string();
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        FixtureResponse::json(json!({"rev":8,"message":{
            "item_id":"item/opaque","revision":3,"rev":7,"session":session,"sender":"app:fixture",
            "seen":false,"recipient_reach":"none","files":[{"file_id":"read-only-id","name":"a","size":1,"sha256":"a".repeat(64)}],
            "message":{"title":"Progress","created_at":10,"message_type":"fyi",
                "progress":{"percent":10,"segments":[{"stage":"Build","width":10}]}}
        }})),
        FixtureResponse::json(
            json!({"rev":9,"message":{"item_id":"item/opaque","revision":4,"sender":"app:fixture","rev":9,"message":{},"seen":false,"files":[]}}),
        ),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&[
        "progress",
        "--session",
        &session,
        "--request",
        "item/opaque",
        "--percent",
        "20",
        "--stage",
        "Verify",
        "--op-id",
        &operation,
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty(), "{output:?}");
    let requests = server.requests();
    assert_eq!(
        requests[0].line.trim_end(),
        "GET /v2/agent/messages/item%2Fopaque HTTP/1.1"
    );
    assert_eq!(
        requests[1].line.trim_end(),
        "PUT /v2/agent/messages/item%2Fopaque HTTP/1.1"
    );
    assert!(
        requests[1]
            .headers
            .contains(&("if-match".into(), "3".into()))
    );
    assert!(
        requests[1]
            .headers
            .contains(&("idempotency-key".into(), operation))
    );
    let body: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert!(body.get("file_ids").is_none());
    assert_eq!(body["message"]["progress"]["percent"], 20);
}

#[test]
fn binary_requires_an_explicit_device_port_when_only_the_enrollment_port_is_saved() {
    let (server, identity) = SlowServer::mutual_tls(r#"{"rev":0,"messages":[]}"#);
    let fixture = CliFixture::new(&server, identity);
    let path = fixture.0.join("identity/server.json");
    let mut server_config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    server_config.as_object_mut().unwrap().remove("device_port");
    fs::write(path, server_config.to_string()).unwrap();

    let missing_port = fixture.run(&["messages"]);
    assert_eq!(missing_port.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing_port.stderr).contains("provide --device-port"));

    let output = fixture
        .command()
        .env("HARKLIGHT_DEVICE_PORT", server.port.to_string())
        .arg("messages")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        server.request_line().trim_end(),
        "GET /v2/agent/messages HTTP/1.1"
    );
}

#[test]
fn general_progress_revision_does_not_prevent_journal_reopen() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![FixtureResponse::json(json!({
        "rev":2,"message":{"item_id":"item","revision":2,"rev":2,"sender":"app:test","seen":false,
         "files":[],"message":{"title":"Progress","created_at":10,"message_type":"fyi","progress":{}}}
    }))]);
    let fixture = CliFixture::new(&server, identity);
    let draft = fixture.0.join("revision.json");
    fs::write(
        &draft,
        r#"{"title":"Progress","created_at":10,"message_type":"fyi","progress":{}}"#,
    )
    .unwrap();
    let first = fixture.run(&[
        "revise",
        "--item-id",
        "item",
        "--base-revision",
        "1",
        "--message-json",
        draft.to_str().unwrap(),
    ]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = fixture.run(&["journal-id"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn wrong_port_http_error_keeps_a_staged_upload_retryable() {
    use harklight_agent::journal::{JournalStore, OperationState};
    use test_tls::FixtureResponse;

    let bytes = b"synthetic attachment";
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        FixtureResponse::json(json!({"limits":{"upload_cap_bytes_per_file":"none"}})),
        wrong_port_response(),
        FixtureResponse::json(json!({
            "file_id":"uploaded","name":"fixture.txt","size":bytes.len(),
            "sha256":hex::encode(Sha256::digest(bytes)),
        })),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let file = fixture.0.join("fixture.txt");
    fs::write(&file, bytes).unwrap();
    let key = Uuid::new_v4();
    let operation = key.to_string();
    let output = fixture.run(&[
        "file-upload",
        "--file",
        file.to_str().unwrap(),
        "--op-id",
        &operation,
    ]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["kind"], "outcome_unknown");
    assert_eq!(result["status"], 400);
    assert_eq!(result["op_id"], operation);
    assert!(String::from_utf8_lossy(&output.stderr).contains("address or device port"));

    let journal = JournalStore::open(&fixture.0.join("state"), "fixture", Uuid::nil()).unwrap();
    let saved = journal.operation(key).unwrap().unwrap();
    assert_eq!(saved.state, OperationState::Unknown);
    let staged = saved.uploads[0].staged_path.as_ref().unwrap();
    assert_eq!(fs::read(staged).unwrap(), bytes);
    fs::remove_file(file).unwrap();

    let retry = fixture.run(&["retry", "--op-id", &operation]);
    assert!(retry.status.success(), "{retry:?}");
    assert_eq!(
        journal.operation(key).unwrap().unwrap().state,
        OperationState::Committed
    );
    assert!(!staged.exists());
    let requests = server.requests();
    assert_eq!(requests[0].line.trim_end(), "GET /v2/me HTTP/1.1");
    for request in &requests[1..] {
        assert_eq!(request.line.trim_end(), "POST /v2/files HTTP/1.1");
        assert!(
            request
                .headers
                .contains(&("idempotency-key".into(), operation.clone()))
        );
        assert_eq!(request.body, bytes);
    }
}

#[test]
fn wrong_port_http_error_is_a_read_failure_in_json_and_sse() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        wrong_port_response(),
        wrong_port_response(),
        FixtureResponse::json(json!({"rev":5,"changes":[],"more":false})),
        wrong_port_response(),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let session = Uuid::new_v4().to_string();
    for args in [
        &["messages"][..],
        &["read", "--all-sessions", "--after", "5"][..],
        &["listen", "--next", "--session", &session, "--after", "5"][..],
    ] {
        let output = fixture.run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("address or device port"));
        assert!(!String::from_utf8_lossy(&output.stdout).contains("refused"));
    }
    assert!(
        server.requests()[3]
            .headers
            .contains(&("accept".into(), "text/event-stream".into()))
    );
}

fn wrong_port_response() -> test_tls::FixtureResponse {
    test_tls::FixtureResponse {
        status: "400 Bad Request",
        headers: &[("Content-Type", "text/plain")],
        body: "Bad Request".into(),
        truncate: false,
    }
}

#[test]
fn malformed_or_mismatched_write_responses_keep_the_saved_operation() {
    use harklight_agent::journal::{JournalStore, OperationState};
    use test_tls::FixtureResponse;

    let reply = [
        "reply",
        "--item-id",
        "item",
        "--body",
        "Expected",
        "--in-reply-to",
        "original",
    ];
    let wrong_reply = |field: &str, value: &str| {
        let mut entry = json!({
            "entry_id":"new","item_id":"item","rev":4,"position":1,"request_revision":1,
            "author":"origin","kind":"reply","text":"Expected","in_reply_to":"original",
        });
        entry[field] = value.into();
        json!({"rev":4,"entry":entry})
    };
    let cases: &[(&[&str], Value)] = &[
        (
            &[
                "file-use",
                "--item-id",
                "item",
                "--entry-id",
                "entry",
                "--file-id",
                "file",
                "--used",
            ],
            json!({"rev":4}),
        ),
        (
            &[
                "advisory-ack",
                "--item-id",
                "item",
                "--advisory-id",
                "pending",
            ],
            json!({"rev":4}),
        ),
        (&reply, wrong_reply("author", "person")),
        (&reply, wrong_reply("text", "Different")),
        (&reply, wrong_reply("in_reply_to", "wrong")),
        (
            &["show", "--item-id", "item", "--device-id", "wanted"],
            json!({"show_id":"show","device_id":"different","device_name":"Example","state":"held"}),
        ),
    ];
    for (command, response) in cases {
        let (server, identity) = SlowServer::mutual_tls_sequence(vec![FixtureResponse {
            status: "200 OK",
            headers: &[("Request-Id", "uncorrelated-response")],
            body: response.to_string(),
            truncate: false,
        }]);
        let fixture = CliFixture::new(&server, identity);
        let op_id = Uuid::new_v4().to_string();
        let mut args = command.to_vec();
        args.extend(["--op-id", &op_id]);
        let output = fixture.run(&args);
        assert_eq!(output.status.code(), Some(7), "{args:?}: {output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["kind"], "outcome_unknown");
        assert_eq!(result["op_id"], op_id);
        assert_eq!(result["request_id"], "uncorrelated-response");
        let journal = JournalStore::open(&fixture.0.join("state"), "fixture", Uuid::nil()).unwrap();
        let saved = journal
            .operation(Uuid::parse_str(&op_id).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(saved.state, OperationState::Unknown);
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn single_shot_internal_feed_errors_keep_their_exit_codes_and_cursor() {
    use harklight_agent::journal::JournalStore;
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        internal_error_response(),
        FixtureResponse::json(json!({"rev":10,"changes":[],"more":false})),
        FixtureResponse {
            status: "200 OK",
            headers: &[
                ("Content-Type", "text/event-stream"),
                ("Request-Id", "stream-fault"),
            ],
            body: concat!("event: closing\ndata: {\"reason\":\"internal_error\"}\n\n").into(),
            truncate: false,
        },
        FixtureResponse::json(json!({"rev":13,"changes":[],"more":false})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let journal = JournalStore::open(&fixture.0.join("state"), "fixture", Uuid::nil()).unwrap();
    journal.record_v2_feed("", None, 10, &[], false).unwrap();

    let batch = fixture.run(&["read", "--all-sessions"]);
    assert_eq!(batch.status.code(), Some(1), "{batch:?}");
    assert!(batch.stdout.is_empty());
    let diagnostic = String::from_utf8(batch.stderr).unwrap();
    for detail in ["read", "internal_error", "boundary-fault"] {
        assert!(diagnostic.contains(detail), "{diagnostic}");
    }
    assert_eq!(journal.v2_feed_cursor("").unwrap(), Some(10));

    let stream = fixture.run(&["listen", "--next", "--all-sessions"]);
    assert_eq!(stream.status.code(), Some(1), "{stream:?}");
    let diagnostic = String::from_utf8(stream.stderr).unwrap();
    for detail in [
        "listen",
        "live updates paused",
        "internal_error",
        "stream-fault",
    ] {
        assert!(diagnostic.contains(detail), "{diagnostic}");
    }
    let output = String::from_utf8(stream.stdout).unwrap();
    let rows: Vec<Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows, [json!({"kind":"caught_up","rev":10})]);
    assert_eq!(journal.v2_feed_cursor("").unwrap(), Some(10));
    assert!(fixture.run(&["read", "--all-sessions"]).status.success());
    assert_eq!(journal.v2_feed_cursor("").unwrap(), Some(13));

    let requests = server.requests();
    assert!(requests[0].line.contains("after=10"));
    assert!(requests[1].line.contains("after=10"));
    assert!(
        requests[2]
            .headers
            .contains(&("last-event-id".into(), "10".into()))
    );
    assert!(requests[3].line.contains("after=10"));
}

#[test]
fn follow_retries_bad_responses_from_its_last_good_position() {
    use harklight_agent::journal::JournalStore;
    use test_tls::FixtureResponse;

    let batch = || FixtureResponse::json(json!({"rev":10,"changes":[],"more":false}));
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        FixtureResponse {
            status: "400 Bad Request",
            headers: &[("Content-Type", "text/plain")],
            body: "Bad Request".into(),
            truncate: false,
        },
        internal_error_response(),
        FixtureResponse {
            headers: &[("Request-Id", "another-fault")],
            ..internal_error_response()
        },
        batch(),
        FixtureResponse {
            status: "200 OK",
            headers: &[("Content-Type", "text/event-stream")],
            body: concat!(
                "id: 12\nevent: entry\ndata: {\"entry_id\":\"one\",\"item_id\":\"item\",\"rev\":12}\n\n",
                "id: 99\nevent: entry\ndata: {\"unexpected\":true}\n\n",
            ).into(),
            truncate: false,
        },
        FixtureResponse {
            status: "401 Unauthorized",
            headers: &[],
            body: r#"{"error":"unauthorized","retryable":false,"request_id":"stop"}"#.into(),
            truncate: false,
        },
    ]);
    let fixture = CliFixture::new(&server, identity);
    let journal = JournalStore::open(&fixture.0.join("state"), "fixture", Uuid::nil()).unwrap();
    journal.record_v2_feed("", None, 10, &[], false).unwrap();

    let result = fixture.run(&["listen", "--follow", "--all-sessions"]);
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let diagnostic = String::from_utf8(result.stderr).unwrap();
    for detail in [
        "HTTP 400",
        "internal_error",
        "boundary-fault",
        "live updates resumed",
        "unauthorized",
    ] {
        assert_eq!(diagnostic.matches(detail).count(), 1, "{diagnostic}");
    }
    assert!(!diagnostic.contains("another-fault"), "{diagnostic}");
    let rows: Vec<Value> = String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["data"]["entry_id"], "one");
    assert_eq!(journal.v2_feed_cursor("").unwrap(), Some(12));

    let requests = server.requests();
    assert!(
        requests[..4]
            .iter()
            .all(|request| request.line.contains("after=10"))
    );
    assert!(
        requests[4]
            .headers
            .contains(&("last-event-id".into(), "10".into()))
    );
    assert!(requests[5].line.contains("after=12"));
}

#[test]
fn follow_prints_all_delivered_revisions_in_batch_and_stream() {
    use harklight_agent::journal::JournalStore;
    use test_tls::FixtureResponse;

    let first = json!({
        "entry_id":"one","item_id":"item","kind":"reply","text":"hello","rev":11,
        "delivery":{"delivered":false,"acted":false},
    });
    let mut delivered = first.clone();
    delivered["rev"] = 12.into();
    delivered["delivery"]["delivered"] = true.into();
    let mut acted = delivered.clone();
    acted["rev"] = 13.into();
    acted["delivery"]["acted"] = true.into();
    for stream_receipt in [false, true] {
        let mut batch = vec![json!({"rev":11,"kind":"entry","data":first})];
        if !stream_receipt {
            batch.push(json!({"rev":12,"kind":"entry","data":delivered}));
        }
        let batch_rev = if stream_receipt { 11 } else { 12 };
        let stream = if stream_receipt {
            format!("id: 12\nevent: entry\ndata: {delivered}\n\n")
        } else {
            String::new()
        };
        let (server, identity) = SlowServer::mutual_tls_sequence(vec![
            FixtureResponse::json(json!({"rev":batch_rev,"changes":batch,"more":false})),
            FixtureResponse {
                status: "200 OK",
                headers: &[("Content-Type", "text/event-stream")],
                body: format!(
                    "{stream}id: 13\nevent: entry\ndata: {acted}\n\n\
                     event: closing\ndata: {{\"reason\":\"revoked\"}}\n\n"
                ),
                truncate: false,
            },
        ]);
        let fixture = CliFixture::new(&server, identity);
        let journal = JournalStore::open(&fixture.0.join("state"), "fixture", Uuid::nil()).unwrap();
        journal.record_v2_feed("", None, 10, &[], false).unwrap();

        let result = fixture.run(&["listen", "--follow", "--all-sessions"]);
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        let rows: Vec<Value> = String::from_utf8(result.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|row: &Value| row["kind"] == "entry")
            .collect();
        assert_eq!(
            rows,
            [
                json!({"kind":"entry","rev":11,"data":first}),
                json!({"kind":"entry","rev":12,"data":delivered}),
                json!({"kind":"entry","rev":13,"data":acted}),
            ]
        );
        assert_eq!(journal.v2_feed_cursor("").unwrap(), Some(13));
        let requests = server.requests();
        assert!(
            requests[1]
                .headers
                .contains(&("last-event-id".into(), batch_rev.to_string()))
        );
    }
}

#[test]
fn follow_reconnects_after_an_unrecognized_closing_reason() {
    use harklight_agent::journal::JournalStore;
    use test_tls::FixtureResponse;

    let batch = || FixtureResponse::json(json!({"rev":10,"changes":[],"more":false}));
    let stream = |body: &str| FixtureResponse {
        status: "200 OK",
        headers: &[("Content-Type", "text/event-stream")],
        body: body.into(),
        truncate: false,
    };
    for terminal in ["revoked", "account_paused"] {
        let (server, identity) = SlowServer::mutual_tls_sequence(vec![
            batch(),
            stream("event: closing\ndata: {\"reason\":\"upstream_maintenance\"}\n\n"),
            batch(),
            stream(&format!(
                "id: 11\nevent: entry\ndata: {{\"entry_id\":\"one\",\"rev\":11}}\n\n\
                 event: closing\ndata: {{\"reason\":\"{terminal}\"}}\n\n"
            )),
        ]);
        let fixture = CliFixture::new(&server, identity);
        let journal = JournalStore::open(&fixture.0.join("state"), "fixture", Uuid::nil()).unwrap();
        journal.record_v2_feed("", None, 10, &[], false).unwrap();

        let result = fixture.run(&["listen", "--follow", "--all-sessions"]);
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        let diagnostic = String::from_utf8(result.stderr).unwrap();
        for detail in ["upstream_maintenance", "live updates resumed", terminal] {
            assert_eq!(diagnostic.matches(detail).count(), 1, "{diagnostic}");
        }
        assert_eq!(journal.v2_feed_cursor("").unwrap(), Some(11));
        let requests = server.requests();
        assert_eq!(requests.len(), 4);
        for request in requests.iter().step_by(2) {
            assert!(request.line.contains("after=10"), "{}", request.line);
        }
        for request in requests.iter().skip(1).step_by(2) {
            assert!(
                request
                    .headers
                    .contains(&("last-event-id".into(), "10".into()))
            );
        }
    }
}

#[test]
fn follow_stops_on_definite_api_refusals() {
    use test_tls::FixtureResponse;

    for (status, token) in [
        ("401 Unauthorized", "unauthorized"),
        ("403 Forbidden", "forbidden"),
        ("403 Forbidden", "account_paused"),
        ("404 Not Found", "not_found"),
    ] {
        let (server, identity) = SlowServer::mutual_tls_sequence(vec![FixtureResponse {
            status,
            headers: &[],
            body: json!({"error":token,"retryable":false,"request_id":"refusal"}).to_string(),
            truncate: false,
        }]);
        let fixture = CliFixture::new(&server, identity);
        let session = Uuid::new_v4().to_string();
        let result = fixture.run(&["listen", "--follow", "--session", &session, "--after", "10"]);
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains(token));
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn internal_write_error_preserves_operation_for_explicit_retry() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        internal_error_response(),
        FixtureResponse::json(json!({"rev":14})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let key = Uuid::new_v4().to_string();
    let session = Uuid::new_v4().to_string();
    let failed = fixture.run(&["session", "end", "--session", &session, "--op-id", &key]);
    assert_eq!(failed.status.code(), Some(7), "{failed:?}");
    let retry = fixture.run(&["retry", "--op-id", &key]);
    assert!(retry.status.success(), "{retry:?}");
    let output: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(
        output,
        json!({
            "kind":"outcome_unknown","operation":"session-end","op_id":key,
            "status":500,"error":"internal_error","retryable":false,"request_id":"boundary-fault",
        })
    );
    let requests = server.requests();
    assert_eq!(requests[0].line, requests[1].line);
    assert_eq!(requests[0].body, requests[1].body);
    for request in requests {
        assert!(
            request
                .headers
                .contains(&("idempotency-key".into(), key.clone()))
        );
    }
}

fn internal_error_response() -> test_tls::FixtureResponse {
    test_tls::FixtureResponse {
        status: "500 Internal Server Error",
        headers: &[("Request-Id", "boundary-fault")],
        body: r#"{"error":"internal_error","retryable":false,"request_id":"boundary-fault"}"#
            .into(),
        truncate: false,
    }
}

#[test]
fn enroll_accepts_v2_invitation_and_saves_its_device_endpoint() {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use test_tls::FixtureResponse;
    let server = SlowServer::sequence(vec![
        FixtureResponse {
            status: "200 OK",
            headers: &[],
            body: String::new(),
            truncate: true,
        },
        FixtureResponse {
            status: "503 Service Unavailable",
            headers: &[],
            body: r#"{"error":"capacity"}"#.into(),
            truncate: false,
        },
        FixtureResponse::json(json!({"state":"pending","approval_code":"ABCDEFG234"})),
        FixtureResponse::json(
            json!({"state":"approved","person_id":"person","device_id":"device"}),
        ),
    ]);
    let device_port = 24680;
    let mut invitation = join_fixture(server.port, 2, &format!("https://localhost:{device_port}"));
    let der = invitation_ca_der(&server.ca_pem);
    invitation["ca_pem"] = server.ca_pem.clone().into();
    invitation["ca_sha256"] = hex::encode(Sha256::digest(der)).into();
    let root = std::env::temp_dir().join(format!("agent-invitation-{}", Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let fixture = CliFixture(root);
    let identity = fixture.0.join("new-identity");
    let path = fixture.0.join("invite");
    fs::write(
        &path,
        format!(
            "harklight://join#{}",
            URL_SAFE_NO_PAD.encode(invitation.to_string())
        ),
    )
    .unwrap();
    let start = enroll_invitation_cli(
        &identity,
        &["start", "--invitation", path.to_str().unwrap()],
    );
    assert_eq!(start.status.code(), Some(7), "{start:?}");
    fs::remove_file(&path).unwrap();
    let unavailable = enroll_invitation_cli(&identity, &["retry"]);
    assert!(
        identity.join("invitation-enrollment.json").is_file(),
        "{unavailable:?}"
    );
    assert_eq!(unavailable.status.code(), Some(7), "{unavailable:?}");
    let retry = enroll_invitation_cli(&identity, &["retry"]);
    assert!(retry.status.success(), "{retry:?}");
    let saved: Value =
        serde_json::from_slice(&fs::read(identity.join("server.json")).unwrap()).unwrap();
    assert_eq!(saved["port"], server.port);
    assert_eq!(saved["device_port"], device_port);
    assert_eq!(
        saved["device_url"],
        format!("https://localhost:{device_port}")
    );
    let approved = enroll_invitation_cli(&identity, &["status"]);
    assert!(approved.status.success(), "{approved:?}");
    let enrolled = harklight_agent::config::EnrolledIdentity::load(
        &identity,
        &identity.join("invitation-ca.pem"),
    )
    .unwrap();
    assert_eq!(enrolled.port, device_port);
    assert_eq!(
        enrolled.device_url("/v2/me").unwrap().as_str(),
        format!("https://localhost:{device_port}/v2/me")
    );
    let requests = server.requests();
    assert_eq!(requests[0].line.trim_end(), "POST /enroll HTTP/1.1");
    let first: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(first["invite_token"], "synthetic-invite");
    assert!(
        first["public_certificate"]
            .as_str()
            .unwrap()
            .contains("BEGIN CERTIFICATE")
    );
    assert_eq!(first["status_secret"].as_str().unwrap().len(), 64);
    assert_eq!(requests[0].line, requests[1].line);
    assert_eq!(requests[0].body, requests[1].body);
    assert_eq!(requests[0].line, requests[2].line);
    assert_eq!(requests[0].body, requests[2].body);
    assert_eq!(requests[3].line.trim_end(), "POST /enroll/status HTTP/1.1");
    assert_eq!(
        serde_json::from_slice::<Value>(&requests[3].body).unwrap(),
        json!({"status_secret":first["status_secret"]})
    );
}

#[test]
fn enroll_refuses_v1_and_malformed_device_urls_before_creating_identity() {
    let root = std::env::temp_dir().join(format!("agent-invalid-invitation-{}", Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let fixture = CliFixture(root);
    let identity = fixture.0.join("new-identity");
    let path = fixture.0.join("invite");
    let mut version_one = join_fixture(12345, 1, "https://localhost:12346");
    version_one.as_object_mut().unwrap().remove("device_url");
    version_one["relay_url"] = "wss://localhost:12346".into();
    let mut cases = vec![(version_one, "ask for a new one")];
    for device_url in [
        "http://localhost:12346",
        "https://localhost",
        "https://localhost:12346/v2",
        "https://localhost:0",
    ] {
        cases.push((join_fixture(12345, 2, device_url), "device_url"));
    }
    for (document, expected) in cases {
        fs::write(&path, document.to_string()).unwrap();
        let result = enroll_invitation_cli(
            &identity,
            &["start", "--invitation", path.to_str().unwrap()],
        );
        assert!(!result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{result:?}"
        );
        assert!(!identity.exists());
    }
}

#[test]
fn enroll_removes_unaccepted_identity_after_definite_invitation_refusal() {
    use test_tls::FixtureResponse;

    let root = std::env::temp_dir().join(format!("agent-spent-invitation-{}", Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let fixture = CliFixture(root);
    let identity = fixture.0.join("new-identity");
    let path = fixture.0.join("invite");
    for (status, error, diagnostic) in [
        ("409 Conflict", "used", "invitation already used"),
        ("404 Not Found", "refused", "ask for a new one"),
    ] {
        let server = SlowServer::sequence(vec![FixtureResponse {
            status,
            headers: &[],
            body: json!({"error": error}).to_string(),
            truncate: false,
        }]);
        let mut invitation = join_fixture(server.port, 2, "https://localhost:24680");
        invitation["ca_pem"] = server.ca_pem.clone().into();
        invitation["ca_sha256"] =
            hex::encode(Sha256::digest(invitation_ca_der(&server.ca_pem))).into();
        fs::write(&path, invitation.to_string()).unwrap();
        let result = enroll_invitation_cli(
            &identity,
            &["start", "--invitation", path.to_str().unwrap()],
        );
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        assert!(result.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(diagnostic),
            "{result:?}"
        );
        assert!(!identity.exists());
        assert_eq!(server.requests().len(), 1);
    }
}

fn join_fixture(enrollment_port: u16, version: u32, device_url: &str) -> Value {
    json!({"v":version,"person_id":"person","server_name":"Fixture",
        "enrollment_url":format!("https://localhost:{enrollment_port}/enroll"),"device_url":device_url,
        "ca_pem":"","ca_sha256":"","invite_token":"synthetic-invite","expires_at":null})
}

fn invitation_ca_der(pem: &str) -> Vec<u8> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let body: String = pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    STANDARD.decode(body).unwrap()
}

fn enroll_invitation_cli(identity: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_harklight-agent"))
        .env("HOME", identity.parent().unwrap())
        .env_remove("CODEX_HOME")
        .env_remove("HARKLIGHT_CA_FILE")
        .env_remove("HARKLIGHT_DEVICE_PORT")
        .arg("--identity-dir")
        .arg(identity)
        .arg("enroll")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn caller_pending_prepares_and_replays_without_agent_state() {
    let session = Uuid::new_v4().to_string();
    let changes = json!([
        {"kind":"entry","rev":11,"data":{"entry_id":"chat","item_id":"closed","rev":11,
            "author":"person","kind":"reply","delivery":{"acted":true}}},
        {"kind":"message","rev":12,"data":{"item_id":"closed","session":session,"rev":12,
            "terminal":{"state":"answered"}}},
    ]);
    let page = |i: usize| {
        test_tls::FixtureResponse::json(if i == 0 {
            json!({"rev":15,"changes":[changes[i]],"next_page":"page 2"})
        } else {
            json!({"rev":15,"changes":[changes[i]]})
        })
    };
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        test_tls::FixtureResponse::json(json!({"rev":15,"next_page":"token +/"})),
        page(0),
        page(1),
        page(0),
        page(1),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let read = |flag, token| {
        let mut args = vec!["read", "--session", &session, "--pending", flag];
        args.extend(token);
        let result = fixture.run(&args);
        assert!(result.status.success(), "{result:?}");
        assert!(!fixture.0.join("state").exists());
        String::from_utf8(result.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        read("--prepare", None),
        [json!({"kind":"baseline_prepared","session":session,"rev":15,"token":"token +/"})]
    );
    let first = read("--resume", Some("token +/"));
    assert_eq!(first, read("--resume", Some("token +/")));
    assert_eq!(first[0]["kind"], "baseline");
    assert_eq!(first[1]["pending"], false);
    assert_eq!(first[1]["data"], changes[0]["data"]);
    assert_eq!(first[2], changes[1]);
    assert_eq!(first[3], json!({"kind":"baseline_complete","rev":15}));
    let requests = server.requests();
    assert_eq!(requests.len(), 5);
    assert!(!requests[0].line.contains("page="));
    assert!(requests[1].line.contains("page=token+%2B%2F"));
    assert!(requests[2].line.contains("page=page+2"));
    assert_eq!(requests[1].line, requests[3].line);
}

#[test]
fn caller_pending_token_or_missing_route_never_starts_fresh() {
    let session = Uuid::new_v4().to_string();
    for (status, body, exit, kind) in [
        (
            "400 Bad Request",
            r#"{"error":"invalid_field","field":"page","retryable":false,"request_id":"invalid"}"#,
            2,
            "token_invalid",
        ),
        (
            "404 Not Found",
            r#"{"error":"not_found","retryable":false,"request_id":"old-server"}"#,
            5,
            "unsupported",
        ),
    ] {
        let (server, identity) = SlowServer::mutual_tls_sequence(vec![test_tls::FixtureResponse {
            status,
            headers: &[],
            body: body.into(),
            truncate: false,
        }]);
        let fixture = CliFixture::new(&server, identity);
        let result = fixture.run(&[
            "read",
            "--session",
            &session,
            "--pending",
            "--resume",
            "bad",
        ]);
        assert_eq!(result.status.code(), Some(exit), "{result:?}");
        let row: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(row["kind"], kind);
        if exit == 2 {
            assert_eq!(row["reason"], "invalid_field");
            assert_eq!(row["field"], "page");
        }
        assert!(!fixture.0.join("state").exists());
        assert!(server.request_line().contains("page=bad"));
    }
}

#[test]
fn caller_follow_exits_on_expiry_without_rebaselining() {
    let session = Uuid::new_v4().to_string();
    for stream in [false, true] {
        let responses = if stream {
            vec![
                test_tls::FixtureResponse::json(json!({"rev":11,"changes":[],"more":false})),
                test_tls::FixtureResponse {
                    status: "200 OK",
                    headers: &[("Content-Type", "text/event-stream")],
                    body: "event: closing\ndata: {\"reason\":\"cursor_expired\"}\n\n".into(),
                    truncate: false,
                },
            ]
        } else {
            vec![test_tls::FixtureResponse {
                status: "410 Gone",
                headers: &[],
                body: r#"{"error":"cursor_expired","retryable":false,"request_id":"expired"}"#
                    .into(),
                truncate: false,
            }]
        };
        let (server, identity) = SlowServer::mutual_tls_sequence(responses);
        let fixture = CliFixture::new(&server, identity);
        let journal = harklight_agent::journal::JournalStore::open(
            &fixture.0.join("state"),
            "fixture",
            Uuid::nil(),
        )
        .unwrap();
        journal
            .record_v2_feed(&session, None, 7, &[], false)
            .unwrap();
        let result = fixture.run(&[
            "listen",
            "--session",
            &session,
            "--follow",
            "--after",
            "10",
            "--on-expired",
            "exit",
        ]);
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        let rows: Vec<Value> = String::from_utf8(result.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let rev = if stream { 11 } else { 10 };
        assert_eq!(
            rows.last(),
            Some(&json!({"kind":"cursor_expired","rev":rev}))
        );
        assert_eq!(rows.len(), if stream { 2 } else { 1 });
        assert_eq!(journal.v2_feed_cursor(&session).unwrap(), Some(7));
        assert!(
            server
                .requests()
                .iter()
                .all(|request| request.line.contains("/agent/changes"))
        );
    }
}

#[test]
fn caller_pending_all_sessions_recovers_chat_from_every_session() {
    let (first, second) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let closed_chat = json!({"kind":"entry","rev":11,"data":{"entry_id":"closed-chat",
        "item_id":"closed","session":first,"rev":11,"author":"person","kind":"reply",
        "text":"one more thing"}});
    let closed = json!({"kind":"message","rev":12,"data":{"item_id":"closed","session":first,
        "rev":12,"terminal":{"state":"answered"}}});
    let open_chat = json!({"kind":"entry","rev":13,"data":{"entry_id":"open-chat",
        "item_id":"open","session":second,"rev":13,"author":"person","kind":"reply",
        "text":"are you there?"}});
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        test_tls::FixtureResponse::json(json!({"rev":20,"next_page":"all"})),
        test_tls::FixtureResponse::json(
            json!({"rev":20,"changes":[closed_chat, closed],"next_page":"page 2"}),
        ),
        test_tls::FixtureResponse::json(json!({"rev":20,"changes":[open_chat]})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let read = |action: &[&str]| {
        let mut args = vec!["read", "--all-sessions", "--pending"];
        args.extend(action);
        let result = fixture.run(&args);
        assert!(result.status.success(), "{result:?}");
        assert!(!fixture.0.join("state").exists());
        String::from_utf8(result.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        read(&["--prepare"]),
        [json!({"kind":"baseline_prepared","session":null,"rev":20,"token":"all"})]
    );
    assert_eq!(
        read(&["--resume", "all"]),
        [
            json!({"kind":"baseline","rev":20,"reason":"first_contact"}),
            closed_chat,
            closed,
            open_chat,
            json!({"kind":"baseline_complete","rev":20}),
        ]
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert!(
        requests
            .iter()
            .all(|request| request.line.contains("/agent/delivery-baseline")
                && !request.line.contains("session="))
    );
    assert!(!requests[0].line.contains("page="));
    assert!(requests[1].line.contains("page=all"));
    assert!(requests[2].line.contains("page=page+2"));
}

#[test]
fn caller_all_sessions_follow_exits_on_expiry_without_snapshot() {
    for stream in [false, true] {
        let responses = if stream {
            vec![
                test_tls::FixtureResponse::json(json!({"rev":11,"changes":[],"more":false})),
                test_tls::FixtureResponse {
                    status: "200 OK",
                    headers: &[("Content-Type", "text/event-stream")],
                    body: "event: closing\ndata: {\"reason\":\"cursor_expired\"}\n\n".into(),
                    truncate: false,
                },
            ]
        } else {
            vec![test_tls::FixtureResponse {
                status: "410 Gone",
                headers: &[],
                body: r#"{"error":"cursor_expired","retryable":false,"request_id":"expired"}"#
                    .into(),
                truncate: false,
            }]
        };
        let (server, identity) = SlowServer::mutual_tls_sequence(responses);
        let fixture = CliFixture::new(&server, identity);
        let result = fixture.run(&[
            "listen",
            "--all-sessions",
            "--follow",
            "--after",
            "10",
            "--on-expired",
            "exit",
        ]);
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        let rows: Vec<Value> = String::from_utf8(result.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let rev = if stream { 11 } else { 10 };
        assert_eq!(
            rows.last(),
            Some(&json!({"kind":"cursor_expired","rev":rev}))
        );
        assert_eq!(rows.len(), if stream { 2 } else { 1 });
        assert!(rows.iter().all(|row| row["kind"] != "baseline"));
        assert!(server.requests().iter().all(|request| {
            request.line.contains("/agent/changes") && !request.line.contains("session=")
        }));
    }
}

#[test]
fn caller_pending_refuses_missing_or_conflicting_scope_before_serving() {
    let session = Uuid::new_v4().to_string();
    let chat = json!({
        "kind":"entry","rev":11,"data":{"entry_id":"waiting","item_id":"item","rev":11,
            "author":"person","kind":"reply","text":"still waiting"},
    });
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        test_tls::FixtureResponse::json(json!({"rev":15,"next_page":"original"})),
        test_tls::FixtureResponse::json(json!({"rev":15,"next_page":"fresh"})),
        test_tls::FixtureResponse::json(json!({"rev":15,"changes":[chat]})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let prepared = fixture.run(&["read", "--session", &session, "--pending", "--prepare"]);
    assert!(prepared.status.success(), "{prepared:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&prepared.stdout).unwrap()["token"],
        "original"
    );

    for action in [&["--prepare"][..], &["--resume", "original"][..]] {
        for scope in [&[][..], &["--session", &session, "--all-sessions"][..]] {
            let mut args = vec!["read", "--pending"];
            args.extend(scope);
            args.extend(action);
            let rejected = fixture.run(&args);
            assert_eq!(rejected.status.code(), Some(2), "{args:?}: {rejected:?}");
            assert!(rejected.stdout.is_empty(), "{args:?}: {rejected:?}");
            let diagnostic = String::from_utf8_lossy(&rejected.stderr);
            assert!(diagnostic.contains("--session"), "{args:?}: {diagnostic}");
            assert!(!fixture.0.join("state").exists());
        }
    }

    let prepared = fixture.run(&["read", "--session", &session, "--pending", "--prepare"]);
    assert!(prepared.status.success(), "{prepared:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&prepared.stdout).unwrap()["token"],
        "fresh"
    );
    let resumed = fixture.run(&[
        "read",
        "--session",
        &session,
        "--pending",
        "--resume",
        "fresh",
    ]);
    assert!(resumed.status.success(), "{resumed:?}");
    let output = String::from_utf8(resumed.stdout).unwrap();
    let rows: Vec<Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows[1], chat);
    assert!(!fixture.0.join("state").exists());

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert!(!requests[0].line.contains("page="));
    assert!(!requests[1].line.contains("page="));
    assert!(requests[2].line.contains("page=fresh"));
}

#[test]
fn caller_pending_prepare_preserves_only_a_string_answer_capability() {
    let session = Uuid::new_v4().to_string();
    for capability in [None, Some(json!("all")), Some(json!(true))] {
        let mut reply = json!({"rev":15,"next_page":"token"});
        if let Some(value) = &capability {
            reply["answers"] = value.clone();
        }
        let (server, identity) =
            SlowServer::mutual_tls_sequence(vec![test_tls::FixtureResponse::json(reply)]);
        let fixture = CliFixture::new(&server, identity);
        let result = fixture.run(&["read", "--session", &session, "--pending", "--prepare"]);
        assert!(result.status.success(), "{result:?}");
        let mut expected =
            json!({"kind":"baseline_prepared","session":session,"rev":15,"token":"token"});
        if let Some(Value::String(value)) = capability {
            expected["answers"] = json!(value);
        }
        assert_eq!(
            serde_json::from_slice::<Value>(&result.stdout).unwrap(),
            expected
        );
        assert!(!fixture.0.join("state").exists());
        assert!(!server.request_line().contains("page="));
    }
}

#[test]
fn setup_resumes_approval_and_records_the_test_answer() {
    let server = answering_setup_server();
    let (fixture, link) = setup_fixture(&server);
    let claude_home = fixture.0.join(".claude");
    let codex_home = fixture.0.join("custom-codex-home");
    fs::create_dir(&claude_home).unwrap();
    fs::create_dir(&codex_home).unwrap();
    let claude_skill = claude_home.join("skills/harklight/SKILL.md");
    let codex_skill = fixture.0.join(".agents/skills/harklight/SKILL.md");
    let identity = fixture.0.join("identity");
    let invitation = fixture.0.join("invitation");
    fs::write(&invitation, link).unwrap();
    let start = enroll_invitation_cli(
        &identity,
        &["start", "--invitation", invitation.to_str().unwrap()],
    );
    assert!(start.status.success(), "{start:?}");
    assert!(!claude_skill.exists());
    assert!(!codex_skill.exists());
    let setup = || {
        let mut command = setup_cli(&fixture);
        command.env("CODEX_HOME", &codex_home);
        command
    };
    let output = setup().output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("ABCDEFG234"), "{stdout}");
    assert!(!stdout.contains("Sender IDs"), "{stdout}");
    assert!(stdout.contains("Answer: Ready\nConnected."), "{stdout}");

    let installed = fs::read_to_string(&claude_skill).unwrap();
    assert_installed_skill(&installed);
    for skill in [&claude_skill, &codex_skill] {
        assert!(stdout.contains(skill.to_str().unwrap()), "{stdout}");
        assert_eq!(fs::read_to_string(skill).unwrap(), installed);
    }
    // Skills an earlier setup installed: one marked, and one from before setup
    // marked its skills.
    fs::write(
        &claude_skill,
        installed.replace("\n# Harklight\n", "\n# Earlier\n"),
    )
    .unwrap();
    fs::write(&codex_skill, include_str!("../vendor/harklight/SKILL.md")).unwrap();
    let refresh = setup().output().unwrap();
    assert!(refresh.status.success(), "{refresh:?}");
    for skill in [&claude_skill, &codex_skill] {
        assert_eq!(fs::read_to_string(skill).unwrap(), installed);
    }
    let stdout = String::from_utf8(refresh.stdout).unwrap();
    assert!(stdout.contains("Account: person"), "{stdout}");
    assert!(!stdout.contains("Sent a test question"), "{stdout}");

    let ca = reqwest::Certificate::from_pem(server.ca_pem.as_bytes()).unwrap();
    let _ = reqwest::blocking::Client::builder()
        .tls_certs_only([ca])
        .build()
        .unwrap()
        .get(format!("https://localhost:{}/stop-test", server.port))
        .send();
    let requests = server.requests();
    assert_eq!(requests.len(), 6);
    assert!(
        requests
            .iter()
            .all(|request| !request.line.contains("/v2/me"))
    );
}

#[test]
fn setup_explains_short_links_and_sends_the_connection_label() {
    use test_tls::FixtureResponse;

    let server = SlowServer::sequence(vec![
        FixtureResponse::json(json!({
            "state":"approved","person_id":"person","device_id":"device"
        })),
        FixtureResponse {
            status: "403 Forbidden",
            headers: &[],
            body: r#"{"error":"account_paused","retryable":false,"request_id":"send"}"#.into(),
            truncate: false,
        },
    ]);
    let (fixture, link) = setup_fixture(&server);
    let short = setup_cli(&fixture)
        .arg("https://example.test/join#short")
        .output()
        .unwrap();
    assert!(!short.status.success(), "{short:?}");
    assert!(String::from_utf8_lossy(&short.stderr).contains("Copy full link"));
    let identity = fixture.0.join("identity");
    assert!(!identity.exists());

    let refused = setup_cli(&fixture)
        .args([link.as_str(), "--label", "Work computer"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(identity.join("enrollment.json").is_file());
    let requests = server.requests();
    let enrollment: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(enrollment["label"], "Work computer");
    let sent: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(sent["sender"], "Harklight Agent setup");
}

#[test]
fn setup_uses_a_granted_sender_on_a_server_that_still_checks_grants() {
    use test_tls::FixtureResponse;

    let server = SlowServer::sequence(vec![
        FixtureResponse::json(json!({
            "state":"approved","person_id":"person","device_id":"device"
        })),
        FixtureResponse {
            status: "403 Forbidden",
            headers: &[],
            body: r#"{"error":"forbidden","retryable":false,"request_id":"send","field":"sender_id","reason":"sender_not_granted","sender_id":"Harklight Agent setup","granted_senders":["app:agent/"]}"#.into(),
            truncate: false,
        },
        FixtureResponse {
            status: "403 Forbidden",
            headers: &[],
            body: r#"{"error":"forbidden","retryable":false,"request_id":"retry"}"#.into(),
            truncate: false,
        },
    ]);
    let (fixture, link) = setup_fixture(&server);
    let refused = setup_cli(&fixture).arg(&link).output().unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    let first: Value = serde_json::from_slice(&requests[1].body).unwrap();
    let retry: Value = serde_json::from_slice(&requests[2].body).unwrap();
    assert_eq!(first["sender"], "Harklight Agent setup");
    assert_eq!(retry["sender"], "app:agent/setup");
}

#[test]
fn setup_reads_sender_names_when_an_older_server_refuses_without_grants() {
    use test_tls::FixtureResponse;

    let refused = || FixtureResponse {
        status: "403 Forbidden",
        headers: &[],
        body: r#"{"error":"forbidden","retryable":false,"request_id":"send"}"#.into(),
        truncate: false,
    };
    let server = SlowServer::sequence(vec![
        FixtureResponse::json(json!({
            "state":"approved","person_id":"person","device_id":"device"
        })),
        refused(),
        FixtureResponse::json(json!({"sender_names":["app:agent/"]})),
        refused(),
    ]);
    let (fixture, link) = setup_fixture(&server);
    let output = setup_cli(&fixture).arg(&link).output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    assert!(
        requests[2].line.starts_with("GET /v2/me "),
        "{}",
        requests[2].line
    );
    let retry: Value = serde_json::from_slice(&requests[3].body).unwrap();
    assert_eq!(retry["sender"], "app:agent/setup");
}

#[test]
fn setup_installs_the_antigravity_skill_only_where_it_may() {
    let (server, identity) = SlowServer::mutual_tls_sequence(Vec::new());
    let fixture = CliFixture::new(&server, identity);
    let skill = fixture.0.join(".gemini/config/skills/harklight/SKILL.md");
    let setup = || {
        let output = fixture.run(&["setup"]);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };

    // Without Antigravity's own directory, nothing is written for it.
    fs::create_dir(fixture.0.join(".claude")).unwrap();
    setup();
    assert!(!fixture.0.join(".gemini").exists());

    fs::create_dir_all(fixture.0.join(".gemini/antigravity-cli")).unwrap();
    let stdout = setup();
    assert!(stdout.contains(skill.to_str().unwrap()), "{stdout}");
    assert_installed_skill(&fs::read_to_string(&skill).unwrap());

    // A skill setup did not install stays as it is.
    fs::write(&skill, "someone else's skill").unwrap();
    let stdout = setup();
    assert!(
        stdout.contains(&format!(
            "Left the Harklight skill at {} unchanged",
            skill.display()
        )),
        "{stdout}"
    );
    assert_eq!(fs::read_to_string(&skill).unwrap(), "someone else's skill");
    assert!(server.requests().is_empty());
}

/// The skill setup installs: the vendored skill, setup's marker, and how to
/// list and choose accounts.
fn assert_installed_skill(installed: &str) {
    let vendored = include_str!("../vendor/harklight/SKILL.md");
    let (frontmatter, body) = vendored
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .unwrap();
    assert!(
        installed.starts_with(&format!(
            "---\n{frontmatter}\ninstalled-by: harklight-agent setup\n---\n{body}"
        )),
        "{installed}"
    );
    assert!(
        installed.contains("`harklight-agent accounts`"),
        "{installed}"
    );
    assert!(installed.contains("--account <name>"), "{installed}");
}

/// A Server that approves setup's enrollment and answers its test question.
fn answering_setup_server() -> SlowServer {
    answering_setup_server_with(
        |_| json!({"state":"approved","person_id":"person","device_id":"device"}),
        Default::default(),
    )
}

/// A setup Server whose enrollment status for each status secret comes from
/// `status`, counting enrollment requests in `enrolls`.
fn answering_setup_server_with(
    status: impl Fn(&str) -> Value + Send + Sync + 'static,
    enrolls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> SlowServer {
    use std::sync::Mutex;
    use test_tls::FixtureResponse;

    let message = Mutex::new(Value::Null);
    SlowServer::respond_to(move |request| {
        let resource = request.line.split_whitespace().nth(1).unwrap();
        let (path, _) = resource.split_once('?').unwrap_or((resource, ""));
        let mut message = message.lock().unwrap();
        let body = || serde_json::from_slice::<Value>(&request.body).unwrap();
        let response = match path {
            "/enroll" => {
                enrolls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                json!({"state":"pending","approval_code":"ABCDEFG234"})
            }
            "/enroll/status" => status(body()["status_secret"].as_str().unwrap()),
            "/v2/agent/messages" => {
                let sent = body();
                assert_eq!(sent["sender"], "Harklight Agent setup");
                assert_eq!(sent["message"]["title"], "Harklight is connected");
                assert_eq!(sent["message"]["answer_ui"]["actions"][0]["id"], "reply");
                *message = json!({
                    "rev":1,"item_id":"test-item","sender":sent["sender"],
                    "session":sent["session"],"revision":1,"message":sent["message"],
                    "seen":false,"files":[],"terminal":null
                });
                json!({"rev":1,"message":*message})
            }
            "/v2/agent/changes" => {
                assert!(resource.contains("after=1"));
                assert!(resource.contains(message["session"].as_str().unwrap()));
                assert!(
                    request
                        .headers
                        .iter()
                        .any(|(name, value)| { name == "harklight-ack2" && value == "true" })
                );
                message["rev"] = 2.into();
                message["terminal"] = json!({"state":"answered","answer":"Ready"});
                json!({"rev":2,"more":false,
                    "changes":[{"kind":"message","rev":2,"data":*message}]})
            }
            "/v2/agent/messages/test-item/receipt" => {
                assert_eq!(body()["outcome"], "handed");
                json!({"rev":3,"status":"recorded","stage_outcome":"handed","message":*message})
            }
            "/v2/agent/messages/test-item/result" => {
                assert_eq!(body()["status"], "applied");
                json!({"rev":4,"message":*message,"entry":{
                    "entry_id":"result","item_id":"test-item","rev":4,"position":1,
                    "request_revision":1,"kind":"result","author":"origin"
                }})
            }
            "/stop-test" => return None,
            _ => panic!("unexpected request to {resource}"),
        };
        Some(FixtureResponse::json(response))
    })
}

fn setup_fixture(server: &SlowServer) -> (CliFixture, String) {
    let root = std::env::temp_dir().join(format!("harklight-setup-{}", Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    (CliFixture(root), setup_link(server))
}

fn setup_link(server: &SlowServer) -> String {
    setup_link_with_token(server, "synthetic-invite")
}

fn setup_link_with_token(server: &SlowServer, token: &str) -> String {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

    let mut invitation = join_fixture(
        server.port,
        2,
        &format!("https://localhost:{}", server.port),
    );
    invitation["invite_token"] = token.into();
    invitation["ca_sha256"] = hex::encode(Sha256::digest(invitation_ca_der(&server.ca_pem))).into();
    invitation["ca_pem"] = server.ca_pem.clone().into();
    format!(
        "harklight://join#{}",
        URL_SAFE_NO_PAD.encode(invitation.to_string())
    )
}

fn setup_cli(fixture: &CliFixture) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_harklight-agent"));
    command
        .env("HOME", &fixture.0)
        .env_remove("CODEX_HOME")
        .env_remove("HARKLIGHT_CA_FILE")
        .env_remove("HARKLIGHT_DEVICE_PORT")
        .env("HARKLIGHT_IDENTITY_DIR", fixture.0.join("identity"))
        .env("HARKLIGHT_AGENT_STATE_DIR", fixture.0.join("state"))
        .arg("setup");
    command
}

#[test]
fn identity_defaults_yield_to_the_existing_environment_and_flag() {
    let (server, identity) = SlowServer::mutual_tls_sequence(Vec::new());
    let fixture = CliFixture::new(&server, identity);
    let explicit = fixture.0.join("explicit");
    let env = fixture.0.join("identity");
    let home_data = fixture.0.join("data");
    #[cfg(target_os = "macos")]
    let default = fixture
        .0
        .join("Library/Application Support/Harklight/Agent/identity");
    #[cfg(target_os = "linux")]
    let default = home_data.join("harklight-agent/identity");

    fs::create_dir_all(default.parent().unwrap()).unwrap();
    for (directory, device) in [(&explicit, "explicit"), (&default, "default")] {
        fs::create_dir(directory).unwrap();
        for file in ["identity.key", "identity.pem", "server.json"] {
            fs::copy(env.join(file), directory.join(file)).unwrap();
        }
        fs::write(
            directory.join("enrollment.json"),
            json!({"device_id":device}).to_string(),
        )
        .unwrap();
    }
    let env_setup = || {
        let mut command = setup_cli(&fixture);
        command
            .env("HARKLIGHT_CA_FILE", fixture.0.join("ca.pem"))
            .env("XDG_DATA_HOME", &home_data);
        command
    };
    for (output, device) in [
        (env_setup().output().unwrap(), "fixture"),
        (
            env_setup()
                .arg("--identity-dir")
                .arg(explicit)
                .output()
                .unwrap(),
            "explicit",
        ),
        (
            env_setup()
                .env_remove("HARKLIGHT_IDENTITY_DIR")
                .output()
                .unwrap(),
            "default",
        ),
    ] {
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("Device: {device}")));
    }
    assert!(!fixture.0.join(".claude").exists());
    assert!(!fixture.0.join(".agents").exists());
    assert!(server.requests().is_empty());
}

#[test]
fn commands_other_than_setup_leave_skill_directories_untouched() {
    let (server, identity) = SlowServer::mutual_tls(r#"{"rev":1,"messages":[]}"#);
    let fixture = CliFixture::new(&server, identity);
    fs::create_dir(fixture.0.join(".codex")).unwrap();
    let existing = fixture.0.join(".claude/skills/harklight/SKILL.md");
    fs::create_dir_all(existing.parent().unwrap()).unwrap();
    fs::write(&existing, "existing user skill").unwrap();

    let op_id = Uuid::new_v4().to_string();
    let prepare = [
        "send",
        "--prepare",
        "--op-id",
        &op_id,
        "--sender-id",
        "app:agent/test",
        "--type",
        "fyi",
        "--title",
        "Test",
    ];
    for args in [
        &["journal-id"][..],
        &["messages"][..],
        &["--version"][..],
        &prepare,
    ] {
        let output = fixture.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert_eq!(
            fs::read_to_string(&existing).unwrap(),
            "existing user skill"
        );
        assert!(!fixture.0.join(".agents").exists());
    }
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn group_send_preserves_selector_and_replays_with_both_capabilities() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use test_tls::FixtureResponse;

    for (flag, value, selector_field) in [
        ("--group-id", "group/opaque", "group_id"),
        ("--group-name", "Release crew", "name"),
    ] {
        let attempts = AtomicUsize::new(0);
        let (server, identity) = SlowServer::mutual_tls_respond_to(move |request| {
            if request.line.starts_with("GET /v2/me ") {
                assert!(
                    !request
                        .headers
                        .iter()
                        .any(|(key, _)| key == "harklight-features")
                );
                return Some(FixtureResponse::json(json!({
                    "features":{"shared_messages":true,"groups":true}
                })));
            }
            assert_eq!(request.line.trim_end(), "POST /v2/agent/messages HTTP/1.1");
            assert!(
                request
                    .headers
                    .contains(&("harklight-features".into(), "shared_messages,groups".into()))
            );
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(
                body["recipients"],
                json!({"kind":"group",selector_field:value})
            );
            assert_eq!(
                body["answer_policy"],
                json!({"kind":"named","people":["decider"]})
            );
            let mut response = FixtureResponse::json(json!({
                "rev":3,"recipients":{"kind":"group","group_id":"group/opaque"},"message":{
                    "rev":3,"revision":1,"item_id":"item/opaque","seen":false,"files":[],
                    "sender":body["sender"],"message":body["message"],
                    "shared":{"shared_id":"item/opaque","group":{"id":"group/opaque","name":"Release crew"}}
                }
            }));
            response.truncate = attempts.fetch_add(1, Ordering::Relaxed) == 0;
            Some(response)
        });
        let fixture = CliFixture::new(&server, identity);
        let key = Uuid::new_v4().to_string();
        let prepared = fixture.run(&[
            "send",
            "--sender-id",
            "app:test",
            "--type",
            "request",
            "--reply",
            "--title",
            "Notice",
            flag,
            value,
            "--decider-id",
            "decider",
            "--prepare",
            "--op-id",
            &key,
        ]);
        assert!(prepared.status.success(), "{prepared:?}");
        let output: Value = serde_json::from_slice(&prepared.stdout).unwrap();
        assert_eq!(
            output["prepared"]["recipients"],
            json!({"kind":"group",selector_field:value})
        );
        let first = fixture.run(&["send", "--execute", "--op-id", &key]);
        assert_eq!(first.status.code(), Some(7), "{first:?}");
        let journal: Value = serde_json::from_slice(&fixture.run(&["journal-id"]).stdout).unwrap();
        let replay = fixture.run(&[
            "retry",
            "--op-id",
            &key,
            "--journal-id",
            journal["journal_id"].as_str().unwrap(),
        ]);
        assert!(replay.status.success(), "{replay:?}");
        let output: Value = serde_json::from_slice(&replay.stdout).unwrap();
        assert_eq!(output["item_id"], "item/opaque");
        assert_eq!(
            output["response"]["recipients"],
            json!({"kind":"group","group_id":"group/opaque"})
        );
    }
}

#[test]
fn new_group_prepare_checks_discovery_without_saving_a_refused_operation() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        FixtureResponse::json(json!({"features":{"shared_messages":true}})),
        FixtureResponse::json(json!({"features":{"shared_messages":true,"groups":true}})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let attachment = fixture.0.join("draft.txt");
    fs::write(&attachment, "Group attachment").unwrap();
    let key = Uuid::new_v4().to_string();
    let args = [
        "send",
        "--sender-id",
        "app:test",
        "--type",
        "fyi",
        "--title",
        "Notice",
        "--group-name",
        "Planning",
        "--file",
        attachment.to_str().unwrap(),
        "--prepare",
        "--op-id",
        &key,
    ];

    let refusal = fixture.run(&args);
    assert_eq!(refusal.status.code(), Some(5), "{refusal:?}");
    let refusal: Value = serde_json::from_slice(&refusal.stdout).unwrap();
    assert_eq!(
        refusal,
        json!({
            "kind":"refused","operation":"send","op_id":key,"status":400,"error":"unsupported"
        })
    );
    let journal: Value = serde_json::from_slice(&fixture.run(&["journal-id"]).stdout).unwrap();
    let pinned = fixture.run(&[
        "retry",
        "--op-id",
        &key,
        "--journal-id",
        journal["journal_id"].as_str().unwrap(),
    ]);
    assert_eq!(pinned.status.code(), Some(1), "{pinned:?}");
    let absent: Value = serde_json::from_slice(&pinned.stdout).unwrap();
    assert_eq!(absent["kind"], "operation_absent");
    assert!(!fixture.0.join("state/upload-staging").exists());

    let prepared = fixture.run(&args);
    assert!(prepared.status.success(), "{prepared:?}");
    let repeated = fixture.run(&args);
    assert!(repeated.status.success(), "{repeated:?}");
    assert_eq!(prepared.stdout, repeated.stdout);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|request| request.line.starts_with("GET /v2/me "))
    );
}

#[test]
fn group_capability_refuses_before_any_group_write() {
    use test_tls::FixtureResponse;
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        FixtureResponse::json(json!({"features":{"shared_messages":true}})),
        FixtureResponse::json(json!({"features":{"shared_messages":true}})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    for args in [
        &[
            "send",
            "--sender-id",
            "app:test",
            "--type",
            "fyi",
            "--title",
            "Notice",
            "--group-id",
            "g",
        ][..],
        &["reply", "--groups", "--item-id", "item", "--body", "Notice"][..],
    ] {
        let refusal = fixture.run(args);
        assert_eq!(refusal.status.code(), Some(5), "{refusal:?}");
        let output: Value = serde_json::from_slice(&refusal.stdout).unwrap();
        assert_eq!(output["kind"], "refused");
        assert_eq!(output["error"], "unsupported");
    }
    assert!(
        server
            .requests()
            .iter()
            .all(|request| request.line.starts_with("GET /v2/me "))
    );
}

#[test]
fn alarm_prepare_refuses_an_older_server_without_saving_the_operation() {
    use test_tls::FixtureResponse;
    let (server, identity) =
        SlowServer::mutual_tls_sequence(vec![FixtureResponse::json(json!({"features":{}}))]);
    let fixture = CliFixture::new(&server, identity);
    let key = Uuid::new_v4().to_string();
    let prepared = fixture.run(&[
        "send",
        "--sender-id",
        "app:test",
        "--type",
        "fyi",
        "--title",
        "Alarm",
        "--importance",
        "alarm",
        "--prepare",
        "--op-id",
        &key,
    ]);
    assert_eq!(prepared.status.code(), Some(5), "{prepared:?}");
    let output: Value = serde_json::from_slice(&prepared.stdout).unwrap();
    assert_eq!(output["error"], "unsupported");
    assert_eq!(output["status"], 400);
    let journal: Value = serde_json::from_slice(&fixture.run(&["journal-id"]).stdout).unwrap();
    let retry = fixture.run(&[
        "retry",
        "--op-id",
        &key,
        "--journal-id",
        journal["journal_id"].as_str().unwrap(),
    ]);
    let absent: Value = serde_json::from_slice(&retry.stdout).unwrap();
    assert_eq!(absent["kind"], "operation_absent");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].line.trim_end(), "GET /v2/me HTTP/1.1");
}

#[test]
fn alarm_send_reuses_exact_preparation_and_keeps_unknown_when_capability_is_lost() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use test_tls::FixtureResponse;

    let discoveries = AtomicUsize::new(0);
    let sends = AtomicUsize::new(0);
    let first_body = std::sync::Mutex::new(None);
    let (server, identity) = SlowServer::mutual_tls_respond_to(move |request| {
        if request.line.starts_with("GET ") {
            let attempt = discoveries.fetch_add(1, Ordering::Relaxed);
            assert_eq!(request.line.trim_end(), "GET /v2/me HTTP/1.1");
            return Some(FixtureResponse::json(
                json!({"features":{"alarm":attempt != 2}}),
            ));
        }
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(body["message"]["alarm"], true);
        assert!(body["message"].get("urgency").is_none());
        assert!(
            !request
                .headers
                .iter()
                .any(|(name, _)| name == "harklight-features")
        );
        let mut first_body = first_body.lock().unwrap();
        if let Some(first) = &*first_body {
            assert_eq!(&request.body, first);
        } else {
            *first_body = Some(request.body.clone());
        }
        let mut response = FixtureResponse::json(json!({"rev":1,"message":{
            "rev":1,"item_id":"item","sender":body["sender"],"revision":1,
            "message":body["message"],"seen":false,"files":[],
        }}));
        response.truncate = sends.fetch_add(1, Ordering::Relaxed) == 0;
        Some(response)
    });
    let fixture = CliFixture::new(&server, identity);
    let key = Uuid::new_v4().to_string();
    let args = [
        "send",
        "--sender-id",
        "app:test",
        "--type",
        "fyi",
        "--title",
        "Alarm",
        "--importance",
        "alarm",
        "--prepare",
        "--op-id",
        &key,
    ];
    let prepared = fixture.run(&args);
    assert!(prepared.status.success(), "{prepared:?}");
    let repeated = fixture.run(&args);
    assert_eq!(prepared.stdout, repeated.stdout);
    let lost = fixture.run(&["send", "--execute", "--op-id", &key]);
    assert_eq!(lost.status.code(), Some(7), "{lost:?}");
    let disabled = fixture.run(&["retry", "--op-id", &key]);
    let output: Value = serde_json::from_slice(&disabled.stdout).unwrap();
    assert_eq!(disabled.status.code(), Some(7), "{disabled:?}");
    assert_eq!(output["kind"], "outcome_unknown");
    let recovered = fixture.run(&["retry", "--op-id", &key]);
    assert!(recovered.status.success(), "{recovered:?}");
    assert_eq!(
        fixture.run(&["retry", "--op-id", &key]).stdout,
        recovered.stdout
    );
}

#[test]
fn explicit_alarm_refuses_shared_writes_before_contacting_the_server() {
    let (server, identity) = SlowServer::mutual_tls_respond_to(|request| {
        panic!("shared Alarm operation unexpectedly sent {}", request.line);
    });
    let fixture = CliFixture::new(&server, identity);
    let input = fixture.0.join("revision.json");
    fs::write(&input, r#"{"title":"Alarm","created_at":1,"alarm":false}"#).unwrap();
    for args in [
        &[
            "send",
            "--sender-id",
            "app:test",
            "--type",
            "fyi",
            "--title",
            "Alarm",
            "--importance",
            "alarm",
            "--person-id",
            "person",
        ][..],
        &[
            "send",
            "--sender-id",
            "app:test",
            "--type",
            "fyi",
            "--title",
            "Alarm",
            "--importance",
            "alarm",
            "--group-id",
            "group",
        ][..],
        &[
            "revise",
            "--shared",
            "--item-id",
            "item",
            "--base-revision",
            "1",
            "--message-json",
            input.to_str().unwrap(),
        ][..],
        &[
            "revise",
            "--groups",
            "--item-id",
            "item",
            "--base-revision",
            "1",
            "--message-json",
            input.to_str().unwrap(),
        ][..],
    ] {
        let output = fixture.run(args);
        assert_eq!(output.status.code(), Some(5), "{output:?}");
        let output: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output["kind"], "refused");
        assert_eq!(output["status"], 400);
        assert_eq!(output["error"], "unsupported");
    }
}

#[test]
fn alarm_revision_flags_refuse_shared_scope_before_reading_the_item() {
    let (server, identity) = SlowServer::mutual_tls_respond_to(|request| {
        panic!("shared Alarm revision unexpectedly sent {}", request.line);
    });
    let fixture = CliFixture::new(&server, identity);

    for scope in ["--shared", "--groups"] {
        let args = [
            "revise",
            scope,
            "--item-id",
            "missing-item",
            "--base-revision",
            "1",
            "--title",
            "Revised",
        ];
        for flags in [&["--importance", "alarm"][..], &["--clear-alarm"][..]] {
            let result = fixture.run(&[&args[..], flags].concat());
            assert_eq!(result.status.code(), Some(5), "{result:?}");
            let output: Value = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(output["kind"], "refused");
            assert_eq!(output["operation"], "revise");
            assert_eq!(output["status"], 400);
            assert_eq!(output["error"], "unsupported");
        }

        let conflict =
            fixture.run(&[&args[..], &["--importance", "alarm", "--clear-alarm"]].concat());
        assert_eq!(conflict.status.code(), Some(2), "{conflict:?}");
        assert!(
            String::from_utf8_lossy(&conflict.stderr)
                .contains("--clear-alarm conflicts with --importance alarm")
        );
    }
}

#[test]
fn alarm_revision_preserves_ordinary_urgency_and_can_clear_or_omit_marker() {
    use test_tls::FixtureResponse;

    for (flags, expected) in [
        (&["--importance", "alarm"][..], Some(true)),
        (&["--clear-alarm"][..], Some(false)),
        (&[][..], None),
    ] {
        let (server, identity) = SlowServer::mutual_tls_respond_to(move |request| {
            if request.line.starts_with("GET /v2/me ") {
                assert!(expected.is_some());
                return Some(FixtureResponse::json(json!({"features":{"alarm":true}})));
            }
            let response = |rev, content| {
                FixtureResponse::json(json!({"rev":rev,"message":{
                    "rev":rev,"item_id":"item","sender":"app:test","revision":rev,
                    "message":content,"seen":false,"files":[],
                }}))
            };
            if request.line.starts_with("GET ") {
                assert_eq!(
                    request.line.trim_end(),
                    "GET /v2/agent/messages/item HTTP/1.1"
                );
                return Some(response(
                    1,
                    json!({"title":"Before","created_at":1,"urgency":"high","alarm":true}),
                ));
            }
            assert_eq!(
                request.line.trim_end(),
                "PUT /v2/agent/messages/item HTTP/1.1"
            );
            let mut body: Value =
                serde_json::from_slice::<Value>(&request.body).unwrap()["message"].clone();
            assert_eq!(body["urgency"], "high");
            assert_eq!(body.get("alarm").and_then(Value::as_bool), expected);
            if expected == Some(false) {
                body.as_object_mut().unwrap().remove("alarm");
            } else {
                body["alarm"] = true.into();
            }
            Some(response(2, body))
        });
        let fixture = CliFixture::new(&server, identity);
        let mut args = vec![
            "revise",
            "--item-id",
            "item",
            "--base-revision",
            "1",
            "--title",
            "After",
        ];
        args.extend_from_slice(flags);
        let revised = fixture.run(&args);
        assert!(revised.status.success(), "{revised:?}");
    }
}

#[test]
fn recipient_reach_notice_preserves_send_and_message_get_json() {
    use test_tls::FixtureResponse;

    for reach in [Some("none"), Some("reachable"), None, Some("future-value")] {
        let (server, identity) = SlowServer::mutual_tls_respond_to(move |request| {
            let content = if request.line.starts_with("POST ") {
                serde_json::from_slice::<Value>(&request.body).unwrap()["message"].clone()
            } else {
                assert_eq!(
                    request.line.trim_end(),
                    "GET /v2/agent/messages/item HTTP/1.1"
                );
                json!({"title":"Notice","created_at":10})
            };
            let mut message = json!({
                "rev":1,"item_id":"item","sender":"app:test","revision":1,
                "message":content,"seen":false,"files":[],
            });
            if let Some(reach) = reach {
                message["recipient_reach"] = reach.into();
            }
            Some(FixtureResponse::json(json!({"rev":1,"message":message})))
        });
        let fixture = CliFixture::new(&server, identity);
        for args in [
            &[
                "send",
                "--sender-id",
                "app:test",
                "--type",
                "fyi",
                "--title",
                "Notice",
            ][..],
            &["message-get", "--item-id", "item"][..],
        ] {
            let result = fixture.run(args);
            assert_eq!(result.status.code(), Some(0), "{result:?}");
            assert_eq!(
                result.stderr,
                if reach == Some("none") {
                    &b"No one will get this\n"[..]
                } else {
                    &b""[..]
                }
            );
            let output: Value = serde_json::from_slice(&result.stdout).unwrap();
            let response = if args[0] == "send" {
                assert_eq!(output["kind"], "committed");
                &output["response"]
            } else {
                &output
            };
            assert_eq!(
                response["message"]
                    .get("recipient_reach")
                    .and_then(Value::as_str),
                reach
            );
            assert_eq!(response["message"]["message"]["title"], "Notice");
        }
    }
}

#[test]
fn unresolved_send_replay_reports_current_recipient_reach() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use test_tls::FixtureResponse;

    let requests = AtomicUsize::new(0);
    let key = Uuid::new_v4().to_string();
    let expected_key = key.clone();
    let (server, identity) = SlowServer::mutual_tls_respond_to(move |request| {
        assert_eq!(request.line.trim_end(), "POST /v2/agent/messages HTTP/1.1");
        assert!(
            request
                .headers
                .contains(&("idempotency-key".into(), expected_key.clone()))
        );
        let sent: Value = serde_json::from_slice(&request.body).unwrap();
        let is_replay = requests.fetch_add(1, Ordering::Relaxed) > 0;
        let mut response = FixtureResponse::json(json!({"rev":1,"message":{
            "rev":1,"item_id":"item","sender":sent["sender"],"revision":1,
            "message":sent["message"],"seen":false,"files":[],
            "recipient_reach": if is_replay { "none" } else { "reachable" },
        }}));
        response.truncate = !is_replay;
        if is_replay {
            response.headers = &[("Idempotent-Replayed", "true")];
        }
        Some(response)
    });
    let fixture = CliFixture::new(&server, identity);
    let lost = fixture.run(&[
        "send",
        "--sender-id",
        "app:test",
        "--type",
        "fyi",
        "--title",
        "Notice",
        "--op-id",
        &key,
    ]);
    assert_eq!(lost.status.code(), Some(7), "{lost:?}");
    let replay = fixture.run(&["retry", "--op-id", &key]);
    assert_eq!(replay.status.code(), Some(0), "{replay:?}");
    assert_eq!(replay.stderr, b"No one will get this\n");
    let output: Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(output["kind"], "committed");
    assert_eq!(output["response"]["message"]["recipient_reach"], "none");
}

#[test]
fn forbidden_send_reports_the_refusal_without_reading_sender_names() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![FixtureResponse {
        status: "403 Forbidden",
        headers: &[],
        body: r#"{"error":"forbidden","retryable":false,"request_id":"send"}"#.into(),
        truncate: false,
    }]);
    let fixture = CliFixture::new(&server, identity);
    let refused = fixture.run(&[
        "send",
        "--sender-id",
        "app:other",
        "--type",
        "fyi",
        "--title",
        "Notice",
    ]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let stderr = String::from_utf8(refused.stderr).unwrap();
    assert!(
        stderr.contains("the server refused this operation"),
        "{stderr}"
    );
    assert!(!stderr.contains("Granted sender IDs"), "{stderr}");
    let output: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(output["error"], "forbidden");
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn choice_reply_compatibility_and_single_warning_on_both_server_generations() {
    use std::sync::{Arc, Mutex};
    use test_tls::FixtureResponse;

    for feature in [None, Some(false), Some(true)] {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let captured = sent.clone();
        let (server, identity) = SlowServer::mutual_tls_respond_to(move |request| {
            if request.line.starts_with("GET /v2/me ") {
                let features = feature.map_or(json!({}), |value| json!({"choice_notes":value}));
                return Some(FixtureResponse::json(json!({"features":features})));
            }
            let is_write = request.line.starts_with("POST ") || request.line.starts_with("PUT ");
            let content = if is_write {
                let content =
                    serde_json::from_slice::<Value>(&request.body).unwrap()["message"].clone();
                captured.lock().unwrap().push(content.clone());
                content
            } else {
                assert!(request.line.starts_with("GET /v2/agent/messages/item "));
                json!({"title":"Question","created_at":1,"message_type":"request","answer_ui":{
                    "schema":"attention-client.actions/1","actions":[{"id":"choice-1","label":"Ship it","kind":"value","value":"Ship it"}]
                }})
            };
            let revision = if request.line.starts_with("PUT ") {
                2
            } else {
                1
            };
            Some(FixtureResponse::json(json!({"rev":revision,"message":{
                "rev":revision,"item_id":"item","sender":"app:test","revision":revision,
                "message":content,"seen":false,"files":[]
            }})))
        });
        let fixture = CliFixture::new(&server, identity);
        let choices_path = fixture.0.join("choices.json");
        fs::write(&choices_path, r#"[{"id":"approve","label":"Ship it"}]"#).unwrap();
        let warning =
            "--reply is no longer needed with choices; this Server adds Other automatically";
        for choices in [
            vec!["--choice", "Ship it"],
            vec!["--choices-json", choices_path.to_str().unwrap()],
            vec![],
        ] {
            // A fresh send calls build_send_content twice; only one note may print.
            let mut args = vec![
                "send",
                "--sender-id",
                "app:test",
                "--type",
                "request",
                "--title",
                "Question",
                "--reply",
            ];
            args.extend(&choices);
            let output = fixture.run(&args);
            assert!(output.status.success(), "{output:?}");
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert_eq!(
                stderr.matches(warning).count(),
                usize::from(feature == Some(true) && !choices.is_empty()),
                "{stderr}"
            );
            let sent = sent.lock().unwrap();
            let actions = sent.last().unwrap()["answer_ui"]["actions"]
                .as_array()
                .unwrap();
            assert_eq!(
                actions
                    .iter()
                    .filter(|action| action["kind"] == "text")
                    .count(),
                1
            );
            assert_eq!(actions.last().unwrap()["label"], "Reply");
        }
        for replacement in [vec![], vec!["--choice", "Hold"]] {
            let mut args = vec![
                "revise",
                "--item-id",
                "item",
                "--base-revision",
                "1",
                "--title",
                "Retitled",
                "--reply",
            ];
            args.extend(replacement);
            let output = fixture.run(&args);
            assert!(output.status.success(), "{output:?}");
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert_eq!(
                stderr.matches(warning).count(),
                usize::from(feature == Some(true)),
                "{stderr}"
            );
            let sent = sent.lock().unwrap();
            let actions = sent.last().unwrap()["answer_ui"]["actions"]
                .as_array()
                .unwrap();
            assert_eq!(
                actions
                    .iter()
                    .filter(|action| action["kind"] == "text")
                    .count(),
                1
            );
            assert_eq!(actions.last().unwrap()["label"], "Reply");
        }
        let output = fixture.run(&["capabilities"]);
        assert!(output.status.success(), "{output:?}");
        let capabilities: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(capabilities["features"]["choice_notes"].as_bool(), feature);
    }
}

#[test]
fn progress_send_kind_and_legacy_forms_work_without_capability_discovery() {
    for kind_args in [&["--kind", "progress"][..], &[][..], &["--type", "fyi"][..]] {
        let (server, identity) = SlowServer::mutual_tls_respond_once(|request| {
            let sent: Value = serde_json::from_slice(&request.body).unwrap();
            Some(test_tls::FixtureResponse::json(json!({"rev":1,"message":{
                "rev":1,"item_id":"item","revision":1,"sender":sent["sender"],
                "session":sent["session"], "message":sent["message"],"seen":false,"files":[]
            }})))
        });
        let fixture = CliFixture::new(&server, identity);
        let key = Uuid::new_v4().to_string();
        let mut args = vec![
            "send",
            "--sender-id",
            "app:test",
            "--title",
            "Work",
            "--progress",
            "10",
            "--progress-stage",
            "Build",
            "--op-id",
            &key,
        ];
        args.extend_from_slice(kind_args);
        let result = fixture.run(&args);
        assert!(result.status.success(), "{result:?}");
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].line.trim_end(),
            "POST /v2/agent/messages HTTP/1.1"
        );
        assert!(
            !requests[0]
                .headers
                .iter()
                .any(|(name, _)| name == "harklight-features")
        );
        let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["message"]["message_type"], "fyi"); // Legacy wire compatibility.
        assert!(body["message"].get("message_kind").is_none());
        assert_eq!(body["message"]["progress"]["percent"], 10);
    }
}

#[test]
fn local_capabilities_needs_no_identity_or_server() {
    let root = std::env::temp_dir().join(format!("harklight-local-probe-{}", Uuid::new_v4()));
    let result = Command::new(env!("CARGO_BIN_EXE_harklight-agent"))
        .arg("--identity-dir")
        .arg(&root)
        .args(["capabilities", "--local"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let value: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["cli_features"]["progress_kind"], true);
    assert_eq!(value["progress_wire"], "legacy");
    assert!(!root.exists());
}

#[test]
fn progress_prepare_preserves_metadata_across_legacy_argv_with_same_operation() {
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![]);
    let fixture = CliFixture::new(&server, identity);
    let key = Uuid::new_v4().to_string();
    let mut outputs = Vec::new();
    for kind in ["progress", "fyi"] {
        let result = fixture.run(&[
            "send",
            "--prepare",
            "--op-id",
            &key,
            "--session",
            "new",
            "--sender-id",
            "app:test",
            "--title",
            "Work",
            "--type",
            kind,
            "--kind",
            "blocker",
            "--progress",
            "10",
            "--progress-stage",
            "Build",
        ]);
        assert!(result.status.success(), "{result:?}");
        outputs.push(serde_json::from_slice::<Value>(&result.stdout).unwrap());
    }
    assert_eq!(outputs[0], outputs[1]);
    assert_eq!(outputs[0]["kind"], "prepared");
    assert_eq!(outputs[0]["prepared"]["message"]["message_kind"], "blocker");
    assert!(!outputs[0]["session_handle"].is_null());
    assert!(server.requests().is_empty());
}

struct McpClient {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl McpClient {
    fn start(fixture: &CliFixture) -> Self {
        let mut command = fixture.command();
        command.arg("mcp");
        Self::spawn(command)
    }

    fn spawn(mut command: Command) -> Self {
        use std::process::Stdio;
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn exchange(&mut self, frame: Value) -> Value {
        use std::io::{BufRead, Write};
        writeln!(self.stdin, "{frame}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn finish(self) {
        let Self {
            mut child, stdin, ..
        } = self;
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn mcp_send_stages_inline_files_and_returns_the_hosted_result() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_respond_to(|request| {
        let line = request.line.trim_end();
        if line == "GET /v2/me HTTP/1.1" {
            return Some(FixtureResponse::json(
                json!({"features":{},"limits":{"upload_cap_bytes_per_file":"none"},
                       "principal":{"connection_name":"Work laptop"}}),
            ));
        }
        if line.starts_with("POST /v2/files") {
            assert_eq!(request.body, b"hello");
            return Some(FixtureResponse::json(json!({
                "file_id":"up-1","name":"note.txt","size":5,
                "sha256":hex::encode(Sha256::digest(b"hello")),
            })));
        }
        assert!(line.starts_with("POST /v2/agent/messages"), "{line}");
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        // The default sender is the connection's name from /v2/me.
        assert_eq!(body["sender"], "Work laptop");
        assert_eq!(body["file_ids"], json!(["up-1"]));
        assert_eq!(body["message"]["title"], "Notes");
        Some(FixtureResponse::json(json!({"rev":1,"message":{
            "rev":1,"item_id":"item-1","sender":body["sender"],"revision":1,
            "message":body["message"],"seen":false,"files":[],
        }})))
    });
    let fixture = CliFixture::new(&server, identity);
    let mut mcp = McpClient::start(&fixture);
    mcp.exchange(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Desk agent","version":"1"}}}));
    let op_id = Uuid::new_v4().to_string();
    let call = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
        "name":"send","arguments":{"title":"Notes","type":"fyi","op_id":op_id,
            "files":[{"name":"note.txt","content_base64":"aGVsbG8="}]}}});
    let result = mcp.exchange(call.clone());
    assert_eq!(result["result"].get("isError"), None, "{result}");
    let output = &result["result"]["structuredContent"];
    assert_eq!(output["op_id"], op_id.as_str());
    assert_eq!(output["message"]["item_id"], "item-1");
    // The identical call with the same op_id is the CLI's retry, not a conflict.
    let again = mcp.exchange(call);
    assert_eq!(again["result"].get("isError"), None, "{again}");
    assert_eq!(
        again["result"]["structuredContent"]["op_id"],
        op_id.as_str()
    );
    mcp.finish();
}

#[test]
fn mcp_serves_cli_commands_as_hosted_tools_over_stdio() {
    let (server, identity) = SlowServer::mutual_tls(
        r#"{"rev":12,"revision":{"request_revision":2,"message":{"title":"Old","created_at":10},"files":[]}}"#,
    );
    let fixture = CliFixture::new(&server, identity);
    let mut mcp = McpClient::start(&fixture);
    let mut exchange = |frame: Value| mcp.exchange(frame);

    let init = exchange(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "harklight");
    let tools = exchange(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 32);
    let result = exchange(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
        "name":"message_get","arguments":{"item_id":"opaque/item","revision":2}}}),
    );
    assert_eq!(result["id"], 3);
    assert_eq!(result["result"].get("isError"), None, "{result}");
    assert_eq!(
        result["result"]["structuredContent"]["revision"]["request_revision"],
        2
    );
    assert_eq!(
        server.request_line().trim_end(),
        "GET /v2/agent/messages/opaque%2Fitem/revisions/2 HTTP/1.1"
    );

    mcp.finish();
}

#[test]
fn search_and_messages_pass_text_limit_sender_and_message_filters() {
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        account_search_response(json!({"rev":3,"items":[]})),
        test_tls::FixtureResponse::json(json!({"rev":3,"messages":[]})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&["search", "--q", "deploy now", "--limit", "5"]);
    assert!(output.status.success(), "{output:?}");
    let output = fixture.run(&["messages", "--sender", "Coder", "--message-id", "m-1"]);
    assert!(output.status.success(), "{output:?}");
    let requests = server.requests();
    assert_eq!(
        requests[0].line.trim_end(),
        "GET /v2/search?q=deploy+now&limit=5 HTTP/1.1"
    );
    assert_eq!(
        requests[1].line.trim_end(),
        "GET /v2/agent/messages?sender=Coder&legacy_message_id=m-1 HTTP/1.1"
    );
}

#[test]
fn send_attaches_existing_uploads_before_its_own_files() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_respond_to(|request| {
        let line = request.line.trim_end();
        if line.starts_with("POST /v2/files") {
            return Some(FixtureResponse::json(json!({
                "file_id":"staged-1","name":"a.txt","size":2,
                "sha256":hex::encode(Sha256::digest(b"hi")),
            })));
        }
        assert!(line.starts_with("POST /v2/agent/messages"), "{line}");
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(body["file_ids"], json!(["up-1", "staged-1"]));
        Some(FixtureResponse::json(json!({"rev":1,"message":{
            "rev":1,"item_id":"item","sender":body["sender"],"revision":1,
            "message":body["message"],"seen":false,"files":[],
        }})))
    });
    let fixture = CliFixture::new(&server, identity);
    let file = fixture.0.join("a.txt");
    fs::write(&file, "hi").unwrap();
    let output = fixture.run(&[
        "send",
        "--sender-id",
        "app:test",
        "--type",
        "fyi",
        "--title",
        "Files",
        "--file-id",
        "up-1",
        "--file",
        file.to_str().unwrap(),
    ]);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn revise_replaces_choices_with_named_choices() {
    use test_tls::FixtureResponse;

    let current = json!({
        "title":"Pick","created_at":1,"message_type":"request",
        "answer_ui":{"schema":"attention-client.actions/1","actions":[
            {"id":"choice-1","label":"Old","kind":"value","value":"Old"}]},
    });
    let (server, identity) = SlowServer::mutual_tls_respond_to(move |request| {
        let line = request.line.trim_end();
        if line.starts_with("GET ") {
            return Some(FixtureResponse::json(json!({"rev":1,"message":{
                "rev":1,"item_id":"item","sender":"app:test","revision":1,
                "message":current,"seen":false,"files":[],
            }})));
        }
        assert!(line.starts_with("PUT /v2/agent/messages/item"), "{line}");
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(
            body["message"]["answer_ui"]["actions"],
            json!([
                {"id":"ship","label":"Ship it","kind":"value","value":"ship"},
                {"id":"reply","label":"Reply","kind":"text"},
            ])
        );
        Some(FixtureResponse::json(json!({"rev":2,"message":{
            "rev":2,"item_id":"item","sender":"app:test","revision":2,
            "message":body["message"],"seen":false,"files":[],
        }})))
    });
    let fixture = CliFixture::new(&server, identity);
    let choices = fixture.0.join("choices.json");
    fs::write(&choices, r#"[{"id":"ship","label":"Ship it"}]"#).unwrap();
    let output = fixture.run(&[
        "revise",
        "--item-id",
        "item",
        "--base-revision",
        "1",
        "--title",
        "Pick",
        "--choices-json",
        choices.to_str().unwrap(),
        "--reply",
    ]);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn file_upload_sends_the_given_content_type() {
    use test_tls::FixtureResponse;

    let (server, identity) = SlowServer::mutual_tls_respond_to(|request| {
        if request.line.starts_with("GET ") {
            return Some(FixtureResponse::json(
                json!({"features":{},"limits":{"upload_cap_bytes_per_file":"none"}}),
            ));
        }
        let content_type = request
            .headers
            .iter()
            .find(|(name, _)| name == "content-type")
            .map(|(_, value)| value.as_str());
        assert_eq!(content_type, Some("image/png"));
        Some(FixtureResponse::json(json!({
            "file_id":"up-1","name":"a.png","size":2,
            "sha256":hex::encode(Sha256::digest(b"hi")),
        })))
    });
    let fixture = CliFixture::new(&server, identity);
    let file = fixture.0.join("a.png");
    fs::write(&file, "hi").unwrap();
    let output = fixture.run(&[
        "file-upload",
        "--file",
        file.to_str().unwrap(),
        "--content-type",
        "image/png",
    ]);
    assert!(output.status.success(), "{output:?}");
}

fn person_write(fixture: &CliFixture, args: &[&str]) -> Value {
    let output = fixture.run(args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["kind"], "committed", "{result}");
    result
}

fn body_of(request: &test_tls::RecordedRequest) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

#[test]
fn inbox_reads_a_page_of_the_persons_items() {
    let (server, identity) =
        SlowServer::mutual_tls_sequence(vec![test_tls::FixtureResponse::json(
            json!({"rev":7,"items":[{"item_id":"i1"}],"counts":{"unresolved":1},"next_page":"p2"}),
        )]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&["inbox", "--limit", "5", "--page", "p1"]);
    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["items"][0]["item_id"], "i1");
    assert_eq!(result["next_page"], "p2");
    let line = server.request_line();
    assert!(line.starts_with("GET /v2/inbox?"), "{line}");
    assert!(
        line.contains("limit=5") && line.contains("page=p1"),
        "{line}"
    );
}

#[test]
fn answer_sends_each_answer_form_with_its_request_revision() {
    let answered = || {
        test_tls::FixtureResponse::json(
            json!({"rev":9,"item":{"item_id":"item","terminal":{"state":"answered"}}}),
        )
    };
    let result_path = std::env::temp_dir().join(format!("answer-result-{}.json", Uuid::new_v4()));
    let selections_path =
        std::env::temp_dir().join(format!("answer-selections-{}.json", Uuid::new_v4()));
    fs::write(&result_path, "null").unwrap();
    fs::write(&selections_path, r#"[{"input":"pick","action":"a"}]"#).unwrap();
    let result_arg = result_path.to_str().unwrap();
    let selections_arg = selections_path.to_str().unwrap();
    let base = ["answer", "--item-id", "item", "--request-revision", "3"];
    let cases: Vec<(Vec<&str>, Value)> = vec![
        (
            vec!["--choice", "approve", "--comment", "with a note"],
            json!({"request_revision":3,"choice":"approve","comment":"with a note"}),
        ),
        (
            vec!["--comment", "Written answer"],
            json!({"request_revision":3,"comment":"Written answer"}),
        ),
        (vec![], json!({"request_revision":3})),
    ];
    for (extra, expected) in cases {
        let (server, identity) = SlowServer::mutual_tls_sequence(vec![answered()]);
        let fixture = CliFixture::new(&server, identity);
        let mut args = base.to_vec();
        args.extend(extra);
        let result = person_write(&fixture, &args);
        assert_eq!(result["operation"], "answer");
        assert_eq!(result["response"]["item"]["item_id"], "item");
        let request = server.request();
        assert_eq!(
            request.line.trim_end(),
            "POST /v2/items/item/answer HTTP/1.1"
        );
        assert_eq!(body_of(&request), expected);
    }

    // A UI/1 result with selections checks features.ui1_selections first.
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        test_tls::FixtureResponse::json(json!({"features":{"ui1_selections":true}})),
        answered(),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let mut args = base.to_vec();
    args.extend([
        "--result-json",
        result_arg,
        "--selections-json",
        selections_arg,
    ]);
    person_write(&fixture, &args);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].line.starts_with("GET /v2/me "),
        "{}",
        requests[0].line
    );
    assert_eq!(
        body_of(&requests[1]),
        json!({"request_revision":3,"result":null,"selections":[{"input":"pick","action":"a"}]})
    );

    // Without the feature, selections are refused before any write.
    let (server, identity) =
        SlowServer::mutual_tls_sequence(vec![test_tls::FixtureResponse::json(
            json!({"features":{}}),
        )]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&args);
    assert_eq!(output.status.code(), Some(5), "{output:?}");
    let refusal: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(refusal["kind"], "unsupported");
    assert_eq!(refusal["feature"], "ui1_selections");
    assert_eq!(server.requests().len(), 1);

    let _ = fs::remove_file(result_path);
    let _ = fs::remove_file(selections_path);
}

#[test]
fn an_unknown_answer_outcome_retries_the_saved_request() {
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        test_tls::FixtureResponse::json(json!({"rev":9,"item":{"item_id":"other"}})),
        test_tls::FixtureResponse::json(json!({"rev":9,"item":{"item_id":"item"}})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let op_id = Uuid::new_v4().to_string();
    let output = fixture.run(&[
        "answer",
        "--item-id",
        "item",
        "--request-revision",
        "2",
        "--choice",
        "yes",
        "--op-id",
        &op_id,
    ]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let unknown: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(unknown["kind"], "outcome_unknown");
    let result = person_write(&fixture, &["retry", "--op-id", &op_id]);
    assert_eq!(result["op_id"], op_id);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(body_of(&requests[0]), body_of(&requests[1]));
    let key = |request: &test_tls::RecordedRequest| {
        request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("idempotency-key"))
            .map(|(_, value)| value.clone())
    };
    assert_eq!(key(&requests[0]).as_deref(), Some(op_id.as_str()));
    assert_eq!(key(&requests[1]).as_deref(), Some(op_id.as_str()));
}

#[test]
fn seen_dismiss_bulk_seen_and_person_reply_use_the_person_routes() {
    let (server, identity) =
        SlowServer::mutual_tls_sequence(vec![test_tls::FixtureResponse::json(
            json!({"rev":4,"item":{"item_id":"item"}}),
        )]);
    let fixture = CliFixture::new(&server, identity);
    person_write(&fixture, &["seen", "--item-id", "item"]);
    let request = server.request();
    assert_eq!(request.line.trim_end(), "POST /v2/items/item/seen HTTP/1.1");
    assert_eq!(body_of(&request), json!({}));

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        test_tls::FixtureResponse::json(json!({"features":{"progress_dismissal":true}})),
        test_tls::FixtureResponse::json(
            json!({"rev":5,"item":{"item_id":"item","progress_dismissed":true}}),
        ),
    ]);
    let fixture = CliFixture::new(&server, identity);
    person_write(
        &fixture,
        &["dismiss", "--item-id", "item", "--request-revision", "2"],
    );
    let requests = server.requests();
    assert_eq!(
        requests[1].line.trim_end(),
        "POST /v2/items/item/dismiss HTTP/1.1"
    );
    assert_eq!(body_of(&requests[1]), json!({"request_revision":2}));

    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        test_tls::FixtureResponse::json(json!({"features":{"bulk_seen":true}})),
        test_tls::FixtureResponse::json(json!({"results":[
            {"item_id":"i:1","request_revision":4,"outcome":"marked"},
            {"item_id":"i2","request_revision":1,"outcome":"stale"}
        ]})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let result = person_write(
        &fixture,
        &["bulk-seen", "--item", "i:1:4", "--item", "i2:1"],
    );
    assert_eq!(result["response"]["results"][1]["outcome"], "stale");
    let requests = server.requests();
    assert_eq!(requests[1].line.trim_end(), "POST /v2/items/seen HTTP/1.1");
    assert_eq!(
        body_of(&requests[1]),
        json!({"items":[{"item_id":"i:1","request_revision":4},{"item_id":"i2","request_revision":1}]})
    );

    let (server, identity) =
        SlowServer::mutual_tls_sequence(vec![test_tls::FixtureResponse::json(
            json!({"rev":6,"entry":{"entry_id":"e1","item_id":"item","rev":6,"position":3,
            "request_revision":1,"kind":"reply","author":"person","text":"Thanks"}}),
        )]);
    let fixture = CliFixture::new(&server, identity);
    person_write(
        &fixture,
        &["person-reply", "--item-id", "item", "--text", "Thanks"],
    );
    let request = server.request();
    assert_eq!(
        request.line.trim_end(),
        "POST /v2/items/item/replies HTTP/1.1"
    );
    assert_eq!(body_of(&request), json!({"text":"Thanks"}));
}

#[test]
fn a_person_reply_answered_as_the_agent_is_an_unknown_outcome() {
    let (server, identity) =
        SlowServer::mutual_tls_sequence(vec![test_tls::FixtureResponse::json(
            json!({"rev":6,"entry":{"entry_id":"e1","item_id":"item","rev":6,"position":3,
            "request_revision":1,"kind":"reply","author":"origin","text":"Thanks"}}),
        )]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&["person-reply", "--item-id", "item", "--text", "Thanks"]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
}

#[test]
fn bulk_seen_is_refused_when_the_server_does_not_advertise_it() {
    let (server, identity) =
        SlowServer::mutual_tls_sequence(vec![test_tls::FixtureResponse::json(
            json!({"features":{"bulk_seen":false}}),
        )]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&["bulk-seen", "--item", "i1:2"]);
    assert_eq!(output.status.code(), Some(5), "{output:?}");
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn item_get_reads_the_person_view_with_entries() {
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        test_tls::FixtureResponse::json(json!({"rev":3,"item":{"item_id":"i1"}})),
        test_tls::FixtureResponse::json(json!({"rev":3,"entries":[],"older":false})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    let output = fixture.run(&["item-get", "--item-id", "i1", "--entries", "--limit", "5"]);
    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["item"]["item"]["item_id"], "i1");
    assert_eq!(result["entries"]["older"], false);
    let requests = server.requests();
    assert_eq!(requests[0].line.trim_end(), "GET /v2/items/i1 HTTP/1.1");
    assert_eq!(
        requests[1].line.trim_end(),
        "GET /v2/items/i1/entries?limit=5 HTTP/1.1"
    );
}

#[test]
fn answer_and_seen_resolve_a_sender_and_message_and_carry_a_revision() {
    let (server, identity) = SlowServer::mutual_tls_sequence(vec![
        account_search_response(json!({"rev":2,"items":[{
            "item_id":"found","rev":2,"sender":"Coder","message":{"message_id":"m1"}
        }]})),
        test_tls::FixtureResponse::json(json!({"rev":4,"item":{"item_id":"found"}})),
    ]);
    let fixture = CliFixture::new(&server, identity);
    person_write(
        &fixture,
        &[
            "answer",
            "--sender-id",
            "Coder",
            "--message-id",
            "m1",
            "--request-revision",
            "2",
            "--choice",
            "ok",
        ],
    );
    let requests = server.requests();
    assert!(
        requests[0].line.starts_with("GET /v2/search?"),
        "{}",
        requests[0].line
    );
    assert_eq!(
        requests[1].line.trim_end(),
        "POST /v2/items/found/answer HTTP/1.1"
    );

    let (server, identity) =
        SlowServer::mutual_tls_sequence(vec![test_tls::FixtureResponse::json(
            json!({"rev":4,"item":{"item_id":"shared_x"}}),
        )]);
    let fixture = CliFixture::new(&server, identity);
    person_write(
        &fixture,
        &["seen", "--item-id", "shared_x", "--request-revision", "3"],
    );
    assert_eq!(body_of(&server.request()), json!({"request_revision":3}));
}

/// A command with HOME and the platform data and state directories inside
/// `root`, and no connection settings of its own.
fn home_cli(root: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_harklight-agent"));
    command
        .env("HOME", root)
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state-home"));
    for name in [
        "CODEX_HOME",
        "HARKLIGHT_IDENTITY_DIR",
        "HARKLIGHT_CA_FILE",
        "HARKLIGHT_DEVICE_PORT",
        "HARKLIGHT_AGENT_STATE_DIR",
        "HARKLIGHT_ACCOUNT",
    ] {
        command.env_remove(name);
    }
    command
}

/// Where a named account's identity lives under `root` as HOME.
fn account_dir(root: &std::path::Path, name: &str) -> PathBuf {
    #[cfg(target_os = "macos")]
    let accounts = root.join("Library/Application Support/Harklight/Agent/accounts");
    #[cfg(target_os = "linux")]
    let accounts = root.join("data/harklight-agent/accounts");
    accounts.join(name).join("identity")
}

/// The default state root under `root` as HOME.
fn default_state_root(root: &std::path::Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    return root.join("Library/Application Support/Harklight/Agent");
    #[cfg(target_os = "linux")]
    return root.join("state-home/harklight-agent");
}

/// A named account holding a copy of the fixture's identity under its own
/// device ID, saved the way setup saves an invitation enrollment.
fn named_account(fixture: &CliFixture, name: &str, device: &str) -> PathBuf {
    let directory = account_dir(&fixture.0, name);
    fs::create_dir_all(&directory).unwrap();
    for file in ["identity.key", "identity.pem", "server.json"] {
        fs::copy(fixture.0.join("identity").join(file), directory.join(file)).unwrap();
    }
    fs::copy(
        fixture.0.join("ca.pem"),
        directory.join("invitation-ca.pem"),
    )
    .unwrap();
    fs::write(
        directory.join("enrollment.json"),
        json!({"device_id":device}).to_string(),
    )
    .unwrap();
    directory
}

fn directory_snapshot(directory: &std::path::Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let bytes = fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect();
    files.sort();
    files
}

#[test]
fn setup_adds_an_account_beside_an_existing_connection() {
    let server = answering_setup_server();
    let root = std::env::temp_dir().join(format!("harklight-accounts-{}", Uuid::new_v4()));
    let _cleanup = CliFixture(root.clone());
    fs::create_dir(&root).unwrap();
    let link = setup_link(&server);

    // An existing connection named by inherited settings, as a gateway's
    // environment names its own, and a skill setup did not install.
    let existing = root.join("existing-identity");
    fs::create_dir(&existing).unwrap();
    fs::write(
        existing.join("enrollment.json"),
        r#"{"device_id":"existing"}"#,
    )
    .unwrap();
    fs::write(existing.join("server.json"), "{}").unwrap();
    let before = directory_snapshot(&existing);
    let custom = root.join(".claude/skills/harklight/SKILL.md");
    fs::create_dir_all(custom.parent().unwrap()).unwrap();
    fs::write(&custom, "skill for the existing connection").unwrap();
    let inherited_state = root.join("existing-state");

    let with_existing = || {
        let mut command = home_cli(&root);
        command
            .env("HARKLIGHT_IDENTITY_DIR", &existing)
            .env("HARKLIGHT_CA_FILE", root.join("existing-ca.pem"))
            .env("HARKLIGHT_DEVICE_PORT", "1")
            .env("HARKLIGHT_AGENT_STATE_DIR", &inherited_state);
        command
    };
    let setup = || with_existing().arg("setup").arg(&link).output().unwrap();
    let first = setup();
    assert!(first.status.success(), "{first:?}");
    let stdout = String::from_utf8(first.stdout).unwrap();
    assert!(stdout.contains("as the account \"localhost\""), "{stdout}");
    assert!(stdout.contains("Account name: localhost"), "{stdout}");
    assert!(stdout.contains("adding `--account localhost`"), "{stdout}");
    assert!(
        stdout.contains("For: Harklight Server at localhost"),
        "{stdout}"
    );
    assert!(stdout.contains("Answer: Ready\nConnected."), "{stdout}");
    assert!(stdout.contains(r#""harklight": {"args":["#), "{stdout}");
    assert!(stdout.contains("Left the Harklight skill at"), "{stdout}");
    assert!(
        account_dir(&root, "localhost")
            .join("enrollment.json")
            .is_file()
    );
    assert_eq!(directory_snapshot(&existing), before);
    assert_eq!(
        fs::read_to_string(&custom).unwrap(),
        "skill for the existing connection"
    );
    assert_eq!(
        fs::read_dir(root.join(".claude/skills")).unwrap().count(),
        1
    );
    assert!(!inherited_state.exists());
    assert!(default_state_root(&root).is_dir());

    // Another invitation on the same computer becomes another account; the
    // earlier account and the existing connection are unchanged.
    let second = setup();
    assert!(second.status.success(), "{second:?}");
    let stdout = String::from_utf8(second.stdout).unwrap();
    assert!(
        stdout.contains("as the account \"localhost-2\""),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            "Accounts on this computer (`harklight-agent accounts`):\n  default: Harklight\n  localhost: Harklight Server at localhost\n  localhost-2: Harklight Server at localhost (this one)\n"
        ),
        "{stdout}"
    );
    assert_eq!(directory_snapshot(&existing), before);
    assert_eq!(
        fs::read_to_string(&custom).unwrap(),
        "skill for the existing connection"
    );

    // Agents list the accounts and what each is for.
    let listed = with_existing().arg("accounts").output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(
        listed,
        json!({"accounts":[
            {"account":"default","default":true,"purpose":"Harklight","server":null,
                "state":"connected","use":"harklight-agent --account default <command>"},
            {"account":"localhost","default":false,"purpose":"Harklight Server at localhost",
                "server":"localhost","state":"connected",
                "use":"harklight-agent --account localhost <command>"},
            {"account":"localhost-2","default":false,"purpose":"Harklight Server at localhost",
                "server":"localhost","state":"connected",
                "use":"harklight-agent --account localhost-2 <command>"},
        ]})
    );

    // A request still waiting for approval, made with another invitation to
    // the same Server, keeps its name; the new invitation gets the next one
    // and is used.
    let waiting = account_dir(&root, "localhost-3");
    fs::create_dir_all(&waiting).unwrap();
    fs::write(
        waiting.join("server.json"),
        r#"{"device_url":"https://localhost/"}"#,
    )
    .unwrap();
    fs::write(
        waiting.join("invitation-enrollment.json"),
        r#"{"person_id":"person","label":null,"invite_token":"another-invitation","status_secret":"secret"}"#,
    )
    .unwrap();
    let waiting_before = directory_snapshot(&waiting);
    let third = setup();
    assert!(third.status.success(), "{third:?}");
    let stdout = String::from_utf8(third.stdout).unwrap();
    assert!(
        stdout.contains("as the account \"localhost-4\""),
        "{stdout}"
    );
    assert!(stdout.contains("Answer: Ready\nConnected."), "{stdout}");
    assert_eq!(directory_snapshot(&waiting), waiting_before);

    // The MCP entry names the command as it was run, through a link, and the
    // account alone, without the first connection's settings from the
    // environment.
    let linked = root.join("bin/harklight-agent");
    fs::create_dir_all(linked.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_harklight-agent"), &linked).unwrap();
    let mut via_link = Command::new(&linked);
    let template = with_existing();
    for (key, value) in template.get_envs() {
        match value {
            Some(value) => via_link.env(key, value),
            None => via_link.env_remove(key),
        };
    }
    let output = via_link
        .args(["--account", "localhost", "setup"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let entry = format!(
        r#""harklight": {{"args":["--account","localhost","mcp"],"command":"{}"}}"#,
        linked.display()
    );
    assert!(stdout.contains(&entry), "{stdout}");

    // Without HOME there is nowhere to add an account: setup says so.
    let output = with_existing()
        .env_remove("HOME")
        .env_remove("XDG_DATA_HOME")
        .arg("setup")
        .arg(&link)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("HOME is not set"),
        "{output:?}"
    );
}

#[test]
fn setup_resumes_a_waiting_account_for_the_same_invitation() {
    use std::{
        collections::HashSet,
        io::{BufRead, BufReader},
        process::Stdio,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };

    // Requests wait until `approve` is set; status secrets in `expired`
    // have ended.
    let approve = Arc::new(AtomicBool::new(false));
    let expired = Arc::new(Mutex::new(HashSet::<String>::new()));
    let enrolls = Arc::new(AtomicUsize::new(0));
    let server = answering_setup_server_with(
        {
            let (approve, expired) = (approve.clone(), expired.clone());
            move |secret| {
                if expired.lock().unwrap().contains(secret) {
                    json!({"state":"expired"})
                } else if approve.load(Ordering::SeqCst) {
                    json!({"state":"approved","person_id":"person","device_id":"device"})
                } else {
                    json!({"state":"pending"})
                }
            }
        },
        enrolls.clone(),
    );
    let root = std::env::temp_dir().join(format!("harklight-resume-{}", Uuid::new_v4()));
    let _cleanup = CliFixture(root.clone());
    fs::create_dir(&root).unwrap();
    let existing = root.join("existing-identity");
    fs::create_dir(&existing).unwrap();
    fs::write(
        existing.join("enrollment.json"),
        r#"{"device_id":"existing"}"#,
    )
    .unwrap();
    let setup = |link: &str| {
        let mut command = home_cli(&root);
        command
            .env("HARKLIGHT_IDENTITY_DIR", &existing)
            .arg("setup")
            .arg(link);
        command
    };
    // Start setup and interrupt it once it shows the approval code.
    let interrupted = |link: &str| {
        let mut child = setup(link).stdout(Stdio::piped()).spawn().unwrap();
        let mut shown = String::new();
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            shown.push_str(&line);
            shown.push('\n');
            if line.contains("Code on device") {
                break;
            }
        }
        child.kill().unwrap();
        child.wait().unwrap();
        shown
    };

    let first = setup_link_with_token(&server, "first-invitation");
    let shown = interrupted(&first);
    assert!(shown.contains("as the account \"localhost\""), "{shown}");
    assert!(
        !account_dir(&root, "localhost")
            .join("enrollment.json")
            .exists()
    );

    // The same invitation again resumes the waiting request instead of
    // making another.
    approve.store(true, Ordering::SeqCst);
    let output = setup(&first).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("as the account \"localhost\""), "{stdout}");
    assert!(stdout.contains("ABCDEFG234"), "{stdout}");
    assert!(stdout.contains("Connected."), "{stdout}");
    assert_eq!(enrolls.load(Ordering::SeqCst), 1);
    assert!(
        account_dir(&root, "localhost")
            .join("enrollment.json")
            .is_file()
    );
    assert!(!account_dir(&root, "localhost-2").exists());

    // A waiting request that has ended gives way: setup starts again with
    // the same invitation under the same name.
    approve.store(false, Ordering::SeqCst);
    let second = setup_link_with_token(&server, "second-invitation");
    let shown = interrupted(&second);
    assert!(shown.contains("as the account \"localhost-2\""), "{shown}");
    // The Server reports the waiting request's status as ended.
    let pending: Value = serde_json::from_slice(
        &fs::read(account_dir(&root, "localhost-2").join("pending.json")).unwrap(),
    )
    .unwrap();
    expired
        .lock()
        .unwrap()
        .insert(pending["status_secret"].as_str().unwrap().to_owned());
    approve.store(true, Ordering::SeqCst);
    let output = setup(&second).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("as the account \"localhost-2\""),
        "{stdout}"
    );
    assert!(
        stdout
            .contains("The earlier request with this invitation ended (expired). Starting again."),
        "{stdout}"
    );
    assert!(stdout.contains("Connected."), "{stdout}");
    assert_eq!(enrolls.load(Ordering::SeqCst), 3);
    assert!(
        account_dir(&root, "localhost-2")
            .join("enrollment.json")
            .is_file()
    );
    assert!(!account_dir(&root, "localhost-3").exists());
}

#[test]
fn named_accounts_follow_the_command_line_then_the_environment() {
    let (server, identity) = SlowServer::mutual_tls_sequence(Vec::new());
    let fixture = CliFixture::new(&server, identity);
    let account = named_account(&fixture, "work", "named");
    let env_identity = fixture.0.join("identity");
    let custom = fixture.0.join(".claude/skills/harklight/SKILL.md");
    fs::create_dir_all(custom.parent().unwrap()).unwrap();
    fs::write(&custom, "skill setup did not install").unwrap();

    let device = |output: Output| {
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        stdout
            .lines()
            .find_map(|line| line.strip_prefix("Device: "))
            .unwrap()
            .to_owned()
    };
    let with_env_identity = || {
        let mut command = home_cli(&fixture.0);
        command
            .env("HARKLIGHT_IDENTITY_DIR", &env_identity)
            .env("HARKLIGHT_CA_FILE", fixture.0.join("ca.pem"));
        command
    };
    // An identity directory in the environment wins over HARKLIGHT_ACCOUNT.
    let output = with_env_identity()
        .env("HARKLIGHT_ACCOUNT", "work")
        .arg("setup")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Left the Harklight skill"));
    assert!(
        stdout.contains("This connection belongs to the system that uses"),
        "{stdout}"
    );
    assert!(
        stdout.contains("setup --account claude-code --label 'Claude Code on <computer>'"),
        "{stdout}"
    );
    assert!(!stdout.contains("Account name:"), "{stdout}");
    assert!(!stdout.contains("mcpServers"), "{stdout}");
    assert_eq!(device(output), "fixture");
    assert_eq!(
        fs::read_to_string(&custom).unwrap(),
        "skill setup did not install"
    );
    assert_eq!(
        fs::read_dir(fixture.0.join(".claude/skills"))
            .unwrap()
            .count(),
        1
    );
    // --account on the command line wins, and inherited settings for the other
    // identity do not apply to the account.
    let output = with_env_identity()
        .env("HARKLIGHT_DEVICE_PORT", "1")
        .args(["--account", "work", "setup"])
        .output()
        .unwrap();
    assert_eq!(device(output), "named");
    let output = home_cli(&fixture.0)
        .env("HARKLIGHT_ACCOUNT", "work")
        .arg("setup")
        .output()
        .unwrap();
    assert_eq!(device(output), "named");

    // The account keeps its journal in the default state root, not in an
    // inherited state directory.
    let inherited_state = fixture.0.join("inherited-state");
    let output = with_env_identity()
        .env("HARKLIGHT_AGENT_STATE_DIR", &inherited_state)
        .args(["--account", "work", "journal-id"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(!inherited_state.exists());
    assert!(
        default_state_root(&fixture.0)
            .join(hex::encode(Sha256::digest(b"named")))
            .is_dir()
    );

    for (args, account_env, message) in [
        (
            &[
                "--account",
                "work",
                "--identity-dir",
                "/elsewhere",
                "journal-id",
            ][..],
            None,
            "either --account or --identity-dir",
        ),
        (
            &["--account", "personal", "journal-id"][..],
            None,
            "no Harklight account named \"personal\" on this computer. Named accounts: work.",
        ),
        (&["journal-id"][..], Some("a/b"), "not a valid account name"),
    ] {
        let mut command = home_cli(&fixture.0);
        if let Some(name) = account_env {
            command.env("HARKLIGHT_ACCOUNT", name);
        }
        let output = command.args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(message),
            "{output:?}"
        );
    }

    // What an account is for can be changed, and HARKLIGHT_ACCOUNT makes it
    // the default for commands.
    let output = home_cli(&fixture.0)
        .args([
            "--account",
            "work",
            "setup",
            "--purpose",
            "Questions about the team's work",
        ])
        .output()
        .unwrap();
    assert_eq!(device(output), "named");
    let listed = home_cli(&fixture.0)
        .env("HARKLIGHT_ACCOUNT", "work")
        .arg("accounts")
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    let work = listed["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|account| account["account"] == "work")
        .unwrap();
    assert_eq!(work["default"], true);
    assert_eq!(work["purpose"], "Questions about the team's work");

    // The first connection is the account named `default`, reachable by name
    // where HARKLIGHT_ACCOUNT chooses another account.
    #[cfg(target_os = "macos")]
    let first = default_state_root(&fixture.0).join("identity");
    #[cfg(target_os = "linux")]
    let first = fixture.0.join("data/harklight-agent/identity");
    fs::create_dir_all(&first).unwrap();
    for file in ["identity.key", "identity.pem", "server.json"] {
        fs::copy(env_identity.join(file), first.join(file)).unwrap();
    }
    fs::copy(fixture.0.join("ca.pem"), first.join("invitation-ca.pem")).unwrap();
    fs::write(first.join("enrollment.json"), r#"{"device_id":"first"}"#).unwrap();
    let output = home_cli(&fixture.0)
        .env("HARKLIGHT_ACCOUNT", "work")
        .args(["--account", "default", "setup"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Account name: default"),
        "{output:?}"
    );
    assert_eq!(device(output), "first");
    let listed = home_cli(&fixture.0)
        .env("HARKLIGHT_ACCOUNT", "work")
        .arg("accounts")
        .output()
        .unwrap();
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed["accounts"][0]["account"], "default");
    assert_eq!(listed["accounts"][0]["default"], false);
    assert_eq!(
        listed["accounts"][0]["use"],
        "harklight-agent --account default <command>"
    );

    // A name that needs quoting is quoted in the listing.
    named_account(&fixture, "two words", "spaced");
    let listed = home_cli(&fixture.0).arg("accounts").output().unwrap();
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    let spaced = listed["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|account| account["account"] == "two words")
        .unwrap();
    assert_eq!(
        spaced["use"],
        "harklight-agent --account 'two words' <command>"
    );

    // Setup never takes over an account that is already set up.
    let before = directory_snapshot(&account);
    let output = home_cli(&fixture.0)
        .args(["--account", "work", "setup"])
        .arg(setup_link(&server))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("already set up"));
    assert_eq!(directory_snapshot(&account), before);
    assert!(server.requests().is_empty());
}

#[test]
fn commands_with_only_named_accounts_say_how_to_choose_one() {
    let (server, identity) = SlowServer::mutual_tls_sequence(Vec::new());
    let fixture = CliFixture::new(&server, identity);
    named_account(&fixture, "claude-code", "named");
    named_account(&fixture, "codex", "other");

    let output = home_cli(&fixture.0).arg("messages").output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(
            "There is no default Harklight connection on this computer. Pass --account <name>. Accounts: claude-code, codex."
        ),
        "{output:?}"
    );
    assert!(server.requests().is_empty());
}

#[test]
fn mcp_tools_take_an_account_and_run_on_that_account() {
    let body = json!({"rev":12,"revision":{"request_revision":2,"message":{"title":"Old","created_at":10},"files":[]}});
    let (server, identity) = SlowServer::mutual_tls_sequence(
        (0..3)
            .map(|_| test_tls::FixtureResponse::json(body.clone()))
            .collect(),
    );
    let fixture = CliFixture::new(&server, identity);
    named_account(&fixture, "work", "named");
    // The server's first connection is given on the command line. Inherited
    // settings for another connection must not reach a call for the named
    // account.
    let mut command = home_cli(&fixture.0);
    command
        .env("HARKLIGHT_IDENTITY_DIR", fixture.0.join("other-identity"))
        .env("HARKLIGHT_CA_FILE", fixture.0.join("other-ca.pem"))
        .arg("--identity-dir")
        .arg(fixture.0.join("identity"))
        .arg("--ca-file")
        .arg(fixture.0.join("ca.pem"))
        .arg("mcp");
    let mut mcp = McpClient::spawn(command);
    let init = mcp.exchange(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}));
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("account"),
        "{init}"
    );
    let tools = mcp.exchange(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    for tool in tools["result"]["tools"].as_array().unwrap() {
        let account = &tool["inputSchema"]["properties"]["account"];
        assert_eq!(account["type"], "string", "{tool}");
        let description = account["description"].as_str().unwrap();
        assert!(
            description.contains(&format!(
                "default: Harklight Server at {TLS_NAME} (used when account is omitted); work: Harklight Server at "
            )),
            "{account}"
        );
    }
    // An empty account is the same as none; `work` and `default` name the
    // accounts.
    for (id, account) in [(3, json!("")), (4, json!("work")), (5, json!("default"))] {
        let result = mcp.exchange(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
            "name":"message_get","arguments":{"item_id":"opaque/item","revision":2,"account":account}}}));
        assert_eq!(result["result"].get("isError"), None, "{account}: {result}");
    }
    let unknown = mcp.exchange(
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{
        "name":"message_get","arguments":{"item_id":"opaque/item","account":"personal"}}}),
    );
    assert_eq!(unknown["result"]["isError"], true, "{unknown}");
    mcp.finish();
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for request in requests {
        assert_eq!(
            request.line.trim_end(),
            "GET /v2/agent/messages/opaque%2Fitem/revisions/2 HTTP/1.1"
        );
    }
}

#[test]
fn journal_stays_in_use_when_an_older_agent_adds_its_database() {
    let (server, identity) = SlowServer::mutual_tls_sequence(Vec::new());
    let fixture = CliFixture::new(&server, identity);
    let first = fixture.run(&["journal-id"]);
    assert!(first.status.success(), "{first:?}");
    let journal = fixture
        .0
        .join("state")
        .join(hex::encode(Sha256::digest(b"fixture")));
    assert!(journal.join("journal.sqlite3").is_file());
    // Agent 0.2.6 and older open origin-feed.sqlite3 in the same directory.
    fs::write(journal.join("origin-feed.sqlite3"), b"").unwrap();
    let second = fixture.run(&["journal-id"]);
    assert!(second.status.success(), "{second:?}");
    assert_eq!(first.stdout, second.stdout);
    assert!(server.requests().is_empty());
}
