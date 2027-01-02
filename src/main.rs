use serde_json::Value;
use std::path::PathBuf;

use clap::{ArgGroup, Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use uuid::Uuid;

use harklight_agent::{
    account,
    commands::{self, MessageFieldOptions, ProgressReport},
    config::{EnrolledIdentity, default_identity_dir, default_state_root},
    enrollment::{
        self,
        hosted::{HOSTED_ORIGIN, HostedAttempt, web_origin},
    },
    journal::JournalStore,
    v2::{AgentClient, V2Error, feed, mutations, person, sends, writes},
};

mod hosted_setup;
mod remote;
mod selection;
mod service;
mod setup;
mod skill;
mod teams;

#[derive(Debug, Parser)]
#[command(
    name = "harklight-agent",
    version,
    about = "Send and receive messages through Harklight, an attention-based UI"
)]
struct Cli {
    /// Use a shared Agent at this URL on a trusted private network.
    #[arg(long, global = true, env = "HARKLIGHT_REMOTE")]
    remote: Option<String>,
    /// Select a Tightbeam wake profile configured on the shared Agent.
    #[arg(long, global = true, env = "HARKLIGHT_REMOTE_WAKE_PROFILE")]
    remote_wake_profile: Option<String>,
    /// Use this computer's Harklight connection even when HARKLIGHT_REMOTE is set.
    #[arg(long, global = true)]
    local: bool,
    /// Why you are making this call. If an agent you connect sends Harklight feedback, or says why it is making a request (its 'intent'), Harklight records that text anonymously, with the action and the time. It is kept separate from your messages and is not linked to your account. Only Harklight administrators can read it, and the Harklight team reads it to improve Harklight. If you run your own server, it stays on that server.
    #[arg(long, global = true, allow_hyphen_values = true)]
    intent: Option<String>,
    /// Original MCP tool name, supplied by the local MCP adapter.
    #[arg(long, global = true, hide = true)]
    tool: Option<String>,
    /// Directory holding this connection's identity. Not with --account; in the environment it wins over HARKLIGHT_ACCOUNT.
    #[arg(long, global = true, env = "HARKLIGHT_IDENTITY_DIR")]
    identity_dir: Option<PathBuf>,
    /// CA certificate file for the Server.
    #[arg(long, global = true, env = "HARKLIGHT_CA_FILE")]
    ca_file: Option<PathBuf>,
    /// Device API port, separate from the enrollment endpoint.
    #[arg(long, global = true, env = "HARKLIGHT_DEVICE_PORT", value_parser = clap::value_parser!(u16).range(1..))]
    device_port: Option<u16>,
    /// Directory for this Agent's operation journal and feed checkpoints.
    #[arg(long, global = true, env = "HARKLIGHT_AGENT_STATE_DIR")]
    state_dir: Option<PathBuf>,
    /// Use a named Harklight account on this computer (`harklight-agent accounts` lists them).
    #[arg(long, global = true, env = "HARKLIGHT_ACCOUNT")]
    account: Option<String>,
    /// Which connection options were given on the command line.
    #[arg(skip)]
    explicit: selection::Explicit,
    /// The computer's first connection, the account named `default`.
    #[arg(skip)]
    first: selection::First,
    #[arg(skip)]
    embedded: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Send feedback about Harklight itself; creates no message, digest or notification.
    /// If an agent you connect sends Harklight feedback, or says why it is making a request (its 'intent'), Harklight records that text anonymously, with the action and the time. It is kept separate from your messages and is not linked to your account. Only Harklight administrators can read it, and the Harklight team reads it to improve Harklight. If you run your own server, it stays on that server.
    SendFeedback {
        /// Free-text feedback about Harklight.
        #[arg(long, allow_hyphen_values = true)]
        feedback: String,
    },
    /// Print the complete Harklight skill for a harness without enrolment or setup.
    Skill {
        /// Choose which harness's Markdown skill to print.
        #[arg(long)]
        harness: skill::Harness,
    },
    /// Manage the computer's Harklight reply service.
    Service {
        #[command(subcommand)]
        action: service::Action,
    },
    /// Connect this computer to Harklight or refresh an existing setup.
    ///
    /// With no arguments on a connected computer, setup shows the connection
    /// and refreshes its installed Harklight skills for Codex, Claude Code, Pi
    /// and Antigravity. After an upgrade, normal commands refresh them the
    /// same way. Use `skill --harness` to export a bundled variant.
    Setup {
        /// The Server's web address.
        #[arg(value_name = "SERVER", hide = true)]
        target: Option<std::ffi::OsString>,
        /// The Server's web address, such as https://harklight.example or
        /// https://192.168.1.20:8443. Without it, setup connects to Harklight
        /// Hosted. Add --ca-file when the Server uses its own certificate authority.
        #[arg(long, value_name = "HTTPS_ORIGIN", conflicts_with_all = ["target", "hosted"])]
        server: Option<String>,
        /// The earlier name for --server.
        #[arg(
            long,
            value_name = "HTTPS_ORIGIN",
            conflicts_with = "target",
            hide = true
        )]
        hosted: Option<String>,
        /// Open a local browser for the sign-in link, or only print the link.
        #[arg(long, value_enum)]
        browser: Option<hosted_setup::Browser>,
        /// Start on account creation and open the inbox after connecting.
        #[arg(long)]
        new_account: bool,
        /// Print web sign-in progress as JSON events.
        #[arg(long)]
        json: bool,
        /// Name shown for this connection in Connections. Without it, setup
        /// asks on a terminal, defaulting to the app and computer, such as
        /// "Claude Code on YOUR-COMPUTER".
        #[arg(long)]
        label: Option<String>,
        /// What this account is for, shown to agents by `harklight-agent accounts`.
        #[arg(long)]
        purpose: Option<String>,
    },
    /// List this computer's Harklight accounts and what each is for.
    Accounts,
    Enroll {
        #[command(subcommand)]
        action: EnrollCommand,
    },
    /// Send a message: FYI, Request or Progress.
    ///
    /// For Tightbeam sends with --session, TIGHTBEAM_HARKLIGHT_SESSION records
    /// the originating Tightbeam session for automatic replies.
    #[command(
        after_help = "For picture choices, provide an attention-client.ui/1 document and attach its images with --file:\n  harklight-agent send --session new --sender-id \"Claude Code\" --type request --title \"Choose the cover\" --answer-ui cover.json --file cover-a.jpg --file cover-b.jpg\n\nOnly after a definite refusal (exit 2), correct the named input and submit a new send. A prepared operation stays unchanged; use a new operation for the correction. For an unknown outcome (exit 7), retry only with `harklight-agent retry --op-id <KEY>` using the same key and unchanged inputs; do not submit a changed send."
    )]
    #[command(group(ArgGroup::new("recipients").args(["people", "group_id", "group_name", "to"])))]
    Send {
        /// Resolve caller keys from this connection’s named address book.
        #[arg(long)]
        team: Option<String>,
        /// Audience key: user:KEY or group:KEY. Repeat for named people.
        #[arg(long = "to", requires = "team", conflicts_with_all = ["people", "group_id", "group_name"])]
        to: Vec<String>,
        /// Attach a memento to track this message back to any internal data structure
        /// (for example a build ID). Stored exactly as given;
        /// only agents see it. Repeat to attach several.
        #[arg(long = "memento", action = clap::ArgAction::Append)]
        mementos: Vec<String>,
        #[arg(long, value_name = "UUID|new")]
        session: Option<String>,
        #[arg(
            long,
            required_unless_present = "execute",
            help = "Friendly sender label the person sees, such as \"Claude Code\". Any non-blank text"
        )]
        sender_id: Option<String>,
        #[arg(long, help = "Display this exact string to the recipient")]
        display_name: Option<String>,
        #[arg(long, required_unless_present = "execute")]
        title: Option<String>,
        #[arg(long)]
        body: Option<String>,
        #[arg(
            long = "choice",
            action = clap::ArgAction::Append,
            help = "Add this exact value choice; may be repeated"
        )]
        choices: Vec<String>,
        #[arg(
            long = "type",
            value_name = "progress|fyi|request",
            required_unless_present_any = ["execute", "progress", "message_kind"],
            help = "Choose Progress, FYI or Request; Progress needs --progress and --progress-stage"
        )]
        message_type: Option<String>,
        #[arg(
            long = "kind",
            value_name = "progress|blocker|success",
            help = "Send Progress with --progress and --progress-stage, or label a message blocker or success"
        )]
        message_kind: Option<String>,
        #[arg(
            long,
            help = "Your importance estimate; Harklight decides the priority the recipient sees. Alarm places the message above ordinary activity without changing alerts. On Servers with quiet-by-default alerts, requests and high/now messages alert the phone. Other messages arrive quietly unless the recipient wants all alerts."
        )]
        importance: Option<String>,
        /// Send without the Alarm marker (sets alarm to false).
        #[arg(long)]
        clear_alarm: bool,
        #[arg(
            long,
            help = "Add a text Reply action; no longer needed with choices on Servers that add Other"
        )]
        reply: bool,
        #[arg(long = "supersedes", action = clap::ArgAction::Append, value_name = "MESSAGE_ID")]
        supersedes: Vec<String>,
        /// Supersede a committed send operation from the same journal and sender.
        #[arg(long = "supersedes-local")]
        supersedes_local: Vec<String>,
        #[arg(long, help = "RFC 3339 time by which this matters")]
        by_when: Option<String>,
        #[arg(long)]
        stake: Option<String>,
        /// The user's ask in a few plain words, so the person can see what request led to this message.
        #[arg(long)]
        ask: Option<String>,
        /// Mark the messages about one idea or piece of work: make one UUID for it and pass that
        /// value on every message about it, with the same sender ID. Use a new value for a new
        /// idea. Omit it and the Server assigns a new thread; the output shows it as `thread`
        /// with a `thread_reminder` to pass it on follow-ups. Not a memento, and not a Codex
        /// thread ID.
        #[arg(long, value_name = "UUID")]
        thread: Option<String>,
        #[arg(long = "default")]
        default_choice: Option<String>,
        #[arg(long = "default-at")]
        default_at: Option<String>,
        #[arg(long = "choice-style", action = clap::ArgAction::Append)]
        choice_styles: Vec<String>,
        #[arg(long = "file", action = clap::ArgAction::Append)]
        files: Vec<PathBuf>,
        /// Attach an upload from `file-upload`; may be repeated.
        #[arg(long = "file-id", action = clap::ArgAction::Append)]
        file_ids: Vec<String>,
        #[arg(
            long = "answer-ui",
            value_name = "PATH",
            help = "Send this attention-client.ui/1 answer document (requires --type request)"
        )]
        answer_ui_file: Option<PathBuf>,
        /// Read an array of choice IDs and labels from a JSON file.
        #[arg(long, conflicts_with_all = ["choices", "answer_ui_file"])]
        choices_json: Option<PathBuf>,
        /// Ask several questions in one request: a JSON file holding an array of
        /// groups, each {"id", "question", "choices"}, where choices are labels or
        /// {"id", "label"} objects. Harklight adds Other to every group. The person
        /// answers every group before submitting; the answer has one entry per group
        /// (terminal.outcome kind "groups"). If the send is refused with reason
        /// grouped_choices_unsupported, send each question as its own request message.
        #[arg(long, value_name = "PATH", conflicts_with_all = [
            "choices", "choices_json", "answer_ui_file", "reply", "default_choice", "default_at", "choice_styles"
        ])]
        choice_groups_json: Option<PathBuf>,
        #[arg(
            long,
            value_name = "PERCENT",
            value_parser = clap::value_parser!(u8).range(0..=100),
            requires = "progress_stage",
            help = "Percent (0-100) for --kind progress; update it later with `progress`"
        )]
        progress: Option<u8>,
        #[arg(
            long,
            value_name = "LABEL",
            requires = "progress",
            help = "Current stage label of a Progress message"
        )]
        progress_stage: Option<String>,
        #[arg(
            long,
            value_name = "TEXT",
            requires = "progress",
            help = "Note for this Progress report"
        )]
        progress_note: Option<String>,
        #[arg(long, value_name = "JSON", value_parser = progress_plan, requires = "progress",
              help = "Progress plan object with optional steps (string array), current_step (text), current_steps (labels of steps active now, any order, for parallel tracks) and done_steps (labels of done steps, any order)")]
        progress_plan_json: Option<Value>,
        #[arg(
            long,
            value_name = "REASON",
            requires = "progress",
            help = "Mark this Progress bar blocked and show the reason; can be used with --next-update-due"
        )]
        blocked: Option<String>,
        #[arg(
            long,
            value_name = "WHEN",
            requires = "progress",
            value_parser = next_update_due,
            help = "When you expect to send the next Progress update: an RFC 3339 time or a duration from now such as 45m, 6h or 2d. If omitted, Harklight assumes one day. When it passes with no update and the bar is below 100%, Harklight reminds you (at most two reminders 24 hours apart, never sooner than 30 minutes after an update). Needs a Server that advertises progress_reminders"
        )]
        next_update_due: Option<String>,
        /// Address this person ID in the shared request. Repeat to reach several people.
        #[arg(long = "person-id", conflicts_with_all = ["supersedes", "supersedes_local"])]
        people: Vec<String>,
        /// Address a group by its opaque Server ID.
        #[arg(long, conflicts_with_all = ["supersedes", "supersedes_local"])]
        group_id: Option<String>,
        /// Address a group by its name on a self-hosted Server.
        #[arg(long, conflicts_with_all = ["supersedes", "supersedes_local"])]
        group_name: Option<String>,
        /// Select the organization shared by the sender and all named people.
        #[arg(long, requires = "people")]
        organization: Option<String>,
        /// Only this person ID may settle the shared request.
        #[arg(long, requires = "recipients")]
        decider_id: Option<String>,
        #[arg(long, conflicts_with = "execute")]
        prepare: bool,
        #[arg(long, requires = "op_id", conflicts_with_all = [
            "prepare", "session", "sender_id", "display_name", "title", "body", "choices",
            "message_type", "message_kind", "importance", "clear_alarm", "reply", "supersedes", "supersedes_local", "by_when",
            "stake", "ask", "thread", "default_choice", "default_at", "choice_styles", "files", "file_ids",
            "answer_ui_file", "progress", "progress_stage", "progress_note", "blocked", "next_update_due", "progress_plan_json",
            "people", "group_id", "group_name", "organization", "decider_id", "choices_json",
            "choice_groups_json", "mementos", "html", "html_file"
        ])]
        execute: bool,
        /// Inline HTML rendering of the message, sent exactly as given. The title and body stay
        /// as the fallback for notifications, previews and clients that ignore HTML.
        #[arg(long, value_name = "HTML", conflicts_with = "html_file")]
        html: Option<String>,
        /// Read the inline HTML from this UTF-8 file and send it exactly as it is.
        #[arg(long, value_name = "PATH", conflicts_with = "html")]
        html_file: Option<PathBuf>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Update a Progress message in place.
    #[command(
        after_help = "Updates a Progress message in place under the same message ID. Give only the new percent, the current stage and an optional note: the CLI builds the bar's segments from the message's current revision. Raising the percent adds width to the stage, the same percent adds a zero-width visit (a stage change or note), and lowering it trims the newest widths first while keeping earlier notes.\n\nFor an unknown outcome (exit 7), retry only with `harklight-agent retry --op-id <KEY>`; do not run a changed update. If the update is refused as stale, run `harklight-agent read --session <UUID>` to pick up the current revision, then run the update again."
    )]
    Progress {
        /// Attach a memento to track this message back to any internal data structure
        /// (for example a build ID). Stored exactly as given;
        /// only agents see it. Repeat to attach several.
        #[arg(long = "memento", action = clap::ArgAction::Append)]
        mementos: Vec<String>,
        /// Clear all mementos; leaving both options out keeps them.
        #[arg(long, conflicts_with = "mementos")]
        clear_mementos: bool,
        #[arg(long)]
        session: Uuid,
        #[arg(
            long,
            value_name = "MESSAGE_ID",
            help = "The Progress message to update"
        )]
        request: String,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=100),
              required_unless_present_any = ["progress_plan_json", "mementos", "clear_mementos"], requires = "stage")]
        percent: Option<u8>,
        #[arg(long, value_name = "LABEL", requires = "percent")]
        stage: Option<String>,
        #[arg(long, value_name = "TEXT", requires = "percent")]
        note: Option<String>,
        #[arg(long, value_name = "JSON", value_parser = progress_plan,
              help = "Edit steps, current_step, current_steps (labels of steps active now, any order) or done_steps (labels of done steps, any order). Omit a member to keep it or use null to clear it. Omit percent and stage for a plan-only edit")]
        progress_plan_json: Option<Value>,
        #[arg(
            long,
            value_name = "REASON",
            requires = "percent",
            help = "Mark this Progress bar blocked and show the reason; can be used with --next-update-due"
        )]
        blocked: Option<String>,
        #[arg(
            long,
            value_name = "WHEN",
            value_parser = next_update_due,
            help = "When you expect to send the next Progress update: an RFC 3339 time or a duration from now such as 45m, 6h or 2d. If omitted, Harklight assumes one day. When it passes with no update and the bar is below 100%, Harklight reminds you (at most two reminders 24 hours apart, never sooner than 30 minutes after an update). Needs a Server that advertises progress_reminders. Each update sets it afresh"
        )]
        next_update_due: Option<String>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Follow the change feed (--follow) or exit after the next changes arrive (--next).
    ///
    /// A live-update kind this version does not know is skipped with one
    /// stderr line advising an upgrade.
    #[command(
        after_help = "For a harness waiter, keep the session handle returned by send. Use --session UUID on the sending account and read one JSON object per stdout line. A session-scoped waiter can run alongside the reply service."
    )]
    Listen(ListenArgs),
    /// Catch up once on the change feed for --session UUID or --all-sessions.
    #[command(
        after_help = "For a harness waiter, use --session UUID on the sending account. Catch up with read, then use listen with the same session scope. Output is newline-delimited JSON. Request answer and note attachments are in data.terminal.files, when present; download their file_id with file-get on the same account."
    )]
    Read(ReadArgs),
    /// Read a sent message, including answer/note attachments in terminal.files when present.
    #[command(group(ArgGroup::new("message-ref").required(true).args(["item_id", "message_id"])))]
    MessageGet {
        /// Enable shared conversation projections on this command.
        #[arg(long)]
        shared: bool,
        /// Include group conversations.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: Option<String>,
        #[arg(long, requires = "message_id")]
        sender_id: Option<String>,
        #[arg(long)]
        message_id: Option<String>,
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        revision: Option<u64>,
    },
    /// Discover the Server identity and shared messaging capabilities. Every
    /// request carries Harklight-Api-Version (HARKLIGHT_API_VERSION overrides
    /// the built-in pin); --local reports it as api_version.
    Capabilities {
        /// Report CLI support without connecting to a Server or opening a journal.
        #[arg(long)]
        local: bool,
    },
    /// List groups the authenticated person has joined.
    Groups,
    /// Read or replace a caller address book on this connection. Editing is local only.
    Team {
        name: String,
        #[arg(long)]
        set_json: Option<String>,
    },
    /// List sent messages, newest first.
    Messages {
        /// Enable shared conversation projections on this command.
        #[arg(long)]
        shared: bool,
        /// Include group conversations.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        session: Option<Uuid>,
        /// Only messages from this sender.
        #[arg(long)]
        sender: Option<String>,
        /// Only the message with this legacy message ID.
        #[arg(long)]
        message_id: Option<String>,
        #[arg(long)]
        page: Option<String>,
    },
    /// Search retained messages across the account, newest first.
    Search {
        /// Find messages with this exact memento (case-sensitive). Agents only.
        #[arg(long)]
        memento: Option<String>,
        #[arg(long)]
        session: Option<Uuid>,
        #[arg(long)]
        sender: Option<String>,
        #[arg(long)]
        message_id: Option<String>,
        #[arg(long, value_parser = ["open", "answered", "cleared", "expired", "superseded", "retracted"])]
        state: Option<String>,
        #[arg(long)]
        page: Option<String>,
        /// Text to search for.
        #[arg(long)]
        q: Option<String>,
        /// Largest number of results on a page.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        limit: Option<u64>,
    },
    /// Read a page of entries, falling back to the account view for another sender.
    #[command(group(ArgGroup::new("message-ref").required(true).args(["item_id", "message_id"])))]
    MessageEntries {
        /// Enable shared conversation projections on this command.
        #[arg(long)]
        shared: bool,
        /// Include group conversations.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: Option<String>,
        #[arg(long)]
        message_id: Option<String>,
        #[arg(long)]
        before: Option<String>,
        #[arg(long)]
        limit: Option<u64>,
    },
    /// Read the latest reported focus, or follow focus changes.
    Focus {
        #[arg(long)]
        follow: bool,
    },
    /// Ask a Harklight client to open a message, its chat, its thread, or a URL.
    #[command(group(ArgGroup::new("show-target").required(true).args(["item_id", "url"])))]
    Show {
        /// Open the message with this item ID.
        #[arg(long)]
        item_id: Option<String>,
        /// Open this absolute URL.
        #[arg(long)]
        url: Option<String>,
        /// Open Chat for the selected item.
        #[arg(long, requires = "item_id", conflicts_with = "url")]
        chat: bool,
        /// Open the thread that contains the selected item. Older Harklight
        /// clients open the message instead.
        #[arg(long, requires = "item_id", conflicts_with_all = ["url", "chat"])]
        thread: bool,
        #[arg(long, conflicts_with = "device_id")]
        device: Option<String>,
        #[arg(long)]
        device_id: Option<String>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Acknowledge an advisory delivered on the change feed.
    AdvisoryAck {
        #[arg(long)]
        item_id: String,
        #[arg(long)]
        advisory_id: String,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// List the person's inbox: every item they can see, in rank order.
    Inbox {
        /// Include shared conversations.
        #[arg(long)]
        shared: bool,
        /// Include group conversations.
        #[arg(long)]
        groups: bool,
        /// Largest number of items on a page (the Server's default is 50).
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        limit: Option<u64>,
        /// The next_page token from the previous page.
        #[arg(long)]
        page: Option<String>,
    },
    /// Read an item in the person's view, by item ID or by an exact sender and message ID.
    /// Also works through --remote on the connected person's account.
    #[command(group(ArgGroup::new("item-target").required(true).args(["item_id", "message_id"])))]
    ItemGet {
        /// Include shared conversations.
        #[arg(long)]
        shared: bool,
        /// Include group conversations.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: Option<String>,
        #[arg(long, requires = "sender_id")]
        message_id: Option<String>,
        #[arg(long, requires = "message_id")]
        sender_id: Option<String>,
        /// Also read the item's entries page.
        #[arg(long)]
        entries: bool,
        /// Entries before this entry ID.
        #[arg(long, requires = "entries")]
        before: Option<String>,
        /// Entries per page.
        #[arg(long, requires = "entries", value_parser = clap::value_parser!(u64).range(1..))]
        limit: Option<u64>,
    },
    /// Answer an item as the person: a choice (with an optional note), a
    /// written answer, a UI/1 result, or no comment. Also works through --remote
    /// for the connected person.
    #[command(
        after_help = "With none of --choice, --comment and --result-json the answer is \"no comment\". --comment alone is a written answer; with --choice it is that choice's note. A failed answer leaves the request open; never replace it with a retraction. For an unknown outcome (exit 7), retry only with `harklight-agent retry --op-id <KEY>`."
    )]
    #[command(group(ArgGroup::new("answer-target").required(true).args(["item_id", "message_id"])))]
    Answer {
        /// Answer a shared item.
        #[arg(long)]
        shared: bool,
        /// Answer a group item.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: Option<String>,
        /// With --sender-id: the item an exact sender and message ID name.
        #[arg(long, requires = "sender_id")]
        message_id: Option<String>,
        #[arg(long, requires = "message_id")]
        sender_id: Option<String>,
        /// The request revision the person is answering.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        request_revision: u64,
        /// The id of one choice in the item's answer UI.
        #[arg(long)]
        choice: Option<String>,
        /// A written answer, or with --choice that choice's note.
        #[arg(long)]
        comment: Option<String>,
        /// A file holding the UI/1 result: any JSON value, null included.
        #[arg(long, value_name = "PATH", conflicts_with_all = ["choice", "comment"])]
        result_json: Option<PathBuf>,
        /// A file holding the UI/1 selections array (features.ui1_selections).
        #[arg(long, value_name = "PATH", requires = "result_json")]
        selections_json: Option<PathBuf>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Acknowledge an item as the person.
    #[command(alias = "seen")]
    Acknowledge {
        /// Acknowledge a shared item.
        #[arg(long)]
        shared: bool,
        /// Acknowledge a group item.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: String,
        /// The item's request revision; the Server requires it for shared items.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        request_revision: Option<u64>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Acknowledge an exact snapshot of FYIs in one request
    /// (features.bulk_acknowledge).
    #[command(alias = "bulk-seen")]
    BulkAcknowledge {
        /// The snapshot includes shared items.
        #[arg(long)]
        shared: bool,
        /// The snapshot includes group items.
        #[arg(long)]
        groups: bool,
        /// An FYI and the request revision displayed for it; repeat for each.
        #[arg(long = "item", value_name = "ITEM_ID:REVISION", required = true, value_parser = parse_snapshot_item)]
        items: Vec<(String, u64)>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Dismiss a Progress item as the person (features.progress_dismissal).
    Dismiss {
        /// Dismiss a shared item.
        #[arg(long)]
        shared: bool,
        /// Dismiss a group item.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: String,
        /// The displayed Progress item's request revision.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        request_revision: u64,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Write a Chat reply as the person, on an item the person received.
    PersonReply {
        /// Reply on a shared item.
        #[arg(long)]
        shared: bool,
        /// Reply on a group item.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: String,
        #[arg(long)]
        text: String,
        /// Attach an upload from `file-upload`; may be repeated.
        #[arg(long = "file-id")]
        file_ids: Vec<String>,
        #[arg(long = "file")]
        files: Vec<PathBuf>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Report handoff of an answer or a person chat entry.
    Receipt {
        /// Enable shared conversation projections on this command.
        #[arg(long)]
        shared: bool,
        /// Include group conversations.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: String,
        #[arg(long)]
        entry_id: Option<String>,
        /// Acknowledge the exact answer delivered for a shared request.
        #[arg(long, conflicts_with = "entry_id")]
        answer_id: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long, conflicts_with = "not_handed")]
        rerouted: bool,
        #[arg(long, value_name = "REASON")]
        not_handed: Option<String>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Close chat on a shared message you sent.
    ChatClose {
        /// Close chat on a group message.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: String,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    #[command(group(ArgGroup::new("scope").args(["shared", "groups"]).multiple(true)))]
    Reply {
        /// Enable shared conversation projections on this command.
        #[arg(long)]
        shared: bool,
        /// Include group conversations.
        #[arg(long)]
        groups: bool,
        /// Notify only this participant while keeping the reply visible to everyone.
        #[arg(long, requires = "scope")]
        notify_person_id: Option<String>,
        #[arg(long)]
        item_id: String,
        #[arg(long)]
        in_reply_to: Option<String>,
        #[arg(long)]
        body: Option<String>,
        #[arg(long = "file-id")]
        file_ids: Vec<String>,
        #[arg(long = "file")]
        files: Vec<PathBuf>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Revise a message you sent, including one sent with --supersedes.
    #[command(
        after_help = "Only after a definite refusal (exit 2), correct the named input and submit a new revision. A prepared operation stays unchanged; use a new operation for the correction. For an unknown outcome (exit 7), retry only with `harklight-agent retry --op-id <KEY>` using the same key and unchanged inputs; do not submit a changed revision."
    )]
    Revise {
        /// Attach a memento to track this message back to any internal data structure
        /// (for example a build ID). Stored exactly as given;
        /// only agents see it. Repeat to attach several.
        #[arg(long = "memento", action = clap::ArgAction::Append)]
        mementos: Vec<String>,
        /// Clear all mementos; leaving both options out keeps them.
        #[arg(long, conflicts_with = "mementos")]
        clear_mementos: bool,
        /// Enable shared conversation projections on this command.
        #[arg(long)]
        shared: bool,
        /// Include group conversations.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: String,
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        base_revision: u64,
        #[arg(long, required_unless_present_any = ["message_json", "mementos", "clear_mementos", "html", "html_file", "clear_html"])]
        title: Option<String>,
        #[arg(long, conflicts_with_all = [
            "title", "body", "choices", "choices_json", "choice_groups_json", "clear_choices", "message_type", "message_kind",
            "reply", "importance", "by_when", "stake", "ask", "default_choice", "default_at",
            "clear_default", "choice_styles", "clear_alarm", "html", "html_file", "clear_html"
        ])]
        message_json: Option<PathBuf>,
        #[arg(long)]
        body: Option<String>,
        #[arg(long = "choice", action = clap::ArgAction::Append)]
        choices: Vec<String>,
        /// Replace the choices with an array of choice IDs and labels from a JSON file.
        #[arg(long, conflicts_with_all = ["choices", "clear_choices"])]
        choices_json: Option<PathBuf>,
        /// Replace the answer controls with grouped questions: a JSON file holding an array of
        /// groups, each {"id", "question", "choices"}, where choices are labels or
        /// {"id", "label"} objects. Harklight adds Other to every group. The person
        /// answers every group before submitting; the answer has one entry per group
        /// (terminal.outcome kind "groups"). If the send is refused with reason
        /// grouped_choices_unsupported, send each question as its own request message.
        #[arg(long, value_name = "PATH", conflicts_with_all = [
            "choices", "choices_json", "clear_choices", "reply", "default_choice", "default_at", "choice_styles"
        ])]
        choice_groups_json: Option<PathBuf>,
        #[arg(long)]
        clear_choices: bool,
        #[arg(
            long = "type",
            value_name = "fyi|request",
            help = "Set the revised message type"
        )]
        message_type: Option<String>,
        #[arg(
            long = "kind",
            value_name = "blocker|success",
            help = "Set the revised message kind"
        )]
        message_kind: Option<String>,
        #[arg(
            long,
            help = "Add a text Reply action; no longer needed with choices on Servers that add Other"
        )]
        reply: bool,
        #[arg(
            long,
            help = "Your importance estimate; Harklight decides the priority the recipient sees. Alarm places the message above ordinary activity without changing alerts"
        )]
        importance: Option<String>,
        /// Remove the Alarm marker and keep ordinary importance unless explicitly changed.
        #[arg(long)]
        clear_alarm: bool,
        #[arg(long, help = "RFC 3339 time by which this matters")]
        by_when: Option<String>,
        #[arg(long)]
        stake: Option<String>,
        /// The user's ask in a few plain words, so the person can see what request led to this message.
        #[arg(long)]
        ask: Option<String>,
        #[arg(long = "default")]
        default_choice: Option<String>,
        #[arg(long = "default-at")]
        default_at: Option<String>,
        #[arg(long)]
        clear_default: bool,
        #[arg(long = "choice-style", action = clap::ArgAction::Append)]
        choice_styles: Vec<String>,
        #[arg(long)]
        in_reply_to: Option<String>,
        #[arg(long = "file-id")]
        file_ids: Vec<String>,
        #[arg(long, conflicts_with_all = ["file_ids","files"])]
        clear_files: bool,
        #[arg(long = "file", action = clap::ArgAction::Append)]
        files: Vec<PathBuf>,
        /// Inline HTML rendering of the message, sent exactly as given. Leaving both HTML options out of a revise keeps the stored HTML. The title and body stay
        /// as the fallback for notifications, previews and clients that ignore HTML.
        #[arg(long, value_name = "HTML", conflicts_with = "html_file")]
        html: Option<String>,
        /// Read the inline HTML from this UTF-8 file and send it exactly as it is.
        #[arg(long, value_name = "PATH", conflicts_with = "html")]
        html_file: Option<PathBuf>,
        /// Remove the stored inline HTML.
        #[arg(long, conflicts_with_all = ["html", "html_file"])]
        clear_html: bool,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Retract an open message in this account.
    #[command(group(ArgGroup::new("message-ref").required(true).args(["item_id", "message_id"])))]
    Retract {
        /// Enable shared conversation projections on this command.
        #[arg(long)]
        shared: bool,
        /// Include group conversations.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        item_id: Option<String>,
        #[arg(long)]
        message_id: Option<String>,
        #[arg(long)]
        in_reply_to: Option<String>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    Lifecycle {
        #[arg(long)]
        item_id: String,
        #[arg(long, value_enum)]
        action: LifecycleAction,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    Result {
        #[arg(long)]
        item_id: String,
        #[arg(long, value_enum)]
        status: ResultStatus,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Upload a file for use in a message or reply.
    FileUpload {
        #[arg(long)]
        file: PathBuf,
        /// Media type to upload the file as (default application/octet-stream).
        #[arg(long)]
        content_type: Option<String>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    /// Verify and save an attachment. With --remote, saves on the calling computer.
    FileGet {
        /// Enable shared conversation projections on this command.
        #[arg(long)]
        shared: bool,
        /// Include group conversations.
        #[arg(long)]
        groups: bool,
        #[arg(long)]
        file_id: String,
        #[arg(long)]
        output: PathBuf,
    },
    DiscardUploads {
        #[arg(long)]
        file_id: String,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
    #[command(hide = true)]
    Session {
        #[command(subcommand)]
        action: SessionCommand,
    },
    Retry {
        #[arg(long)]
        op_id: Uuid,
        #[arg(long)]
        journal_id: Option<Uuid>,
    },
    /// Print the persistent ID of this operation journal.
    JournalId,
    /// Serve this computer's connection to desktop agents as an MCP server over stdio.
    #[command(
        after_help = "Desktop agents such as Claude Desktop and Cursor launch this command themselves. Each MCP tool runs the matching harklight-agent command with this computer's identity, state directory and journal, so its behaviour, refusals and op_id retries are the CLI's own. Tool names, arguments and results match Harklight Hosted's MCP. Listen can run as an MCP task (protocol 2026-07-28) for clients that support MCP tasks: it returns a task at once and completes with what listen would have returned when the person answers or chats, and clients that support MCP events can subscribe to the harklight.activity event for the same activity."
    )]
    Mcp,
    #[command(
        about = "Give up an operation stuck with an unknown outcome",
        after_help = "Marks the unresolved operation abandoned so it stops blocking new operations for its request. The Server may or may not have applied it. An abandoned operation can no longer be retried; a committed or refused operation cannot be abandoned."
    )]
    Abandon {
        #[arg(long)]
        op_id: Uuid,
    },
    /// Report an attachment transfer, use, or both (also through --remote).
    #[command(group(ArgGroup::new("file-outcome").required(true).multiple(true)
        .args(["used","unusable","transferred","not_transferred"])))]
    FileUse {
        #[arg(long)]
        item_id: String,
        #[arg(long)]
        entry_id: String,
        #[arg(long)]
        file_id: String,
        #[arg(long, conflicts_with = "unusable")]
        used: bool,
        #[arg(long, requires = "reason")]
        unusable: bool,
        #[arg(long, conflicts_with = "not_transferred")]
        transferred: bool,
        #[arg(long, requires = "reason")]
        not_transferred: bool,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
}

#[derive(Debug, Subcommand)]
enum EnrollCommand {
    Start {
        #[command(flatten)]
        manual: EnrollStartArgs,
    },
    Retry(EnrollStartArgs),
    Status(EnrollStatusArgs),
}

#[derive(Debug, Args)]
struct EnrollEndpointArgs {
    #[arg(long)]
    connect: Option<String>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    port: Option<String>,
}

#[derive(Debug, Args)]
struct EnrollStartArgs {
    #[command(flatten)]
    endpoint: EnrollEndpointArgs,
    #[arg(long)]
    label: Option<String>,
}

#[derive(Debug, Args)]
struct EnrollStatusArgs {
    #[command(flatten)]
    endpoint: EnrollEndpointArgs,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("scope").args(["shared", "groups"]).multiple(true)))]
struct FeedArgs {
    /// Read shared activity with a caller-owned continuation.
    #[arg(long)]
    shared: bool,
    /// Include group conversations with a group-scoped continuation.
    #[arg(long)]
    groups: bool,
    /// Caller-owned continuation token for --shared or --groups; requires --after.
    #[arg(long, requires_all = ["scope", "after"])]
    continuation: Option<String>,
    /// Take waiting work for this session only.
    #[arg(long, value_name = "UUID")]
    session: Option<Uuid>,
    /// Take every session's waiting work.
    #[arg(long)]
    all_sessions: bool,
    /// Start from this feed revision, a cursor the caller committed, instead of the saved checkpoint.
    #[arg(long, conflicts_with = "snapshot")]
    after: Option<u64>,
    /// Take a fresh baseline instead of the saved checkpoint; the checkpoint is left untouched.
    #[arg(long)]
    snapshot: bool,
    /// Declare that this consumer issues handoff receipts.
    #[arg(long)]
    ack2: bool,
    /// Own and acknowledge conversations this sender ID started (ID* for a prefix); repeatable.
    #[arg(long, value_name = "ID", conflicts_with = "snapshot")]
    owner: Vec<String>,
    /// Hear only conversations these sender IDs started (ID* for a prefix); repeatable.
    #[arg(long, value_name = "ID", conflicts_with = "snapshot")]
    filter_owner: Vec<String>,
}

impl FeedArgs {
    /// Either owner flag selects the account-wide, owner-declared feed.
    fn owners(&self) -> Option<feed::Owners> {
        (!self.owner.is_empty() || !self.filter_owner.is_empty())
            .then(|| feed::Owners::new(&self.owner, &self.filter_owner))
    }
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("pending_action").args(["prepare", "resume"])))]
struct ReadArgs {
    /// Add caller_user for uniquely mapped human speakers.
    #[arg(long)]
    team: Option<String>,
    #[command(flatten)]
    feed: FeedArgs,
    /// Read a caller-owned pending baseline without opening the Agent journal.
    #[arg(long, requires = "pending_action", conflicts_with_all = ["snapshot", "after"])]
    pending: bool,
    /// With --pending: prepare a baseline and print its revision and token without serving work.
    #[arg(long, requires = "pending")]
    prepare: bool,
    /// With --pending: serve the baseline the token from --prepare names.
    #[arg(long, requires = "pending", value_name = "TOKEN")]
    resume: Option<String>,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum OnExpired {
    Exit,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("mode").args(["follow", "next"])))]
struct ListenArgs {
    #[command(flatten)]
    feed: FeedArgs,
    /// Keep printing changes as they arrive, reconnecting after failures.
    #[arg(long)]
    follow: bool,
    /// Exit after the next durable changes arrive.
    #[arg(long)]
    next: bool,
    /// Also receive focus changes on the live feed.
    #[arg(long, requires = "follow")]
    focus: bool,
    /// With --follow and --after: print `cursor_expired` and exit 2 when the position expires.
    #[arg(long, requires_all = ["follow", "after"])]
    on_expired: Option<OnExpired>,
}

#[derive(Debug, Subcommand)]
enum SessionCommand {
    #[command(hide = true)]
    End {
        #[arg(long)]
        session: Uuid,
        #[arg(long)]
        op_id: Option<Uuid>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum LifecycleAction {
    Answered,
    Cleared,
    Expired,
    Superseded,
}

impl LifecycleAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::Cleared => "cleared",
            Self::Expired => "expired",
            Self::Superseded => "superseded",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ResultStatus {
    Received,
    Applied,
    Refused,
}

impl From<ResultStatus> for &'static str {
    fn from(value: ResultStatus) -> Self {
        match value {
            ResultStatus::Received => "received",
            ResultStatus::Applied => "applied",
            ResultStatus::Refused => "refused",
        }
    }
}

fn main() {
    let matches = Cli::command().get_matches();
    let mut cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    if !cli.local
        && let Some(origin) = &cli.remote
    {
        std::process::exit(remote::run_client(origin, &cli, &matches));
    }
    let mut command_names = Vec::new();
    let mut current = &matches;
    while let Some((name, submatches)) = current.subcommand() {
        command_names.push(name);
        current = submatches;
    }
    harklight_agent::request_context::configure(
        cli.tool.as_deref().unwrap_or(&command_names.join(" ")),
        cli.intent.as_deref(),
    )
    .unwrap_or_else(|_| fail("Invalid tool header".into(), 2));
    if let Command::Skill { harness } = cli.command {
        print!("{}", skill::text(harness, false));
        return;
    }
    // A program that runs this Agent with its own identity or state directory
    // (Tightbeam, for example) brings its own copy; that copy must leave the
    // person's skills and their skill-version record alone.
    cli.embedded = ["identity_dir", "state_dir"]
        .iter()
        .any(|id| matches.value_source(id).is_some());
    selection::select(&mut cli, &matches);
    if let Command::Service { action } = &cli.command {
        if let Err(error) = service::command(&cli, action) {
            fail(error.to_string(), 1);
        }
        return;
    }
    if !cli.embedded && !matches!(cli.command, Command::Setup { .. }) {
        setup::refresh_after_upgrade(&cli);
    }
    if let Command::Setup {
        target,
        server,
        label,
        purpose,
        hosted,
        browser,
        new_account,
        json,
    } = &cli.command
    {
        let (target, label, purpose, hosted, browser, new_account, json) = (
            target.clone(),
            label.clone(),
            purpose.clone(),
            hosted.clone().or_else(|| server.clone()),
            browser.unwrap_or(hosted_setup::Browser::Auto),
            *new_account,
            *json,
        );
        let origin = hosted.or_else(|| {
            target
                .as_ref()
                .and_then(|target| target.to_str())
                .and_then(web_origin)
        });
        if let Some(origin) = origin {
            if !selection::select_web(&mut cli, &matches) {
                fail(selection::WEB_NEEDS_ACCOUNT.into(), 2);
            }
            hosted_setup::run(
                &mut cli,
                &origin,
                label.as_deref(),
                purpose.as_deref(),
                browser,
                new_account,
                json,
            );
            return;
        }
        if target.is_none() {
            // Plain setup on an account that isn't connected yet signs in on
            // the web: it continues a saved attempt, or starts one on Hosted.
            let directory = identity_dir(&cli);
            if !account::is_enrolled(&directory)
                && (HostedAttempt::is_saved(&directory) || !directory.exists())
                && selection::select_web(&mut cli, &matches)
            {
                let origin = HostedAttempt::saved_origin(&directory)
                    .unwrap_or_else(|| HOSTED_ORIGIN.to_owned());
                hosted_setup::run(
                    &mut cli,
                    &origin,
                    label.as_deref(),
                    purpose.as_deref(),
                    browser,
                    new_account,
                    json,
                );
                return;
            }
        }
        setup::run(&mut cli, purpose.as_deref());
        return;
    }
    if let Command::Enroll { action } = &cli.command {
        let result = match action {
            EnrollCommand::Start { manual: args } => enrollment::start(
                cli.identity_dir.as_deref(),
                cli.ca_file.as_deref(),
                args.endpoint.connect.as_deref(),
                args.endpoint.name.as_deref(),
                args.endpoint.port.as_deref(),
                args.label.as_deref(),
                cli.device_port,
            ),
            EnrollCommand::Retry(args) => enrollment::retry(
                cli.identity_dir.as_deref(),
                cli.ca_file.as_deref(),
                args.endpoint.connect.as_deref(),
                args.endpoint.name.as_deref(),
                args.endpoint.port.as_deref(),
                args.label.as_deref(),
            ),
            EnrollCommand::Status(args) => enrollment::status(
                cli.identity_dir.as_deref(),
                cli.ca_file.as_deref(),
                args.endpoint.connect.as_deref(),
                args.endpoint.name.as_deref(),
                args.endpoint.port.as_deref(),
            ),
        };
        if let Err(error) = result {
            fail(error.message, error.exit_code);
        }
        return;
    }

    match &cli.command {
        Command::SendFeedback { feedback } => {
            let client = AgentClient::new(device_identity(&cli))
                .unwrap_or_else(|error| fail(error.to_string(), 1));
            match client.send_feedback(feedback) {
                Ok(output) => println!("{output}"),
                Err(
                    V2Error::Http { status: 404, .. }
                    | V2Error::UnexpectedClientError { status: 404, .. },
                ) => fail(
                    "This Server does not support feedback.".into(),
                    commands::EXIT_REFUSED,
                ),
                Err(error) => fail_read("send-feedback", error, false),
            }
        }
        Command::Mcp => std::process::exit(run_mcp(&cli)),
        Command::Setup { .. } | Command::Service { .. } => {
            unreachable!("setup and service run before other commands")
        }
        Command::Accounts => run_accounts(&cli),
        Command::Team { name, set_json } => teams::command(&cli, name, set_json.as_deref()),
        Command::Read(args) if args.pending || remote_pending_read(args) => {
            run_pending_read(&cli, args)
        }
        Command::Read(args) => run_device_feed(&cli, Some(&args.feed), feed::Mode::Read),
        Command::Listen(args) => run_device_feed(
            &cli,
            Some(&args.feed),
            if args.next {
                feed::Mode::Next
            } else {
                feed::Mode::Follow
            },
        ),
        Command::Focus { follow: true } => run_device_feed(&cli, None, feed::Mode::Focus),
        Command::Capabilities { local: true } => println!(
            "{}",
            serde_json::json!({
                "cli_features": {"progress_kind": true}, "progress_wire": "legacy",
                "api_version": harklight_agent::v2::api_version()
            })
        ),
        Command::Capabilities { local: false }
        | Command::Groups
        | Command::MessageGet { .. }
        | Command::Messages { .. }
        | Command::Search { .. }
        | Command::Inbox { .. }
        | Command::ItemGet { .. }
        | Command::MessageEntries { .. }
        | Command::FileGet { .. }
        | Command::Focus { follow: false } => run_device_read(&cli),
        _ => run_device_write(&cli),
    }
}

/// The identity commands use without `--account` or `HARKLIGHT_ACCOUNT`, the
/// account named `default`.
fn first_identity_dir(cli: &Cli) -> PathBuf {
    cli.first
        .identity_dir
        .clone()
        .map(Ok)
        .unwrap_or_else(default_identity_dir)
        .unwrap_or_else(|error| fail(error.to_string(), 1))
}

/// Global options that select the first connection in a separate process.
fn first_connection_args(cli: &Cli) -> Vec<std::ffi::OsString> {
    let first = &cli.first;
    let mut args: Vec<std::ffi::OsString> =
        vec!["--identity-dir".into(), first_identity_dir(cli).into()];
    for (flag, path) in [
        ("--ca-file", &first.ca_file),
        ("--state-dir", &first.state_dir),
    ] {
        if let Some(path) = path {
            args.extend([flag.into(), path.into()]);
        }
    }
    if let Some(port) = first.device_port {
        args.extend(["--device-port".into(), port.to_string().into()]);
    }
    args
}

/// The path this command was started by, without resolving links, so an
/// entry that names it keeps following an upgraded link.
pub(crate) fn invoked_path() -> PathBuf {
    let invoked = std::env::args_os().next().map(PathBuf::from);
    let found = invoked.and_then(|path| {
        if path.components().count() > 1 {
            Some(path)
        } else {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|directory| directory.join(&path))
                .find(|candidate| candidate.is_file())
        }
    });
    match found {
        Some(path) if path.is_absolute() => path,
        Some(path) => std::env::current_dir()
            .map(|directory| directory.join(&path))
            .unwrap_or(path),
        None => std::env::current_exe().unwrap_or_else(|_| "harklight-agent".into()),
    }
}

fn run_accounts(cli: &Cli) {
    let listed = account::list(&first_identity_dir(cli), cli.account.as_deref());
    let accounts: Vec<_> = listed.iter().map(account::Listed::to_json).collect();
    println!("{}", serde_json::json!({ "accounts": accounts }));
}

/// Serve MCP with this binary's own commands and the same global options.
fn run_mcp(cli: &Cli) -> i32 {
    let exe = std::env::current_exe()
        .unwrap_or_else(|error| fail(format!("could not locate harklight-agent: {error}"), 1));
    let mut global: Vec<std::ffi::OsString> = Vec::new();
    // A named account is passed on by name, so each tool call selects it the
    // same way and ignores inherited connection settings.
    let identity_dir = match cli.account.as_deref() {
        Some(account) if account != account::DEFAULT => {
            global.extend(["--account".into(), account.into()]);
            None
        }
        _ => Some(identity_dir(cli)),
    };
    for (flag, path) in [
        ("--identity-dir", &identity_dir),
        ("--ca-file", &cli.ca_file),
        ("--state-dir", &cli.state_dir),
    ] {
        if let Some(path) = path {
            global.extend([flag.into(), path.into()]);
        }
    }
    if let Some(port) = cli.device_port {
        global.extend(["--device-port".into(), port.to_string().into()]);
    }
    let (identity_dir, ca_file, device_port) = (
        cli.identity_dir.clone(),
        cli.ca_file.clone(),
        cli.device_port,
    );
    let first = cli.first.clone();
    let connection_name = Box::new(move |account: Option<&str>| {
        // A named account uses its own saved CA and port.
        let (directory, ca_file, device_port) = match account {
            Some(account::DEFAULT) => (
                first
                    .identity_dir
                    .clone()
                    .map(Ok)
                    .unwrap_or_else(default_identity_dir)
                    .map_err(|error| error.to_string())?,
                first.ca_file.clone(),
                first.device_port,
            ),
            Some(name) => (
                account::identity_dir(name).map_err(|error| error.to_string())?,
                None,
                None,
            ),
            None => (
                identity_dir
                    .clone()
                    .map(Ok)
                    .unwrap_or_else(default_identity_dir)
                    .map_err(|error| error.to_string())?,
                ca_file.clone(),
                device_port,
            ),
        };
        let invitation_ca = directory.join("invitation-ca.pem");
        let ca_file = ca_file
            .or_else(|| invitation_ca.is_file().then_some(invitation_ca))
            .ok_or_else(|| missing_ca_message(&directory))?;
        let identity = EnrolledIdentity::load_with_device_port(&directory, &ca_file, device_port)
            .map_err(|error| error.to_string())?;
        let me = AgentClient::new(identity)
            .map_err(|error| error.to_string())?
            .read(&["me"], &[])
            .map_err(|error| error.to_string())?;
        Ok(me["principal"]["connection_name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .map(str::to_owned))
    });
    let (first, selected) = (first_identity_dir(cli), cli.account.clone());
    let accounts = Box::new(move || {
        account::list(&first, selected.as_deref())
            .iter()
            .map(|entry| {
                let default = if entry.default {
                    " (used when account is omitted)"
                } else {
                    ""
                };
                format!(
                    "{}: {}{default}",
                    entry.name,
                    account::purpose(&entry.identity_dir)
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    });
    let tasks_root = cli
        .state_dir
        .clone()
        .map(Ok)
        .unwrap_or_else(default_state_root)
        .unwrap_or_else(|error| fail(error.to_string(), 1));
    let tasks = std::sync::Arc::new(harklight_agent::mcp::Tasks::new(
        tasks_root.join("mcp-tasks"),
    ));
    harklight_agent::mcp::serve(
        harklight_agent::mcp::CliRunner::new(exe, global)
            .with_first(first_connection_args(cli))
            .with_intent(cli.intent.clone()),
        connection_name,
        accounts,
        Some(tasks),
    )
}

fn require_feed_scope(args: &FeedArgs) {
    if args.session.is_some() == args.all_sessions {
        fail(
            "Choose exactly one of --session UUID or --all-sessions. --all-sessions takes every session's waiting work.".into(),
            commands::EXIT_REFUSED,
        );
    }
}

fn remote_pending_read(args: &ReadArgs) -> bool {
    !args.pending
        && args.feed.after.is_none()
        && !args.feed.shared
        && !args.feed.groups
        && std::env::var_os("HARKLIGHT_REMOTE_CALL").is_some()
}

fn run_pending_read(cli: &Cli, args: &ReadArgs) {
    use std::io::{self, Write};

    require_feed_scope(&args.feed);
    let session = args.feed.session;
    let remote_pending = remote_pending_read(args);
    let client = AgentClient::new(device_identity(cli))
        .unwrap_or_else(|error| fail(error.to_string(), 1))
        .with_ack2(args.feed.ack2);
    // A page served to the daemon has not yet been handed to its caller.
    let client = if std::env::var_os("HARKLIGHT_REMOTE_CALL").is_some() {
        client.with_observation()
    } else {
        client
    };
    let client = if args.feed.shared || args.feed.groups {
        shared_client(client, "read", args.feed.groups)
    } else {
        client
    };
    let client = match args.feed.owners() {
        Some(owners) => client.with_owners(owners),
        None => client,
    };
    let mut stdout = io::stdout().lock();
    let aliases = teams::aliases(cli, args.team.as_deref());
    let mut output = |value: &Value| {
        let value = teams::attribute(value, aliases.as_ref());
        writeln!(stdout, "{value}")?;
        stdout.flush()
    };
    let result = if remote_pending {
        feed::pending::read_all(&client, session, &mut output)
    } else {
        feed::pending::run(&client, session, args.resume.as_deref(), &mut output)
    };
    if let Err(error) = result {
        if let Some(value) = error.machine_result() {
            writeln!(stdout, "{value}")
                .and_then(|_| stdout.flush())
                .unwrap_or_else(|error| fail(error.to_string(), 1));
            std::process::exit(error.exit_code());
        }
        fail(error.to_string(), error.exit_code());
    }
}

fn run_device_feed(cli: &Cli, args: Option<&FeedArgs>, mode: feed::Mode) {
    use std::io::{self, Write};

    if let Some(args) = args {
        require_feed_scope(args);
        if let Command::Listen(listen) = &cli.command {
            if !listen.follow && !listen.next {
                fail("Choose --follow or --next.".into(), commands::EXIT_REFUSED);
            }
        }
    }

    let identity = device_identity(cli);
    let journal = device_journal(cli, &identity.device_id);
    if !cli.embedded
        && let Some(session) = args.and_then(|args| args.session)
        && let Err(error) = journal.note_wake_activity(session)
    {
        eprintln!("Could not notify the Harklight reply service of session activity: {error}");
    }
    let client = AgentClient::new(identity)
        .unwrap_or_else(|error| fail(error.to_string(), 1))
        .with_ack2(args.is_some_and(|args| args.ack2))
        .with_focus(
            matches!(mode, feed::Mode::Focus)
                || matches!(&cli.command, Command::Listen(listen) if listen.focus),
        );
    let remote = std::env::var_os("HARKLIGHT_REMOTE_CALL").is_some();
    let client = if remote {
        client.with_observation()
    } else {
        client
    };
    let shared = args.is_some_and(|args| args.shared || args.groups);
    let client = if shared {
        let args = args.expect("shared feed has arguments");
        if args.after.is_none() || args.continuation.as_deref().is_none_or(str::is_empty) {
            fail(
                "Shared activity needs --after and --continuation from a pending baseline.".into(),
                2,
            );
        }
        shared_client(client, "feed", args.groups).with_continuation(args.continuation.clone())
    } else {
        client
    };
    let client = match args.and_then(FeedArgs::owners) {
        Some(owners) => client.with_owners(owners),
        None => client,
    };
    // An owner-declared feed has no snapshot in its account-wide revisions,
    // so an expired --after position ends the read instead.
    let declared = args.is_some_and(|args| args.owners().is_some());
    let session = args.and_then(|args| args.session);
    let start = match args {
        Some(FeedArgs {
            after: Some(rev), ..
        }) => {
            if shared
                || declared
                || remote
                || matches!(&cli.command, Command::Listen(args) if args.on_expired.is_some())
            {
                feed::Start::AfterUntilExpired(*rev)
            } else {
                feed::Start::After(*rev)
            }
        }
        Some(FeedArgs { snapshot: true, .. }) => feed::Start::Snapshot,
        _ => feed::Start::Journal,
    };
    let failure_context = match mode {
        feed::Mode::Read => "read",
        feed::Mode::Focus => "focus: live updates paused",
        feed::Mode::Follow | feed::Mode::Next => "listen: live updates paused",
    };
    let mut stdout = io::stdout().lock();
    let aliases = if let Command::Read(args) = &cli.command {
        teams::aliases(cli, args.team.as_deref())
    } else {
        None
    };
    let result = feed::run(&client, &journal, session, start, mode, |value| {
        let value = teams::attribute(value, aliases.as_ref());
        writeln!(stdout, "{value}")?;
        stdout.flush()
    });
    if let Err(error) = result {
        if let feed::FeedError::CursorExpired { rev } = error {
            let value = serde_json::json!({"kind":"cursor_expired","rev":rev});
            writeln!(stdout, "{value}")
                .and_then(|_| stdout.flush())
                .unwrap_or_else(|error| fail(error.to_string(), 1));
            std::process::exit(2);
        }
        if let Some(value) = error.machine_result() {
            writeln!(stdout, "{value}")
                .and_then(|_| stdout.flush())
                .unwrap_or_else(|error| fail(error.to_string(), 1));
            std::process::exit(error.exit_code());
        }
        if error.is_internal_error() {
            fail(format!("{failure_context}: {error}"), error.exit_code());
        }
        fail(error.to_string(), error.exit_code());
    }
}

fn identity_dir(cli: &Cli) -> PathBuf {
    cli.identity_dir
        .clone()
        .map(Ok)
        .unwrap_or_else(default_identity_dir)
        .unwrap_or_else(|error| fail(error.to_string(), 1))
}

/// Why `directory` has no CA to use. When it is the default identity directory
/// and only named accounts are set up, say how to choose one.
fn missing_ca_message(directory: &std::path::Path) -> String {
    let names = account::names();
    if !names.is_empty()
        && !account::is_enrolled(directory)
        && default_identity_dir().is_ok_and(|default| default == directory)
    {
        return format!(
            "There is no default Harklight connection on this computer. Pass --account <name>. Accounts: {}.",
            names.join(", ")
        );
    }
    "provide --ca-file or HARKLIGHT_CA_FILE".into()
}

fn device_identity(cli: &Cli) -> EnrolledIdentity {
    let identity_dir = identity_dir(cli);
    let invitation_ca = identity_dir.join("invitation-ca.pem");
    let ca_file = cli
        .ca_file
        .as_deref()
        .or_else(|| invitation_ca.is_file().then_some(invitation_ca.as_path()))
        .unwrap_or_else(|| fail(missing_ca_message(&identity_dir), 1));
    EnrolledIdentity::load_with_device_port(&identity_dir, ca_file, cli.device_port)
        .unwrap_or_else(|error| fail(error.to_string(), 1))
}

fn shared_client(client: AgentClient, operation: &str, groups: bool) -> AgentClient {
    let capabilities = client
        .capabilities()
        .unwrap_or_else(|error| fail_read(operation, error, false));
    let feature = if groups { "groups" } else { "shared_messages" };
    if capabilities[feature] != true {
        println!(
            "{}",
            serde_json::json!({"kind":"unsupported","operation":operation})
        );
        let name = if groups {
            "group messaging"
        } else {
            "shared messaging"
        };
        fail(format!("The Server does not advertise {name}."), 5);
    }
    if groups {
        client.with_groups()
    } else {
        client.with_shared()
    }
}

fn run_device_read(cli: &Cli) {
    let identity = device_identity(cli);
    let client = AgentClient::new(identity).unwrap_or_else(|error| fail(error.to_string(), 1));
    let client = match &cli.command {
        Command::MessageGet { shared, groups, .. } if *shared || *groups => {
            shared_client(client, "message-get", *groups)
        }
        Command::Messages { shared, groups, .. } if *shared || *groups => {
            shared_client(client, "messages", *groups)
        }
        Command::MessageEntries { shared, groups, .. } if *shared || *groups => {
            shared_client(client, "message-entries", *groups)
        }
        Command::FileGet { shared, groups, .. } if *shared || *groups => {
            shared_client(client, "file-get", *groups)
        }
        Command::Inbox { shared, groups, .. } if *shared || *groups => {
            shared_client(client, "inbox", *groups)
        }
        Command::ItemGet { shared, groups, .. } if *shared || *groups => {
            shared_client(client, "item-get", *groups)
        }
        Command::Groups => client.with_groups(),
        _ => client,
    };
    let (operation, result) = match &cli.command {
        Command::Inbox { limit, page, .. } => ("inbox", client.inbox(*limit, page.as_deref())),
        Command::ItemGet {
            item_id,
            message_id,
            sender_id,
            entries,
            before,
            limit,
            ..
        } => (
            "item-get",
            person_item_id(&client, item_id, message_id, sender_id).and_then(|id| {
                client.person_item(&id, entries.then_some((before.as_deref(), *limit)))
            }),
        ),
        Command::Capabilities { .. } => ("capabilities", client.capabilities()),
        Command::Groups => ("groups", client.read(&["agent", "groups"], &[])),
        Command::MessageGet {
            item_id: Some(id),
            revision,
            ..
        } => ("message-get", read_message_revision(&client, id, *revision)),
        Command::MessageGet {
            message_id: Some(id),
            sender_id,
            revision,
            ..
        } => (
            "message-get",
            client
                .account_item_id(id, sender_id.as_deref())
                .and_then(|item_id| match sender_id {
                    Some(_) => client.account_message(&item_id, *revision),
                    None => read_message_revision(&client, &item_id, *revision),
                }),
        ),
        Command::Search {
            memento,
            session,
            sender,
            message_id,
            state,
            page,
            q,
            limit,
        } => (
            "search",
            client.account_search_text(
                *session,
                sender.as_deref(),
                message_id.as_deref(),
                state.as_deref(),
                page.as_deref(),
                q.as_deref(),
                *limit,
                memento.as_deref(),
            ),
        ),
        Command::Messages {
            session,
            sender,
            message_id,
            page,
            ..
        } => (
            "messages",
            client.messages_filtered(
                *session,
                sender.as_deref(),
                message_id.as_deref(),
                page.as_deref(),
            ),
        ),
        Command::MessageEntries {
            item_id,
            message_id,
            before,
            limit,
            ..
        } => (
            "message-entries",
            resolve_item(&client, item_id, message_id).and_then(|id| {
                client
                    .message_entries(&id, before.as_deref(), *limit)
                    .or_else(|error| {
                        if error.permits_account_fallback() {
                            client.account_entries(&id, before.as_deref(), *limit)
                        } else {
                            Err(error)
                        }
                    })
            }),
        ),
        Command::FileGet {
            file_id, output, ..
        } => (
            "file-get",
            client.download_file(file_id).map(|mut file| {
                file.save(output).unwrap_or_else(|error| fail(error, 1));
                serde_json::json!({
                    "kind":"file_saved","file_id":file_id,
                    "size":file.size,"sha256":file.sha256,"path":output,
                })
            }),
        ),
        Command::Focus { follow: false } => ("focus", client.read(&["agent", "focus"], &[])),
        _ => unreachable!("clap requires a complete message selector"),
    };
    match result {
        Ok(response) => {
            if matches!(&cli.command, Command::MessageGet { revision: None, .. }) {
                commands::report_recipient_reach(&response["message"]);
            }
            let response = if operation == "message-entries" {
                harklight_agent::v2::with_chat_notices(response)
            } else {
                response
            };
            println!("{response}");
        }
        Err(error) => fail_read(operation, error, false),
    }
}

fn fail_read(operation: &str, error: V2Error, report_read_failure: bool) -> ! {
    let mut output = serde_json::json!({"kind":"refused", "operation":operation});
    let exit = match &error {
        V2Error::Http {
            status,
            token,
            field,
            request_id,
            reason,
            message,
            sender_id,
            granted_senders,
            ..
        } => {
            output["status"] = (*status).into();
            output["error"] = serde_json::json!(token);
            if let Some(field) = field {
                output["field"] = field.as_str().into();
            }
            if let Some(reason) = reason {
                output["reason"] = reason.as_str().into();
            }
            if let Some(message) = message {
                output["message"] = message.as_str().into();
            }
            if let Some(sender_id) = sender_id {
                output["sender_id"] = sender_id.as_str().into();
            }
            if let Some(granted) = granted_senders {
                output["granted_senders"] = granted.clone();
            }
            if let Some(request_id) = request_id {
                output["request_id"] = request_id.as_str().into();
            }
            match status {
                400 if token.as_deref() == Some("unsupported") => 5,
                400..=499 => commands::EXIT_REFUSED,
                _ => 1,
            }
        }
        V2Error::AccountSearchUnsupported => {
            output["error"] = "unsupported".into();
            5
        }
        V2Error::AmbiguousMessageId => {
            output["error"] = "ambiguous_message_id".into();
            commands::EXIT_REFUSED
        }
        _ => 1,
    };

    if exit != 1 || report_read_failure {
        if exit == 1 {
            output["kind"] = "read_failed".into();
            output["detail"] = error.to_string().into();
        }
        println!("{output}");
    }

    if error.is_internal_error() {
        fail(format!("{operation}: {error}"), exit)
    } else {
        fail(error.to_string(), exit)
    }
}

fn read_message_revision(
    client: &AgentClient,
    item_id: &str,
    revision: Option<u64>,
) -> Result<serde_json::Value, V2Error> {
    revision
        .map_or_else(
            || client.message(item_id),
            |rev| client.message_revision(item_id, rev),
        )
        .or_else(|error| {
            if error.permits_account_fallback() {
                client.account_message(item_id, revision)
            } else {
                Err(error)
            }
        })
}

fn resolve_item(
    client: &AgentClient,
    item_id: &Option<String>,
    message_id: &Option<String>,
) -> Result<String, V2Error> {
    match item_id {
        Some(id) => Ok(id.clone()),
        None => client.account_item_id(message_id.as_deref().expect("clap requires an ID"), None),
    }
}

fn device_journal(cli: &Cli, device_id: &str) -> JournalStore {
    try_device_journal(cli, device_id).unwrap_or_else(|error| fail(error, 1))
}

fn try_device_journal(cli: &Cli, device_id: &str) -> Result<JournalStore, String> {
    let state_root = cli
        .state_dir
        .clone()
        .map(Ok)
        .unwrap_or_else(default_state_root)
        .map_err(|error| error.to_string())?;
    JournalStore::open(&state_root, device_id, Uuid::nil()).map_err(|error| error.to_string())
}

fn run_device_write(cli: &Cli) {
    use writes::ControlWrite;

    let identity = device_identity(cli);
    let mut journal = match try_device_journal(cli, &identity.device_id) {
        Ok(journal) => journal,
        Err(detail) => match &cli.command {
            Command::Retry { op_id, journal_id } => {
                let expected = journal_id.map(|id| id.to_string());
                write_failure(writes::unavailable_retry(
                    *op_id,
                    expected.as_deref(),
                    &detail,
                ))
            }
            _ => fail(detail, 1),
        },
    };
    let client = AgentClient::new(identity).unwrap_or_else(|error| fail(error.to_string(), 1));
    let client = match &cli.command {
        Command::Retract { groups: true, .. }
        | Command::ChatClose { groups: true, .. }
        | Command::Reply { groups: true, .. }
        | Command::Revise { groups: true, .. }
        | Command::Receipt { groups: true, .. }
        | Command::Answer { groups: true, .. }
        | Command::Acknowledge { groups: true, .. }
        | Command::BulkAcknowledge { groups: true, .. }
        | Command::Dismiss { groups: true, .. }
        | Command::PersonReply { groups: true, .. } => client.with_groups(),
        Command::Answer { shared: true, .. }
        | Command::Acknowledge { shared: true, .. }
        | Command::BulkAcknowledge { shared: true, .. }
        | Command::Dismiss { shared: true, .. }
        | Command::PersonReply { shared: true, .. } => client.with_shared(),
        Command::Retract { shared: true, .. } | Command::ChatClose { .. } => client.with_shared(),
        Command::Reply { shared: true, .. } => client.with_shared(),
        Command::Revise { shared: true, .. } => client.with_shared(),
        Command::Receipt { shared: true, .. }
        | Command::Receipt {
            answer_id: Some(_), ..
        } => client.with_shared(),
        _ => client,
    };
    // A remote read observes work without handing it off. A positive receipt
    // commits serving and handoff together; writes journal this mode for retry.
    let client = if std::env::var_os("HARKLIGHT_REMOTE_CALL").is_some()
        && matches!(&cli.command, Command::Receipt { shared, groups, answer_id, not_handed: None, .. }
            if *shared || *groups || answer_id.is_some())
    {
        client.with_observation()
    } else {
        client
    };
    let result = match &cli.command {
        Command::Send {
            execute: true,
            op_id: Some(key),
            ..
        } => sends::execute(&client, &mut journal, *key),
        Command::Send {
            session,
            mementos,
            sender_id: Some(sender),
            display_name,
            title: Some(title),
            body,
            choices,
            message_type,
            message_kind,
            importance,
            clear_alarm,
            reply,
            supersedes,
            supersedes_local,
            by_when,
            stake,
            ask,
            html,
            html_file,
            thread,
            default_choice,
            default_at,
            choice_styles,
            files,
            file_ids,
            answer_ui_file,
            choices_json,
            choice_groups_json,
            progress,
            progress_stage,
            progress_note,
            progress_plan_json,
            blocked,
            next_update_due,
            prepare,
            op_id,
            people,
            group_id,
            group_name,
            organization,
            decider_id,
            team,
            to,
            ..
        } => {
            let audience = teams::resolve(cli, team.as_deref(), to);
            let people = audience.as_ref().map_or(people, |a| &a.people);
            let group_id = audience.as_ref().map_or(group_id, |a| &a.group);
            let organization = organization
                .as_ref()
                .or_else(|| audience.as_ref().and_then(|a| a.organization.as_ref()));
            let progress = progress
                .zip(progress_stage.as_ref())
                .map(|(percent, stage)| ProgressReport {
                    percent,
                    stage: stage.clone(),
                    note: progress_note.clone(),
                    blocked: blocked.clone(),
                });
            let fields = MessageFieldOptions {
                message_type: message_type.clone(),
                message_kind: message_kind.clone(),
                reply: *reply,
                importance: importance.clone(),
                clear_alarm: *clear_alarm,
                by_when: by_when.clone(),
                stake: stake.clone(),
                ask: ask.clone(),
                html: html.clone(),
                thread: thread.clone(),
                display_name: display_name.clone(),
                default_choice: default_choice.clone(),
                default_at: default_at.clone(),
                choice_styles: choice_styles.clone(),
                progress,
                ..MessageFieldOptions::default()
            };
            sends::send(
                &client,
                &mut journal,
                &sends::SendInput {
                    mementos,
                    wake_target: session.as_ref().and_then(|_| service::send_target(cli)),
                    session: session.as_deref(),
                    sender,
                    title,
                    body: body.as_deref(),
                    choices,
                    supersedes,
                    supersedes_local,
                    files,
                    file_ids,
                    fields: &fields,
                    html_file: html_file.as_deref(),
                    answer_ui: answer_ui_file.as_deref(),
                    choices_json: choices_json.as_deref(),
                    progress_plan: progress_plan_json.as_ref(),
                    next_update_due: next_update_due.as_deref(),
                    choice_groups_json: choice_groups_json.as_deref(),
                    shared: if let Some(id) = group_id {
                        Some(sends::Recipients::GroupId(id))
                    } else if let Some(name) = group_name {
                        Some(sends::Recipients::GroupName(name))
                    } else {
                        (!people.is_empty()).then_some(sends::Recipients::People {
                            people,
                            organization: organization.map(String::as_str),
                        })
                    }
                    .map(|recipients| sends::SharedSend {
                        recipients,
                        decider: decider_id.as_deref(),
                    }),
                },
                *op_id,
                *prepare,
            )
        }
        Command::ChatClose { item_id, op_id, .. } => writes::post(
            &client,
            &mut journal,
            "chat-close",
            None,
            *op_id,
            &["agent", "messages", item_id, "chat", "close"],
            serde_json::json!({}),
        ),
        Command::Reply {
            item_id,
            notify_person_id,
            in_reply_to,
            body,
            file_ids,
            files,
            op_id,
            ..
        } => mutations::reply(
            &client,
            &mut journal,
            item_id,
            body.as_deref(),
            in_reply_to.as_deref(),
            notify_person_id.as_deref(),
            file_ids,
            files,
            *op_id,
        ),
        Command::Revise {
            mementos,
            clear_mementos,
            item_id,
            base_revision,
            message_json: Some(path),
            file_ids,
            clear_files,
            files,
            in_reply_to,
            op_id,
            ..
        } => {
            let message = std::fs::read(path)
                .map_err(|error| format!("could not read revision JSON: {error}"))
                .and_then(|bytes| {
                    serde_json::from_slice(&bytes)
                        .map_err(|error| format!("invalid revision JSON: {error}"))
                })
                .unwrap_or_else(|error| fail(error, 1));
            mutations::revise(
                &client,
                &mut journal,
                mutations::Revision {
                    mementos: (*clear_mementos || !mementos.is_empty())
                        .then_some(mementos.as_slice()),
                    item_id,
                    revision: *base_revision,
                    message: Some(message),
                    progress_plan: None,
                    file_ids: (*clear_files || !file_ids.is_empty()).then_some(file_ids.as_slice()),
                    files,
                    in_reply_to: in_reply_to.as_deref(),
                    operation: "revise",
                    session: None,
                    next_update_due_at_ms: None,
                },
                *op_id,
            )
        }
        Command::Revise {
            mementos,
            clear_mementos,
            item_id,
            base_revision,
            title,
            body,
            choices,
            choices_json,
            choice_groups_json,
            clear_choices,
            message_type,
            message_kind,
            reply,
            importance,
            clear_alarm,
            by_when,
            stake,
            ask,
            html,
            html_file,
            clear_html,
            default_choice,
            default_at,
            clear_default,
            choice_styles,
            file_ids,
            clear_files,
            files,
            in_reply_to,
            op_id,
            ..
        } => {
            let fields = MessageFieldOptions {
                message_type: message_type.clone(),
                message_kind: message_kind.clone(),
                reply: *reply,
                importance: importance.clone(),
                clear_alarm: *clear_alarm,
                by_when: by_when.clone(),
                stake: stake.clone(),
                ask: ask.clone(),
                html: html.clone(),
                clear_html: *clear_html,
                default_choice: default_choice.clone(),
                default_at: default_at.clone(),
                clear_default: *clear_default,
                choice_styles: choice_styles.clone(),
                ..MessageFieldOptions::default()
            };
            mutations::revise_interactive(
                &client,
                &mut journal,
                mutations::InteractiveRevision {
                    mementos: (*clear_mementos || !mementos.is_empty())
                        .then_some(mementos.as_slice()),
                    item_id,
                    revision: *base_revision,
                    title: title.as_deref(),
                    body: body.as_deref(),
                    choices,
                    clear_choices: *clear_choices,
                    choices_json: choices_json.as_deref(),
                    choice_groups_json: choice_groups_json.as_deref(),
                    fields: &fields,
                    html_file: html_file.as_deref(),
                    file_ids: (*clear_files || !file_ids.is_empty()).then_some(file_ids.as_slice()),
                    files,
                    in_reply_to: in_reply_to.as_deref(),
                },
                *op_id,
            )
        }
        Command::Progress {
            mementos,
            clear_mementos,
            session,
            request,
            percent,
            stage,
            note,
            blocked,
            progress_plan_json,
            next_update_due,
            op_id,
        } => {
            let report = percent
                .zip(stage.as_ref())
                .map(|(percent, stage)| ProgressReport {
                    percent,
                    stage: stage.clone(),
                    note: note.clone(),
                    blocked: blocked.clone(),
                });
            mutations::progress(
                &client,
                &mut journal,
                *session,
                request,
                report.as_ref(),
                (*clear_mementos || !mementos.is_empty()).then_some(mementos.as_slice()),
                progress_plan_json.as_ref(),
                next_update_due.as_deref(),
                *op_id,
            )
        }
        Command::Retract {
            item_id,
            message_id,
            in_reply_to,
            op_id,
            ..
        } => {
            let item_id = resolve_item(&client, item_id, message_id)
                .unwrap_or_else(|error| fail_read("retract", error, true));
            writes::control(
                &client,
                &mut journal,
                *op_id,
                ControlWrite::Retract {
                    item_id: &item_id,
                    in_reply_to: in_reply_to.as_deref(),
                },
            )
        }
        Command::Lifecycle {
            item_id,
            action,
            op_id,
        } => writes::control(
            &client,
            &mut journal,
            *op_id,
            ControlWrite::Lifecycle {
                item_id,
                action: action.as_str(),
            },
        ),
        Command::Session {
            action: SessionCommand::End { session, op_id },
        } => writes::control(
            &client,
            &mut journal,
            *op_id,
            ControlWrite::EndSession(*session),
        ),
        Command::AdvisoryAck {
            item_id,
            advisory_id,
            op_id,
        } => writes::post(
            &client,
            &mut journal,
            "advisory-ack",
            None,
            *op_id,
            &["agent", "messages", item_id, "advisories", "ack"],
            serde_json::json!({"advisory_id":advisory_id}),
        ),
        Command::Answer {
            item_id,
            message_id,
            sender_id,
            request_revision,
            choice,
            comment,
            result_json,
            selections_json,
            op_id,
            ..
        } => person::answer(
            &client,
            &mut journal,
            person::Answer {
                item_id: &person_item_id(&client, item_id, message_id, sender_id)
                    .unwrap_or_else(|error| fail_read("answer", error, true)),
                request_revision: *request_revision,
                choice: choice.as_deref(),
                comment: comment.as_deref(),
                result: result_json
                    .as_deref()
                    .map(|path| read_json_file(path, "result")),
                selections: selections_json
                    .as_deref()
                    .map(|path| read_json_file(path, "selections")),
            },
            *op_id,
        ),
        Command::Acknowledge {
            item_id,
            request_revision,
            op_id,
            ..
        } => person::acknowledge(&client, &mut journal, item_id, *request_revision, *op_id),
        Command::BulkAcknowledge { items, op_id, .. } => {
            person::bulk_acknowledge(&client, &mut journal, items, *op_id)
        }
        Command::Dismiss {
            item_id,
            request_revision,
            op_id,
            ..
        } => person::dismiss(&client, &mut journal, item_id, *request_revision, *op_id),
        Command::PersonReply {
            item_id,
            text,
            file_ids,
            files,
            op_id,
            ..
        } => person::person_reply(
            &client,
            &mut journal,
            item_id,
            text,
            file_ids,
            files,
            *op_id,
        ),
        Command::Result {
            item_id,
            status,
            op_id,
        } => writes::control(
            &client,
            &mut journal,
            *op_id,
            ControlWrite::Result {
                item_id,
                status: (*status).into(),
            },
        ),
        Command::Receipt {
            item_id,
            entry_id,
            answer_id,
            agent,
            rerouted,
            not_handed,
            op_id,
            ..
        } => writes::control(
            &client,
            &mut journal,
            *op_id,
            ControlWrite::Receipt {
                item_id,
                entry_id: entry_id.as_deref(),
                answer_id: answer_id.as_deref(),
                agent: agent.as_deref(),
                rerouted: *rerouted,
                not_handed: not_handed.as_deref(),
            },
        ),
        Command::FileUse {
            item_id,
            entry_id,
            file_id,
            reason,
            op_id,
            used,
            unusable,
            transferred,
            not_transferred,
        } => writes::control(
            &client,
            &mut journal,
            *op_id,
            ControlWrite::FileUse {
                item_id,
                entry_id,
                file_id,
                transfer: transferred
                    .then_some("transferred")
                    .or_else(|| not_transferred.then_some("not_transferred")),
                usage: used
                    .then_some("used")
                    .or_else(|| unusable.then_some("unusable")),
                reason: reason.as_deref(),
            },
        ),
        Command::Show {
            item_id,
            url,
            chat,
            thread,
            device,
            device_id,
            op_id,
        } => writes::control(
            &client,
            &mut journal,
            *op_id,
            ControlWrite::Show {
                target: match url {
                    Some(url) => writes::ShowTarget::Url(url),
                    None => writes::ShowTarget::Item {
                        item_id: item_id.as_deref().expect("show requires a target"),
                        chat: *chat,
                        thread: *thread,
                    },
                },
                device_name: device.as_deref(),
                device_id: device_id.as_deref(),
            },
        ),
        Command::FileUpload {
            file,
            content_type,
            op_id,
        } => writes::upload_file(&client, &mut journal, file, content_type.as_deref(), *op_id),
        Command::DiscardUploads { file_id, op_id } => {
            writes::discard_upload(&client, &mut journal, file_id, *op_id)
        }
        Command::Retry { op_id, journal_id } => {
            let journal_id = journal_id.map(|id| id.to_string());
            writes::retry(&client, &mut journal, *op_id, journal_id.as_deref())
        }
        Command::JournalId => journal
            .journal_id()
            .map(|id| {
                serde_json::json!({
                    "kind":"journal","journal_id":id
                })
            })
            .map_err(writes::WriteFailure::from),
        Command::Abandon { op_id } => writes::abandon(&mut journal, *op_id),
        _ => unreachable!("device write dispatch requires a write command"),
    };
    match result {
        Ok(output) => {
            if output["kind"] == "committed" && output["operation"] == "send" {
                commands::report_recipient_reach(&output["response"]["message"]);
            }
            println!("{output}");
        }
        Err(error) => write_failure(error),
    }
}

/// The item ID given, or the one an exact sender and message ID name.
fn person_item_id(
    client: &AgentClient,
    item_id: &Option<String>,
    message_id: &Option<String>,
    sender_id: &Option<String>,
) -> Result<String, V2Error> {
    match (item_id, message_id) {
        (Some(id), _) => Ok(id.clone()),
        (None, Some(message_id)) => client.account_item_id(message_id, sender_id.as_deref()),
        (None, None) => unreachable!("clap requires an item ID or a message ID"),
    }
}

/// `ITEM_ID:REVISION`, split at the last colon (item IDs are opaque).
fn parse_snapshot_item(value: &str) -> Result<(String, u64), String> {
    let (item_id, revision) = value.rsplit_once(':').ok_or("expected ITEM_ID:REVISION")?;
    let revision = revision
        .parse::<u64>()
        .ok()
        .filter(|revision| *revision > 0)
        .ok_or("the request revision must be a positive integer")?;
    if item_id.is_empty() {
        return Err("expected ITEM_ID:REVISION".into());
    }
    Ok((item_id.to_owned(), revision))
}

#[cfg(test)]
mod snapshot_item_tests {
    #[test]
    fn the_item_id_ends_at_the_last_colon() {
        assert_eq!(
            super::parse_snapshot_item("i:1:4"),
            Ok(("i:1".to_owned(), 4))
        );
    }
}

fn read_json_file(path: &std::path::Path, name: &str) -> serde_json::Value {
    std::fs::read(path)
        .map_err(|error| format!("could not read {name} JSON: {error}"))
        .and_then(|bytes| {
            serde_json::from_slice(&bytes).map_err(|error| format!("invalid {name} JSON: {error}"))
        })
        .unwrap_or_else(|error| fail(error, commands::EXIT_REFUSED))
}

fn write_failure(error: writes::WriteFailure) -> ! {
    if let Some(output) = &error.output {
        println!("{output}");
    }
    fail(error.to_string(), error.exit_code)
}

fn fail(message: String, exit_code: i32) -> ! {
    eprintln!("{message}");
    std::process::exit(exit_code);
}

/// Checks `--next-update-due WHEN`; the time is computed when the request is built.
fn progress_plan(value: &str) -> Result<Value, String> {
    let plan: Value = serde_json::from_str(value).map_err(|error| error.to_string())?;
    if !plan.is_object() {
        return Err(
            "expected a JSON object with steps, current_step, current_steps or done_steps".into(),
        );
    }
    Ok(plan)
}

fn next_update_due(value: &str) -> Result<String, String> {
    commands::parse_next_update_due(value, 0).map(|_| value.to_owned())
}
