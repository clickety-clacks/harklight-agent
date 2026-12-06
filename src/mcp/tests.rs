use std::{collections::VecDeque, ffi::OsString, sync::atomic::AtomicBool, time::Duration};

use serde_json::{Value, json};

use super::*;

/// Records each command line and answers with scripted runs.
#[derive(Default)]
struct Fake {
    runs: Mutex<VecDeque<Run>>,
    /// Each run's arguments with `--flag=value` split into flag and value.
    calls: Mutex<Vec<(Vec<String>, Option<Duration>)>>,
    raw: Mutex<Vec<Vec<String>>>,
}

impl Fake {
    fn with(runs: Vec<Run>) -> Self {
        Self {
            runs: Mutex::new(runs.into()),
            calls: Mutex::default(),
            raw: Mutex::default(),
        }
    }

    fn argv(&self) -> Vec<Vec<String>> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(argv, _)| argv.clone())
            .collect()
    }
}

impl Runner for Fake {
    fn run(&self, args: &[OsString], wait: &Wait<'_>) -> Run {
        let argv: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        // Staged files are gone after the call; capture their content now.
        let mut recorded = Vec::new();
        for arg in &argv {
            let Some((flag, value)) = arg.split_once('=').filter(|_| arg.starts_with("--")) else {
                recorded.push(arg.clone());
                continue;
            };
            recorded.extend([flag.to_owned(), value.to_owned()]);
            if [
                "--file",
                "--answer-ui",
                "--choices-json",
                "--message-json",
                "--result-json",
                "--selections-json",
            ]
            .contains(&flag)
            {
                let content = std::fs::read_to_string(value).unwrap_or_default();
                recorded.push(format!("<content:{content}>"));
            }
        }
        self.raw.lock().unwrap().push(argv);
        self.calls.lock().unwrap().push((recorded, wait.timeout));
        self.runs.lock().unwrap().pop_front().unwrap_or_default()
    }
}

/// A Server that doesn't report the connection name.
fn unnamed() -> ConnectionName {
    Box::new(|| Ok(None))
}

const OP: &str = "3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4";

fn ok(lines: Vec<Value>) -> Run {
    Run {
        stdout: lines,
        code: Some(0),
        ..Run::default()
    }
}

fn call(server: &Server<Fake>, name: &str, arguments: Value) -> Value {
    let cancel = AtomicBool::new(false);
    server.call_tool(name, arguments.as_object().unwrap(), &cancel, &|| {})
}

fn committed(operation: &str, response: Value) -> Run {
    ok(vec![json!({
        "kind":"committed","operation":operation,
        "op_id":"3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4","response":response,
    })])
}

#[test]
fn tool_list_is_the_vendored_shared_definitions() {
    let shared: Value =
        serde_json::from_str(include_str!("../../vendor/harklight/mcp-tools.json")).unwrap();
    assert_eq!(shared["schema"], "harklight-mcp-tools/1");
    assert_eq!(tool_list(), shared["tools"].as_array().unwrap().as_slice());
    let names: Vec<_> = tool_list()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "send",
            "progress",
            "listen",
            "read",
            "reply",
            "revise",
            "retract",
            "chat_close",
            "lifecycle",
            "result",
            "session_end",
            "receipt",
            "file_upload",
            "file_get",
            "discard_uploads",
            "file_use",
            "message_get",
            "messages",
            "message_entries",
            "search",
            "capabilities",
            "groups",
            "focus",
            "show",
            "advisory_ack",
            "inbox",
            "answer",
            "seen",
            "bulk_seen",
            "dismiss",
            "person_reply",
            "item_get",
        ]
    );
}

#[test]
fn initialize_negotiates_the_version_and_names_the_default_sender() {
    let server = Server::new(
        Fake::with(vec![committed("send", json!({"message":{"item_id":"i"}}))]),
        unnamed(),
    );
    let reply = server.handle(json!({
        "jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"claude-ai","title":"Claude Desktop","version":"1"}}
    }));
    let Action::Reply(reply) = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(reply["result"]["serverInfo"]["name"], "harklight");
    assert_eq!(reply["result"]["capabilities"], json!({"tools":{}}));

    call(&server, "send", json!({"title":"Hi","type":"fyi"}));
    let argv = &server.runner.argv()[0];
    let at = argv.iter().position(|arg| arg == "--sender-id").unwrap();
    assert_eq!(argv[at + 1], "Claude Desktop");

    let Action::Reply(reply) = server.handle(json!({
        "jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}
    })) else {
        panic!()
    };
    assert_eq!(reply["result"]["protocolVersion"], PROTOCOLS[0]);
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
fn send_maps_every_field_to_the_cli() {
    let server = Server::new(
        Fake::with(vec![
            committed("file-upload", json!({"file_id":"up-1"})),
            committed(
                "send",
                json!({"message":{"item_id":"item-1","session":"s"}}),
            ),
        ]),
        unnamed(),
    );
    let result = call(
        &server,
        "send",
        json!({
            "title":"Pick","type":"request","body":"Which?","kind":"blocker","reply":true,"clear_alarm":true,
            "choices":["A","B"],"importance":"high","by_when":"2026-12-07T00:00:00Z","stake":"ship",
            "default":{"choice":"A","at":"2026-12-07T00:00:00Z"},"choice_styles":{"B":"destructive"},
            "thread":"t","display_name":"Desk","sender":"Coder","session":"new",
            "supersedes":["m1"],"op_id":"3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4",
            "files":[{"name":"note.txt","content_type":"text/plain","content_base64":"aGVsbG8="}],
        }),
    );
    assert_eq!(result.get("isError"), None, "{result}");
    // Inline files upload first, keyed from the send's op_id, then attach by ID.
    let upload = server.runner.argv()[0].join(" ");
    assert!(upload.starts_with("file-upload --file "), "{upload}");
    assert!(
        upload.contains("/note.txt <content:hello> --content-type text/plain --op-id "),
        "{upload}"
    );
    assert!(!upload.contains(OP), "{upload}");
    assert_eq!(
        result["structuredContent"],
        json!({"message":{"item_id":"item-1","session":"s"},"op_id":"3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4"})
    );
    let argv = server.runner.argv()[1].join(" ");
    for part in [
        "send",
        "--file-id up-1",
        "--clear-alarm",
        "--choice A --choice B",
        "--body Which?",
        "--kind blocker",
        "--reply",
        "--importance high",
        "--by-when 2026-12-07T00:00:00Z",
        "--stake ship",
        "--default A --default-at 2026-12-07T00:00:00Z",
        "--choice-style B=destructive",
        "--title Pick",
        "--type request",
        "--sender-id Coder",
        "--display-name Desk",
        "--thread t",
        "--session new",
        "--supersedes m1",
        "--op-id 3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4",
    ] {
        assert!(argv.contains(part), "{part} in {argv}");
    }

    // Repeating the call repeats the same upload key.
    let again = Server::new(
        Fake::with(vec![
            committed("file-upload", json!({"file_id":"up-1"})),
            committed("send", json!({})),
        ]),
        unnamed(),
    );
    call(
        &again,
        "send",
        json!({"title":"Pick","type":"fyi","op_id":OP,
               "files":[{"name":"note.txt","content_base64":"aGVsbG8="}]}),
    );
    let key =
        |argv: &[String]| argv[argv.iter().position(|arg| arg == "--op-id").unwrap() + 1].clone();
    assert_eq!(key(&again.runner.argv()[0]), key(&server.runner.argv()[0]));
}

#[test]
fn values_that_start_with_a_hyphen_stay_values() {
    let server = Server::new(Fake::with(vec![committed("send", json!({}))]), unnamed());
    call(
        &server,
        "send",
        json!({"title":"-x","type":"fyi","body":"- first item","op_id":OP}),
    );
    let raw = server.runner.raw.lock().unwrap()[0].clone();
    assert!(raw.contains(&"--body=- first item".to_owned()), "{raw:?}");
    assert!(raw.contains(&"--title=-x".to_owned()), "{raw:?}");
}

#[test]
fn file_upload_passes_its_content_type() {
    let server = Server::new(
        Fake::with(vec![committed("file-upload", json!({"file_id":"u"}))]),
        unnamed(),
    );
    call(
        &server,
        "file_upload",
        json!({"name":"a.png","content_type":"image/png","content_base64":"aA==","op_id":OP}),
    );
    let argv = server.runner.argv()[0].join(" ");
    assert!(
        argv.contains("--content-type image/png --op-id 3f0c1a52"),
        "{argv}"
    );
}

#[test]
fn send_carries_progress_named_choices_answer_ui_and_recipients() {
    let server = Server::new(
        Fake::with(vec![
            committed("send", json!({})),
            committed("send", json!({})),
            committed("send", json!({})),
        ]),
        unnamed(),
    );
    call(
        &server,
        "send",
        json!({"title":"Build","type":"progress","progress":{"percent":10,"stage":"Compile","note":"go"}}),
    );
    call(
        &server,
        "send",
        json!({"title":"Pick","type":"request","choices":[{"id":"a","label":"A"}],
               "person_ids":["p1","p2"],"organization_id":"o","decider_id":"p1"}),
    );
    call(
        &server,
        "send",
        json!({"title":"Cover","type":"request","answer_ui":{"schema":"attention-client.ui/1"},"group_name":"Team"}),
    );
    let argv: Vec<String> = server
        .runner
        .argv()
        .iter()
        .map(|argv| argv.join(" "))
        .collect();
    assert!(
        argv[0].contains("--progress 10 --progress-stage Compile --progress-note go"),
        "{}",
        argv[0]
    );
    assert!(
        argv[1].contains(r#"--choices-json"#)
            && argv[1].contains(r#"<content:[{"id":"a","label":"A"}]>"#),
        "{}",
        argv[1]
    );
    assert!(
        argv[1].contains("--person-id p1 --person-id p2 --organization o"),
        "{}",
        argv[1]
    );
    assert!(argv[1].contains("--decider-id p1"), "{}", argv[1]);
    assert!(
        argv[2].contains(r#"<content:{"schema":"attention-client.ui/1"}>"#),
        "{}",
        argv[2]
    );
    assert!(argv[2].contains("--group-name Team"), "{}", argv[2]);
}

#[test]
fn missing_required_fields_and_bad_inputs_are_refused_before_running() {
    let server = Server::new(Fake::default(), unnamed());
    let result = call(&server, "send", json!({"type":"fyi"}));
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["structuredContent"],
        json!({"error":"invalid_field","retryable":false,"message":"title is required","field":"title"})
    );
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
    assert!(server.runner.argv().is_empty());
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
            Run {
                stderr: "error: invalid value 'soon' for '--action <ACTION>'".into(),
                code: Some(2),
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
    let result = call(&server, "lifecycle", json!({"item_id":"i","action":"soon"}));
    assert_eq!(result["structuredContent"]["error"], "invalid_field");
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("soon")
    );
}

#[test]
fn writes_map_to_their_cli_commands() {
    let cases = [
        (
            "progress",
            json!({"session":"s","request":"r","percent":50,"stage":"Test","note":"n"}),
            "progress --session s --request r --percent 50 --stage Test --note n",
        ),
        (
            "reply",
            json!({"item_id":"i","body":"b","in_reply_to":"e","notify_person_id":"p","file_ids":["f"],"groups":true,"op_id":OP}),
            "reply --item-id i --body b --in-reply-to e --notify-person-id p --file-id f --groups --op-id 3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4",
        ),
        (
            "retract",
            json!({"message_id":"m","in_reply_to":"e","shared":true}),
            "retract --message-id m --in-reply-to e --shared",
        ),
        (
            "chat_close",
            json!({"item_id":"i","groups":true}),
            "chat-close --item-id i --groups",
        ),
        (
            "lifecycle",
            json!({"item_id":"i","action":"cleared"}),
            "lifecycle --item-id i --action cleared",
        ),
        (
            "result",
            json!({"item_id":"i","status":"applied"}),
            "result --item-id i --status applied",
        ),
        (
            "session_end",
            json!({"session":"s"}),
            "session end --session s",
        ),
        (
            "receipt",
            json!({"item_id":"i","answer_id":"a","agent":"x","rerouted":true}),
            "receipt --item-id i --answer-id a --agent x --rerouted",
        ),
        (
            "receipt",
            json!({"item_id":"i","entry_id":"e","not_handed":"busy"}),
            "receipt --item-id i --entry-id e --not-handed busy",
        ),
        (
            "file_use",
            json!({"item_id":"i","entry_id":"e","file_id":"f","transfer":"not_transferred","use":"used","reason":"r"}),
            "file-use --item-id i --entry-id e --file-id f --not-transferred --used --reason r",
        ),
        (
            "show",
            json!({"item_id":"i","chat":true,"device_name":"Phone"}),
            "show --item-id i --chat --device Phone",
        ),
        (
            "advisory_ack",
            json!({"item_id":"i","advisory_id":"a"}),
            "advisory-ack --item-id i --advisory-id a",
        ),
        (
            "seen",
            json!({"item_id":"shared_i","request_revision":2,"shared":true,"op_id":OP}),
            "seen --item-id shared_i --request-revision 2 --shared --op-id 3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4",
        ),
        (
            "dismiss",
            json!({"item_id":"i","request_revision":4}),
            "dismiss --item-id i --request-revision 4",
        ),
        (
            "bulk_seen",
            json!({"items":[{"item_id":"a:b","request_revision":2},{"item_id":"c","request_revision":1}],"groups":true}),
            "bulk-seen --item a:b:2 --item c:1 --groups",
        ),
        (
            "answer",
            json!({"item_id":"i","request_revision":3,"choice":"yes","comment":"note"}),
            "answer --item-id i --request-revision 3 --choice yes --comment note",
        ),
        (
            "answer",
            json!({"item_id":"i","request_revision":3}),
            "answer --item-id i --request-revision 3",
        ),
        (
            "person_reply",
            json!({"item_id":"i","text":"b","file_ids":["f"],"op_id":OP}),
            "person-reply --item-id i --text b --file-id f --op-id 3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4",
        ),
        (
            "revise",
            json!({"item_id":"i","base_revision":2,"title":"T","body":"B","choices":["Y"],"clear_default":true,"clear_files":true,"shared":true,"op_id":OP}),
            "revise --choice Y --body B --title T --clear-default --item-id i --base-revision 2 --clear-files --shared --op-id 3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4",
        ),
    ];
    for (tool, arguments, expected) in cases {
        let server = Server::new(
            Fake::with(vec![committed(tool, json!({"rev":1}))]),
            unnamed(),
        );
        let result = call(&server, tool, arguments);
        assert_eq!(result.get("isError"), None, "{tool}: {result}");
        assert_eq!(server.runner.argv()[0].join(" "), expected, "{tool}");
    }
}

#[test]
fn revise_keeps_the_current_title_and_accepts_a_whole_message() {
    let server = Server::new(
        Fake::with(vec![
            ok(vec![
                json!({"message":{"item_id":"i","revision":3,"message":{"title":"Current"}}}),
            ]),
            committed("revise", json!({})),
            committed("revise", json!({})),
        ]),
        unnamed(),
    );
    call(
        &server,
        "revise",
        json!({"item_id":"i","base_revision":3,"body":"new"}),
    );
    call(
        &server,
        "revise",
        json!({"item_id":"i","base_revision":3,"message":{"title":"Whole"}}),
    );
    let argv: Vec<String> = server
        .runner
        .argv()
        .iter()
        .map(|argv| argv.join(" "))
        .collect();
    assert_eq!(argv[0], "message-get --item-id i");
    assert!(argv[1].contains("--title Current"), "{}", argv[1]);
    assert!(argv[2].starts_with("revise --message-json "), "{}", argv[2]);
    assert!(
        argv[2].contains(r#"<content:{"title":"Whole"}>"#),
        "{}",
        argv[2]
    );
}

#[test]
fn uploads_and_discards_return_hosted_shapes() {
    let server = Server::new(
        Fake::with(vec![
            committed("file-upload", json!({"file_id":"up-1","size":5})),
            committed("discard-upload", json!({})),
            committed("discard-upload", json!({})),
        ]),
        unnamed(),
    );
    let result = call(
        &server,
        "file_upload",
        json!({"name":"a.txt","content_base64":"aGVsbG8="}),
    );
    assert_eq!(
        result["structuredContent"],
        json!({"file_ids":["up-1"],"op_id":"3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4"})
    );
    let result = call(
        &server,
        "discard_uploads",
        json!({"file_ids":["u1","u2"],"op_id":OP}),
    );
    assert_eq!(
        result["structuredContent"],
        json!({"discarded":["u1","u2"],"op_id":OP})
    );
    let argv: Vec<String> = server
        .runner
        .argv()
        .iter()
        .map(|argv| argv.join(" "))
        .collect();
    assert!(
        argv[0].starts_with("file-upload --file ") && argv[0].ends_with("/a.txt <content:hello>"),
        "{}",
        argv[0]
    );
    assert!(
        argv[1].starts_with("discard-uploads --file-id u1 --op-id "),
        "{}",
        argv[1]
    );
    assert!(
        argv[2].starts_with("discard-uploads --file-id u2 --op-id "),
        "{}",
        argv[2]
    );
    assert_ne!(argv[1].split(' ').last(), argv[2].split(' ').last());
    assert!(!argv[1].contains(OP));
}

#[test]
fn a_failed_discard_reports_what_was_discarded_and_the_op_id() {
    let server = Server::new(
        Fake::with(vec![
            committed("discard-uploads", json!({})),
            Run {
                stdout: vec![
                    json!({"kind":"refused","operation":"discard-uploads","op_id":"x","status":404,"error":"not_found"}),
                ],
                code: Some(2),
                ..Run::default()
            },
        ]),
        unnamed(),
    );
    let result = call(
        &server,
        "discard_uploads",
        json!({"file_ids":["u1","u2"],"op_id":OP}),
    );
    assert_eq!(result["isError"], true);
    assert_eq!(result["structuredContent"]["discarded"], json!(["u1"]));
    assert_eq!(result["structuredContent"]["op_id"], OP);
    assert_eq!(result["structuredContent"]["error"], "not_found");
}

#[test]
fn reads_pass_the_cli_result_through() {
    let cases = [
        (
            "message_get",
            json!({"message_id":"m","sender":"Coder","revision":2,"groups":true}),
            "message-get --message-id m --sender-id Coder --revision 2 --groups",
        ),
        (
            "message_get",
            json!({"item_id":"i","sender":"Coder"}),
            "message-get --item-id i",
        ),
        (
            "messages",
            json!({"session":"s","sender":"Coder","message_id":"m","page":"p","shared":true}),
            "messages --session s --sender Coder --message-id m --page p --shared",
        ),
        (
            "message_entries",
            json!({"item_id":"i","before":"b","limit":5}),
            "message-entries --item-id i --before b --limit 5",
        ),
        (
            "search",
            json!({"q":"deploy","sender":"x","message_id":"m","state":"open","session":"s","limit":5,"page":"p"}),
            "search --session s --sender x --message-id m --state open --page p --q deploy --limit 5",
        ),
        ("capabilities", json!({}), "capabilities"),
        ("groups", json!({}), "groups"),
        ("focus", json!({}), "focus"),
    ];
    for (tool, arguments, expected) in cases {
        let server = Server::new(Fake::with(vec![ok(vec![json!({"items":[]})])]), unnamed());
        let result = call(&server, tool, arguments);
        assert_eq!(result["structuredContent"], json!({"items":[]}), "{tool}");
        assert_eq!(server.runner.argv()[0].join(" "), expected, "{tool}");
    }
}

#[test]
fn read_returns_baseline_changes_and_position() {
    let row =
        |rev| json!({"kind":"entry","rev":rev,"data":{"entry_id":format!("e{rev}"),"rev":rev}});
    let server = Server::new(
        Fake::with(vec![
            ok(vec![
                json!({"kind":"baseline","rev":4,"reason":"first_contact"}),
                row(3),
                json!({"kind":"baseline_complete","rev":4}),
                row(5),
                json!({"kind":"caught_up","rev":5}),
            ]),
            ok(vec![row(9), json!({"kind":"caught_up","rev":9})]),
        ]),
        unnamed(),
    );
    let result = call(&server, "read", json!({"session":"s"}));
    assert_eq!(
        result["structuredContent"],
        json!({"baseline":[row(3)],"changes":[row(5)],"rev":5})
    );
    let result = call(
        &server,
        "read",
        json!({"all_sessions":true,"after":5,"ack2":true}),
    );
    assert_eq!(
        result["structuredContent"],
        json!({"changes":[row(9)],"rev":9})
    );
    let argv: Vec<String> = server
        .runner
        .argv()
        .iter()
        .map(|argv| argv.join(" "))
        .collect();
    assert_eq!(
        argv,
        ["read --session s", "read --all-sessions --ack2 --after 5"]
    );
}

#[test]
fn shared_read_starts_from_a_pending_baseline_and_returns_its_continuation() {
    let row =
        |rev| json!({"kind":"entry","rev":rev,"data":{"entry_id":"e","rev":rev},"pending":true});
    let server = Server::new(
        Fake::with(vec![
            ok(vec![
                json!({"kind":"baseline_prepared","session":"s","rev":7,"token":"tok","continuation":"c1"}),
            ]),
            ok(vec![
                json!({"kind":"baseline","rev":7,"reason":"first_contact"}),
                row(6),
                json!({"kind":"baseline_complete","rev":7}),
            ]),
            ok(vec![json!({"kind":"caught_up","rev":8})]),
        ]),
        unnamed(),
    );
    let result = call(&server, "read", json!({"session":"s","shared":true}));
    assert_eq!(
        result["structuredContent"],
        json!({"baseline":[row(6)],"changes":[],"rev":8,"continuation":"c1"})
    );
    let argv: Vec<String> = server
        .runner
        .argv()
        .iter()
        .map(|argv| argv.join(" "))
        .collect();
    assert_eq!(
        argv,
        [
            "read --pending --prepare --session s --shared",
            "read --pending --resume tok --session s --shared",
            "read --session s --shared --after 7 --continuation c1",
        ]
    );
}

#[test]
fn listen_waits_with_the_timeout_and_reports_whether_it_timed_out() {
    let row = json!({"kind":"message","rev":12,"data":{"item_id":"i","rev":12}});
    let server = Server::new(
        Fake::with(vec![
            ok(vec![json!({"kind":"caught_up","rev":11}), row.clone()]),
            Run {
                stdout: vec![json!({"kind":"caught_up","rev":12})],
                timed_out: true,
                ..Run::default()
            },
            Run {
                stderr: "listen: revoked".into(),
                code: Some(1),
                ..Run::default()
            },
        ]),
        unnamed(),
    );
    let result = call(
        &server,
        "listen",
        json!({"session":"s","timeout_seconds":30}),
    );
    assert_eq!(
        result["structuredContent"],
        json!({"baseline":[],"changes":[row],"rev":11,"timed_out":false})
    );
    let result = call(&server, "listen", json!({"all_sessions":true}));
    assert_eq!(
        result["structuredContent"],
        json!({"baseline":[],"changes":[],"rev":12,"timed_out":true})
    );
    let result = call(&server, "listen", json!({"session":"s"}));
    assert_eq!(result["structuredContent"]["error"], "agent_error");

    let calls = server.runner.calls.lock().unwrap();
    assert_eq!(calls[0].0.join(" "), "listen --next --session s");
    assert!(
        calls[0].1.unwrap() <= Duration::from_secs(30)
            && calls[0].1.unwrap() > Duration::from_secs(29)
    );
    assert!(calls[1].1.unwrap() > Duration::from_secs(59));
}

#[test]
fn file_get_returns_the_bytes_as_image_or_resource_content() {
    struct Saver;
    impl Runner for Saver {
        fn run(&self, args: &[OsString], _: &Wait<'_>) -> Run {
            let args: Vec<String> = args
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            assert!(args.contains(&"--groups".to_owned()), "{args:?}");
            let output = args
                .iter()
                .find_map(|arg| arg.strip_prefix("--output="))
                .unwrap();
            std::fs::write(output, b"\x89PNG\r\n").unwrap();
            ok(vec![
                json!({"kind":"file_saved","file_id":"f","size":6,"sha256":"abc","path":"x"}),
            ])
        }
    }
    let server = Server::new(Saver, unnamed());
    let cancel = AtomicBool::new(false);
    let result = server.call_tool(
        "file_get",
        json!({"file_id":"f","groups":true}).as_object().unwrap(),
        &cancel,
        &|| {},
    );
    assert_eq!(
        result["structuredContent"],
        json!({"kind":"file","file_id":"f","content_type":"image/png","size":6,"sha256":"abc"})
    );
    assert_eq!(result["content"][1]["type"], "image");
    assert_eq!(result["content"][1]["data"], "iVBORw0K");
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
    fn reports_exit_codes_and_stderr() {
        let run = wait(
            &shell("echo '{\"kind\":\"refused\"}'; echo nope >&2; exit 2"),
            None,
        );
        assert_eq!(run.code, Some(2));
        assert_eq!(run.stderr.trim(), "nope");
        assert_eq!(run.stdout, [json!({"kind":"refused"})]);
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

#[test]
fn send_file_ids_and_revise_named_choices_reach_the_cli() {
    let server = Server::new(
        Fake::with(vec![
            committed("send", json!({})),
            committed("revise", json!({})),
        ]),
        unnamed(),
    );
    call(
        &server,
        "send",
        json!({"title":"Files","type":"fyi","file_ids":["up-1","up-2"]}),
    );
    call(
        &server,
        "revise",
        json!({"item_id":"i","base_revision":1,"title":"T","choices":[{"id":"a","label":"A"}]}),
    );
    let argv: Vec<String> = server
        .runner
        .argv()
        .iter()
        .map(|argv| argv.join(" "))
        .collect();
    assert!(
        argv[0].contains("--file-id up-1 --file-id up-2"),
        "{}",
        argv[0]
    );
    assert!(
        argv[1].contains("--choices-json ")
            && argv[1].contains(r#"<content:[{"id":"a","label":"A"}]>"#),
        "{}",
        argv[1]
    );
}

#[test]
fn a_used_op_id_with_other_arguments_is_an_operation_conflict() {
    let server = Server::new(Fake::with(vec![Run {
        stderr: "operation key 3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4 was already used with different content\n".into(),
        code: Some(1),
        ..Run::default()
    }]), unnamed());
    let result = call(
        &server,
        "lifecycle",
        json!({"item_id":"i","action":"cleared","op_id":"3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4"}),
    );
    assert_eq!(result["structuredContent"]["error"], "operation_conflict");
    assert_eq!(
        result["structuredContent"]["op_id"],
        "3f0c1a52-5d8e-4c39-9a52-0d4bd0f5b0b4"
    );
}

#[test]
fn the_default_sender_is_the_connection_name_read_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let server = Server::new(
        Fake::with(vec![
            committed("send", json!({})),
            committed("send", json!({})),
            committed("send", json!({})),
        ]),
        Box::new(move || {
            // The first read fails (Server unreachable); later reads succeed.
            match counter.fetch_add(1, Ordering::SeqCst) {
                0 => Err("unreachable".into()),
                _ => Ok(Some("Work laptop".into())),
            }
        }),
    );
    server.handle(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "clientInfo":{"name":"claude-ai","title":"Claude Desktop"}}}),
    );
    for _ in 0..3 {
        call(
            &server,
            "send",
            json!({"title":"Hi","type":"fyi","op_id":OP}),
        );
    }
    // A given sender doesn't need the name.
    call(
        &server,
        "send",
        json!({"title":"Hi","type":"fyi","sender":"Coder","op_id":OP}),
    );
    let senders: Vec<String> = server
        .runner
        .argv()
        .iter()
        .map(|argv| argv[argv.iter().position(|arg| arg == "--sender-id").unwrap() + 1].clone())
        .collect();
    assert_eq!(
        senders,
        ["Claude Desktop", "Work laptop", "Work laptop", "Coder"]
    );
    assert_eq!(reads.load(Ordering::SeqCst), 2);
}

#[test]
fn answer_sends_a_null_result_and_its_selections_as_files() {
    let server = Server::new(
        Fake::with(vec![committed("answer", json!({"rev":2}))]),
        unnamed(),
    );
    let result = call(
        &server,
        "answer",
        json!({"item_id":"i","request_revision":1,"result":null,"selections":[{"input":"x","text":"t"}]}),
    );
    assert_eq!(result.get("isError"), None, "{result}");
    let argv = server.runner.argv()[0].join(" ");
    assert!(
        argv.contains("--result-json") && argv.contains("<content:null>"),
        "{argv}"
    );
    assert!(
        argv.contains(r#"<content:[{"input":"x","text":"t"}]>"#),
        "{argv}"
    );
}

#[test]
fn inbox_passes_the_page_through() {
    let server = Server::new(
        Fake::with(vec![ok(vec![json!({"rev":3,"items":[],"counts":{}})])]),
        unnamed(),
    );
    let result = call(
        &server,
        "inbox",
        json!({"limit":10,"page":"p","shared":true}),
    );
    assert_eq!(result["structuredContent"]["rev"], 3, "{result}");
    assert_eq!(
        server.runner.argv()[0].join(" "),
        "inbox --limit 10 --page p --shared"
    );
}

#[test]
fn item_get_reads_by_item_or_sender_and_message() {
    let server = Server::new(
        Fake::with(vec![
            ok(vec![json!({"rev":1,"item":{"item_id":"i"}})]),
            ok(vec![json!({"item":{},"entries":{}})]),
        ]),
        unnamed(),
    );
    call(&server, "item_get", json!({"item_id":"i"}));
    call(
        &server,
        "item_get",
        json!({"message_id":"m","sender":"Coder","entries":true,"before":"e","limit":5}),
    );
    let argv = server.runner.argv();
    assert_eq!(argv[0].join(" "), "item-get --item-id i");
    assert_eq!(
        argv[1].join(" "),
        "item-get --message-id m --sender-id Coder --entries --before e --limit 5"
    );
}
