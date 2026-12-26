use std::{collections::VecDeque, ffi::OsString, sync::atomic::AtomicBool, time::Duration};

use serde_json::{Value, json};

use super::*;

#[derive(Default)]
struct Fake {
    runs: Mutex<VecDeque<Run>>,
}

impl Fake {
    fn with(runs: Vec<Run>) -> Self {
        Self {
            runs: Mutex::new(runs.into()),
        }
    }
}

impl Runner for Fake {
    fn run(&self, _: &[OsString], _: &Wait<'_>) -> Run {
        self.runs
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected CLI call")
    }
}

/// A Server that doesn't report the connection name.
fn unnamed() -> ConnectionName {
    Box::new(|_| Ok(None))
}

fn call(server: &Server<Fake>, name: &str, arguments: Value) -> Value {
    let cancel = AtomicBool::new(false);
    server.call_tool(name, arguments.as_object().unwrap(), &cancel, &|| {})
}

#[test]
fn protocol_errors_follow_json_rpc() {
    let server = Server::new(Fake::default(), unnamed());
    let reply = |frame| match server.handle(frame) {
        Action::Reply(reply) => reply,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        reply(json!({"jsonrpc":"2.0","id":1,"method":"nope"}))["error"]["code"],
        -32601
    );
    assert_eq!(
        reply(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"nope"}}))["error"]
            ["code"],
        -32602
    );
    assert_eq!(
        reply(json!({"id":1,"method":"ping"}))["error"]["code"],
        -32600
    );
    assert_eq!(
        reply(json!({"jsonrpc":"2.0","id":7,"method":"ping"}))["result"],
        json!({})
    );
    assert_eq!(
        server.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
        Action::Ignore
    );
    assert_eq!(
        server.handle(
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":4}})
        ),
        Action::Cancel(json!(4))
    );
    match server.handle(json!({
        "jsonrpc":"2.0","id":"a","method":"tools/call",
        "params":{"name":"listen","arguments":{"session":"s"},"_meta":{"progressToken":"t"}}
    })) {
        Action::Call {
            id,
            name,
            progress_token,
            ..
        } => {
            assert_eq!(
                (id, name.as_str(), progress_token),
                (json!("a"), "listen", Some(json!("t")))
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn bad_inputs_are_refused_before_running() {
    let server = Server::new(Fake::default(), unnamed());
    let result = call(
        &server,
        "listen",
        json!({"session":"s","timeout_seconds":4000}),
    );
    assert_eq!(result["structuredContent"]["field"], "timeout_seconds");
    let result = call(
        &server,
        "file_upload",
        json!({"name":"../x","content_base64":"aA=="}),
    );
    assert_eq!(result["structuredContent"]["field"], "name");
    let result = call(
        &server,
        "reply",
        json!({"item_id":"i","files":[{"name":"a","content_base64":"%%"}]}),
    );
    assert_eq!(
        result["structuredContent"]["field"],
        "files[0].content_base64"
    );
}

#[test]
fn cli_refusals_and_unknown_outcomes_become_tool_errors() {
    let server = Server::new(
        Fake::with(vec![
            Run {
                stdout: vec![json!({
                    "kind":"refused","operation":"reply","op_id":"k","status":409,
                    "error":"chat_closed","request_id":"r",
                })],
                stderr: "Chat is closed.\n".into(),
                code: Some(2),
                ..Run::default()
            },
            Run {
                stdout: vec![json!({"kind":"outcome_unknown","operation":"lifecycle","op_id":"k"})],
                stderr: "connection reset".into(),
                code: Some(7),
                ..Run::default()
            },
        ]),
        unnamed(),
    );
    let result = call(&server, "reply", json!({"item_id":"i","body":"hi"}));
    assert_eq!(
        result["structuredContent"],
        json!({"op_id":"k","status":409,"error":"chat_closed","request_id":"r",
               "retryable":false,"message":"Chat is closed."})
    );
    let result = call(
        &server,
        "lifecycle",
        json!({"item_id":"i","action":"cleared"}),
    );
    assert_eq!(result["structuredContent"]["error"], "outcome_unknown");
    assert_eq!(result["structuredContent"]["retryable"], true);
}

#[cfg(unix)]
mod cli_runner {
    use super::*;

    fn shell(script: &str) -> CliRunner {
        CliRunner::new(
            "/bin/sh".into(),
            vec!["-c".into(), script.into(), "sh".into()],
        )
    }

    fn wait(runner: &CliRunner, timeout: Option<Duration>) -> Run {
        let cancel = AtomicBool::new(false);
        runner.run(
            &[],
            &Wait {
                timeout,
                cancel: &cancel,
                heartbeat: &|| {},
            },
        )
    }

    #[test]
    fn stops_an_idle_listener_at_its_deadline() {
        let runner = shell(r#"echo '{"kind":"caught_up","rev":3}'; sleep 30; true"#);
        let started = Instant::now();
        let run = wait(&runner, Some(Duration::from_millis(300)));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(run.timed_out);
        assert_eq!(run.stdout, [json!({"kind":"caught_up","rev":3})]);
    }

    #[test]
    fn keeps_a_listener_that_delivered_a_change() {
        let runner = shell(
            r#"echo '{"kind":"caught_up","rev":3}'; echo '{"kind":"entry","rev":4,"data":{}}'; sleep 1; echo done >&2; exit 0"#,
        );
        let run = wait(&runner, Some(Duration::from_millis(100)));
        assert!(!run.timed_out);
        assert_eq!(run.code, Some(0));
        assert_eq!(run.stdout.len(), 2);
        assert_eq!(run.stderr.trim(), "done");
    }

    #[test]
    fn cancellation_stops_the_command() {
        let runner = shell("sleep 30; true");
        let cancel = AtomicBool::new(true);
        let started = Instant::now();
        let run = runner.run(
            &[],
            &Wait {
                timeout: None,
                cancel: &cancel,
                heartbeat: &|| {},
            },
        );
        assert!(run.cancelled);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
