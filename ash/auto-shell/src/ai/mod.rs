//! AI chat session for `ash`'s `?` mode (Plan 027) — upgraded to agent-backed
//! tool-calling (Plan 029 F4).
//!
//! A `ChatSession` owns an [`Agent`] (the auto-ai-agent harness) plus a set of
//! [`AshCommandTool`]s, so the model can call ash commands during a turn
//! (tool-calling). It persists the conversation text turns to
//! `~/.auto-shell-ai-chat.json`.
//!
//! This replaces Plan 027's hand-rolled `CompletionRequest` + streaming loop
//! with `Agent::run_stream`, which handles the ReAct loop, tool dispatch, and
//! history internally. The session keeps only the persistence shell.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use auto_ai_agent::agent::{Agent, StreamEvent};
use auto_ai_agent::{Assistant, Client as AgentClient};
use auto_ai_client::AiClient;

use crate::ash_command_tool::{AshCommandShellThread, AshCommandTool};
use auto_ai_client::Message;

/// Build a per-request system prompt naming the cwd.
///
/// Historically (Plan 027) this was injected every chat turn. Under the
/// agent-backed F4 (Plan 029) the [`Assistant`] role supplies its own system
/// prompt and the agent discovers the cwd via the `pwd` tool instead, so this
/// is no longer called for F4. It is retained for F3 (NL→command) and other
/// callers that still build a single-shot request.
pub fn build_system_prompt(cwd: &Path) -> String {
    format!(
        "You are an AI assistant for Ash (AutoShell), a shell similar to bash/fish.\n\
         The user's current directory is: {}\n\
         Answer the user's questions helpfully and concisely. You may discuss shell\n\
         commands, explain concepts, or help troubleshoot. Plain text only — no markdown.",
        cwd.display()
    )
}

// ──────────────────────────────────────────────────────────────────────────
// F3 NL→command validation + multi-step preview (Plan 029 §5)
//
// Before F3 executes an AI-suggested command, these helpers sanity-check it
// (dangerous patterns, unbalanced quotes/brackets) and, if the suggestion is a
// `&&` chain, let the user run it step-by-step. They are pure functions so
// they're fully unit-testable without a shell or daemon.
// ──────────────────────────────────────────────────────────────────────────

/// A validation finding for an AI-suggested command. `Warning`s are shown to
/// the user but don't block execution; `Danger`s strongly advise against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationFinding {
    /// A destructive pattern (`rm -rf /`, `mkfs`, …) — the user should think
    /// hard before running this.
    Danger(String),
    /// Unbalanced quotes/brackets — the command is likely malformed.
    Warning(String),
}

/// Patterns that are almost always destructive. Matched case-insensitively as
/// substrings. Kept in sync with `ash_command_tool::DANGER_PATTERNS` in spirit
/// (that one refuses outright; this one warns the user and lets them choose).
const F3_DANGER_PATTERNS: &[&str] = &[
    "rm -rf /",
    "rm -rf ~",
    "rm -rf $home",
    ":(){:|:&};:",
    "mkfs",
    "dd if=",
    "shutdown",
    "reboot",
    "> /dev/sda",
];

/// Validate an AI-suggested command, returning any findings.
///
/// Empty on a clean bill of health. Checks:
/// - destructive patterns (`rm -rf /`, `mkfs`, …)
/// - unbalanced single/double quotes
/// - unbalanced parentheses / brackets
pub fn validate_suggestion(cmd: &str) -> Vec<ValidationFinding> {
    let mut findings = Vec::new();

    // Destructive patterns (case-insensitive substring).
    let lower = cmd.to_lowercase();
    for pat in F3_DANGER_PATTERNS {
        if lower.contains(pat) {
            findings.push(ValidationFinding::Danger(format!(
                "command contains destructive pattern '{pat}'"
            )));
        }
    }

    // Quote balance.
    if !quotes_balanced(cmd) {
        findings.push(ValidationFinding::Warning(
            "unbalanced quotes — command may be malformed".into(),
        ));
    }
    // Bracket/paren balance.
    if !brackets_balanced(cmd) {
        findings.push(ValidationFinding::Warning(
            "unbalanced brackets/parens — command may be malformed".into(),
        ));
    }

    findings
}

/// True if single and double quotes are balanced (ignoring quotes inside the
/// other quote type). Handles escaped quotes (`\"`).
fn quotes_balanced(s: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut prev = '\0';
    for c in s.chars() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single && prev != '\\' => in_double = !in_double,
            _ => {}
        }
        prev = c;
    }
    !in_single && !in_double
}

/// True if `()`, `[]`, `{}` are balanced (ignoring content inside quotes).
fn brackets_balanced(s: &str) -> bool {
    let mut depth_paren = 0i32;
    let mut depth_bracket = 0i32;
    let mut depth_brace = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut prev = '\0';
    for c in s.chars() {
        // Toggle quote state.
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single && prev != '\\' => in_double = !in_double,
            _ => {}
        }
        prev = c;
        if in_single || in_double {
            continue;
        }
        match c {
            '(' => depth_paren += 1,
            ')' => depth_paren -= 1,
            '[' => depth_bracket += 1,
            ']' => depth_bracket -= 1,
            '{' => depth_brace += 1,
            '}' => depth_brace -= 1,
            _ => {}
        }
        // Early-out on underflow (more closes than opens).
        if depth_paren < 0 || depth_bracket < 0 || depth_brace < 0 {
            return false;
        }
    }
    depth_paren == 0 && depth_bracket == 0 && depth_brace == 0
}

/// Split a command chain on top-level `&&` (respecting quotes/brackets) into
/// individual steps. A single command with no `&&` returns a one-element vec.
///
/// Used by F3's multi-step preview: when the AI suggests `a && b && c`, the
/// user can run each step individually and abort early if a step fails.
pub fn split_steps(cmd: &str) -> Vec<String> {
    let mut steps = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut prev = '\0';
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single && prev != '\\' => in_double = !in_double,
            '&' if !in_single && !in_double && i + 1 < chars.len() && chars[i + 1] == '&' => {
                // Top-level && : flush current step.
                let step = current.trim().to_string();
                if !step.is_empty() {
                    steps.push(step);
                }
                current.clear();
                i += 2; // skip both &
                prev = '\0';
                continue;
            }
            _ => {}
        }
        current.push(c);
        prev = c;
        i += 1;
    }
    let last = current.trim().to_string();
    if !last.is_empty() {
        steps.push(last);
    }
    if steps.is_empty() {
        vec![cmd.trim().to_string()]
    } else {
        steps
    }
}

/// Run a future on a fresh tokio runtime and block on it.
///
/// The REPL is synchronous, so each chat turn spins up a one-shot runtime to
/// drive the async `Agent::run_stream` call. The future passed in MUST NOT
/// itself construct an `AiClient` (or any `reqwest::blocking::Client`) — that
/// runs a blocking daemon probe and panics when built inside a tokio runtime
/// context ("Cannot drop a runtime in a context where blocking is not
/// allowed"). Callers build the client on the sync side first; see
/// [`ChatSession::load`].
pub fn block_on_async<F: Future>(fut: F) -> F::Output {
    let rt = tokio::runtime::Runtime::new().expect("failed to build tokio runtime");
    rt.block_on(fut)
}

/// The recognized chat slash commands (v1 minimal set).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashCommand {
    /// Forget the conversation history.
    Clear,
    /// Leave chat mode (same as pressing Esc).
    Exit,
}

/// If `line` is one of the chat slash commands (case-insensitive, surrounding
/// whitespace ignored), return it. Otherwise return `None`.
pub fn parse_slash_command(line: &str) -> Option<SlashCommand> {
    match line.trim().to_lowercase().as_str() {
        "/clear" => Some(SlashCommand::Clear),
        "/exit" => Some(SlashCommand::Exit),
        _ => None,
    }
}

/// PLAN-083 T-02: resolve the thinking-level override applied to every agent
/// this session builds.
///
/// Default is `"off"`: the zhipu anthropic endpoint enables deep thinking
/// whenever the request omits `thinking_level`, which measured at 42.6s to
/// first tool call on the du reproduction vs 4.3s with thinking off (tool
/// turns don't benefit from long reasoning). `ASH_AI_THINKING` restores or
/// raises it: `off`/`low`/`high`/`max` pin that level; `inherit` drops the
/// override entirely (follow the role → provider default). Anything unset or
/// unrecognized falls back to the default.
pub fn thinking_override() -> Option<String> {
    resolve_thinking_override(std::env::var("ASH_AI_THINKING").ok().as_deref())
}

/// Pure core of [`thinking_override`], factored out for testing without
/// touching process-global env state.
fn resolve_thinking_override(env: Option<&str>) -> Option<String> {
    match env {
        Some("inherit") => None,
        Some(level @ ("off" | "low" | "high" | "max")) => Some(level.to_string()),
        _ => Some("off".to_string()),
    }
}

/// Path to the persisted chat history: `~/.auto-shell-ai-chat.json`.
pub fn history_path() -> PathBuf {
    history_file_under(&dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")))
}

/// Build the history file path for a given home directory. Factored out so the
/// path logic is testable without depending on the OS home-dir lookup (which
/// `dirs` resolves via native APIs and does not honor `HOME` on Windows).
fn history_file_under(home: &Path) -> PathBuf {
    home.join(".auto-shell-ai-chat.json")
}

/// Read persisted text messages from a history file. Missing file → empty;
/// corrupt file → empty + warning (recovers gracefully).
fn load_messages(path: &Path) -> Vec<Message> {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Vec<Message>>(&text) {
            Ok(msgs) => msgs,
            Err(e) => {
                eprintln!("warning: chat history was unreadable, starting fresh: {}", e);
                Vec::new()
            }
        },
        Err(_) => Vec::new(), // missing file — normal first run, stay silent
    }
}

/// Register every ash command as a tool the agent can call during F4
/// tool-calling (Plan 029 `register_all`).
///
/// All tools share one [`AshCommandShellThread`] so they operate on the same
/// session state (cwd, variables). The command list is read from the caller's
/// Shell registry (passed in as `signatures`) so this stays in sync as
/// commands are added — no manual list to maintain.
///
/// `signatures` must be obtained on a synchronous thread (Shell::new() does
/// AutoLang VM init that can't run inside a tokio runtime), which is why the
/// caller passes it in rather than this fn building a Shell itself.
fn register_ash_tools(
    agent: &mut Agent,
    signatures: &[crate::cmd::Signature],
    tx: std::sync::mpsc::Sender<crate::ash_command_tool::CmdRequest>,
    proposals: Option<std::sync::mpsc::Sender<String>>,
) {
    for sig in signatures {
        // Skip commands with empty names defensively (shouldn't happen, but a
        // bad name would collide in the ToolRegistry).
        if sig.name.is_empty() {
            continue;
        }
        // PLAN-083 T-01: the full Signature travels with the tool so the
        // model sees a real parameters schema (name+description alone left
        // every command tool with the empty trait-default schema).
        // Plan 068(统一 agent):带 proposal sink 时非只读命令同名注册为
        // 提案工具 —— agent 调用不执行,产建议卡等用户审批;只读命令保持
        // 自主执行(探索能力)。None(CLI 旧路径)= 全部直接执行的旧行为。
        if let Some(sink) = proposals.clone() {
            if !is_readonly_command(&sig.name) {
                agent.register_tool(
                    crate::ash_command_tool::ProposeTool::new(sig.clone(), sink),
                );
                continue;
            }
        }
        agent.register_tool(AshCommandTool::new(sig.clone(), tx.clone()));
    }
}

/// Plan 068: 只读命令白名单 —— 这些命令 agent 可自主执行(纯读,无副作用)。
/// 白名单外的一切(含写盘的构建/测试命令)在统一 agent 模式下走提案审批。
/// v1 硬编码表;配置化留待真实需求(DEBTS 记边角)。
pub fn is_readonly_command(name: &str) -> bool {
    const READONLY: &[&str] = &[
        "ls", "cat", "head", "tail", "wc", "file", "which", "type", "pwd",
        "echo", "date", "env", "whoami", "hostname", "uname", "stat", "du",
        "df", "find", "grep", "rg", "tree", "basename", "dirname", "realpath",
    ];
    if READONLY.contains(&name) {
        return true;
    }
    // git 只读子命令(status/log/diff/show/branch/remote/rev-parse/blame/shortlog)。
    if name == "git" {
        // 命令名粒度判不了子命令;git 整体按只读放行会漏 push/commit ——
        // 保守起见 git 整体走提案(只读探索多数场景用 ls/cat/rg 可替代)。
        return false;
    }
    false
}

/// Plan 079: extract a displayable transcript from message history —
/// `(is_user, text)` pairs in history order, built from `ContentBlock::Text`
/// blocks only. ToolUse/ToolResult blocks and empty texts are skipped: they
/// rendered live as ⚙️/← lines during the turn; replaying them would
/// resurface the table dumps the user asked us to suppress. Multi-block
/// messages join their text blocks with newlines.
pub fn extract_transcript(messages: &[Message]) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    for m in messages {
        let mut text = String::new();
        for block in &m.content {
            if let auto_ai_client::ContentBlock::Text { text: t } = block {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(t);
            }
        }
        let text = text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        out.push((m.role == "user", text));
    }
    out
}

/// A persistent, agent-backed chat conversation.
///
/// Wraps an [`Agent`] (which owns the LLM client, ReAct loop, tool registry,
/// and in-memory history) plus the dedicated shell thread that backs the
/// [`AshCommandTool`]s. Persistence of the *text* turns (user/assistant only —
/// tool messages are filtered out for backward compatibility) is the session's
/// responsibility.
///
/// The `AiClient` is created ONCE at load time (in a synchronous context),
/// NOT inside the async turn. See [`block_on_async`] for why.
pub struct ChatSession {
    /// The agent harness: owns client + memory + tools + role.
    agent: Agent,
    /// Shared client handle. Kept separately so [`Self::clear`] can rebuild
    /// the agent without re-probing the daemon.
    client: Arc<dyn AgentClient>,
    /// History file path.
    history_path: PathBuf,
    /// Keeps the dedicated shell thread alive — if dropped, the tools' sender
    /// goes dead and calls fail with "shell thread has exited".
    shell_thread: AshCommandShellThread,
    /// Cached command signatures (read once at construction). clear() reuses
    /// these instead of rebuilding a Shell (which can't run in a tokio ctx).
    command_signatures: Vec<crate::cmd::Signature>,
    /// Plan 068: proposal sink(统一 agent 的审批门)。None = CLI 旧行为
    /// (全部直接执行);clear() 重建 agent 时复用。
    proposals: Option<std::sync::mpsc::Sender<String>>,
}

impl ChatSession {
    /// Load the conversation from `~/.auto-shell-ai-chat.json` and connect to
    /// the daemon. Call from a SYNCHRONOUS context (the daemon probe blocks).
    pub fn load() -> Result<Self, String> {
        let ai_client = AiClient::new().map_err(|e| format!("AI client init: {}", e))?;
        let client: Arc<dyn AgentClient> = Arc::new(ai_client);
        Ok(Self::with_client_and_path(client, history_path()))
    }

    /// Plan 072 M2(S-3/S-5):CLI 审批门入口 —— 交互会话的 SecurityPolicy
    /// 透传(`--read-only`/`--sandbox` 对 AI 发起的命令同样生效)+ proposal
    /// sink(非只读命令产建议卡等审批)。`proposals=None` 为旧行为。
    pub fn load_secured(
        policy: ash_core::security::SecurityPolicy,
        proposals: Option<std::sync::mpsc::Sender<String>>,
    ) -> Result<Self, String> {
        Self::load_with_script_engine(policy, proposals, crate::script_engine::ScriptEngine::default())
    }

    pub fn load_with_script_engine(
        policy: ash_core::security::SecurityPolicy,
        proposals: Option<std::sync::mpsc::Sender<String>>,
        engine: crate::script_engine::ScriptEngine,
    ) -> Result<Self, String> {
        let ai_client = AiClient::new().map_err(|e| format!("AI client init: {}", e))?;
        let client: Arc<dyn AgentClient> = Arc::new(ai_client);
        Ok(Self::build(client, history_path(), proposals, policy, engine))
    }

    /// Construct with an explicit client and the default history path.
    pub fn with_client(client: Arc<dyn AgentClient>) -> Self {
        Self::with_client_and_path(client, history_path())
    }

    /// Plan 068(统一 agent):带 proposal sink 的构造 —— 非只读命令注册为
    /// 提案工具(调用 → sink 收到命令串,由宿主渲染建议卡等审批)。
    /// GUI 侧入口;CLI 走 with_client/with_client_and_path 保持旧行为。
    pub fn with_client_and_proposals(
        client: Arc<dyn AgentClient>,
        path: PathBuf,
        proposals: std::sync::mpsc::Sender<String>,
    ) -> Self {
        Self::build(
            client,
            path,
            Some(proposals),
            ash_core::security::SecurityPolicy::default(),
            crate::script_engine::ScriptEngine::default(),
        )
    }

    /// Construct from an explicit client + history file path. Builds the
    /// agent, registers tools, and preloads persisted text turns.
    pub fn with_client_and_path(client: Arc<dyn AgentClient>, path: PathBuf) -> Self {
        Self::build(client, path, None, ash_core::security::SecurityPolicy::default(), crate::script_engine::ScriptEngine::default())
    }

    fn build(
        client: Arc<dyn AgentClient>,
        path: PathBuf,
        proposals: Option<std::sync::mpsc::Sender<String>>,
        policy: ash_core::security::SecurityPolicy,
        engine: crate::script_engine::ScriptEngine,
    ) -> Self {
        let messages = load_messages(&path);
        // Plan 072 M2 (S-5): the agent's shell runs under the interactive
        // session's policy — previously a fresh default-policy Shell.
        let shell_thread = AshCommandShellThread::start_with_script_engine(engine, policy);
        let tx = shell_thread.sender();

        let command_signatures = crate::shell::Shell::with_script_engine(engine).registry().params();
        let mut agent = Agent::new(Assistant, client.clone());
        // PLAN-083 T-02: pin the thinking level (default off) so tool-call
        // turns don't pay the provider's default-on deep-thinking latency.
        agent.set_thinking_level_override(thinking_override());
        register_ash_tools(&mut agent, &command_signatures, tx, proposals.clone());
        // Replay persisted text turns into the agent's memory. preload skips
        // tool-role messages, so it's safe even with mixed histories.
        agent.preload_messages(messages);

        ChatSession {
            agent,
            client,
            history_path: path,
            shell_thread,
            command_signatures,
            proposals,
        }
    }

    /// Number of user turns in the conversation (each user turn pairs with an
    /// assistant reply). Counts user messages rather than raw history length,
    /// because tool-calling adds tool-role messages that aren't "turns".
    pub fn turn_count(&self) -> usize {
        self.agent
            .history()
            .iter()
            .filter(|m| m.role == "user")
            .count()
    }

    /// Plan 079: displayable transcript of the conversation — text blocks
    /// only, as `(is_user, text)` in history order. Tool use/result blocks
    /// are skipped (they rendered live as ⚙️/← lines; replaying them would
    /// resurface table dumps the user asked us to suppress).
    pub fn transcript(&self) -> Vec<(bool, String)> {
        extract_transcript(self.agent.history())
    }

    /// Send one user turn through the agent's ReAct loop, streaming events to
    /// `on_event` as they arrive. The agent manages multi-turn memory and tool
    /// dispatch internally. On success returns the assistant's final text.
    ///
    /// The caller supplies `on_event` so it can render `Delta`/`ToolStart`/
    /// `Tool` events to the terminal (F4 shows tool calls as they happen).
    pub async fn send_turn_streaming(
        &mut self,
        user: &str,
        on_event: Arc<dyn Fn(StreamEvent) + Send + Sync>,
    ) -> Result<String, String> {
        // v1: no cancellation. Ctrl-C handling is a later enhancement.
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.send_turn_streaming_with_cancel(user, on_event, cancel).await
    }

    /// Plan 063 T5(GUI chat 回合可 Stop):与 [`Self::send_turn_streaming`]
    /// 同语义,但 cancel 标志由调用方持有 —— agent 的 ReAct 循环在既有
    /// 检查点轮询该标志,置位后本轮中止并经 `StreamEvent::Cancelled`
    /// 通知事件流。CLI 走 send_turn_streaming,保持不可取消不变。
    pub async fn send_turn_streaming_with_cancel(
        &mut self,
        user: &str,
        on_event: Arc<dyn Fn(StreamEvent) + Send + Sync>,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<String, String> {
        let result = self
            .agent
            .run_stream(user, on_event, cancel)
            .await
            .map_err(|e| format!("{}", e))?;
        Ok(result.output)
    }

    /// Forget the conversation. Rebuilds the agent (it has no clear-memory
    /// method) while reusing the client and shell thread, so no daemon re-probe
    /// and no tool disruption.
    pub fn clear(&mut self) {
        let tx = self.shell_thread.sender();
        let mut agent = Agent::new(Assistant, self.client.clone());
        // Same thinking policy as build() — a cleared conversation must not
        // silently change latency behavior.
        agent.set_thinking_level_override(thinking_override());
        // Reuse the cached signatures — rebuilding a Shell here would do
        // AutoLang VM init that can't run inside a tokio runtime (clear() may
        // be reached via an async test path).
        register_ash_tools(&mut agent, &self.command_signatures, tx, self.proposals.clone());
        self.agent = agent;
    }

    /// Refresh the agent's context block from the live shell state (Plan 029
    /// §2.3/§7.2). Call this before each turn so the model knows the current
    /// cwd / last command / aliases — they change between turns.
    pub fn update_context(&mut self, shell: &crate::shell::Shell) {
        let ctx = crate::ai::context::build_context_block(shell);
        self.agent.set_context(ctx);
    }

    /// Set the agent context from a pre-built string (for the block TUI's
    /// worker-thread F4 chat, where the Shell lives on the main thread).
    /// Equivalent to `update_context` but takes the already-built context
    /// block so the worker doesn't need a Shell reference.
    pub fn set_context_str(&mut self, ctx: String) {
        self.agent.set_context(ctx);
    }

    /// Serialize the text turns (user + assistant, tool messages filtered) to
    /// the history file atomically (write temp, then rename). A crash mid-write
    /// won't corrupt the file.
    pub fn save(&self) -> std::io::Result<()> {
        // Keep only user/assistant text turns — drop tool/role messages so the
        // format stays compatible with older ash versions and stays compact.
        let text_turns: Vec<&Message> = self
            .agent
            .history()
            .iter()
            .filter(|m| m.role == "user" || m.role == "assistant")
            .collect();
        let json = serde_json::to_string(&text_turns).map_err(std::io::Error::other)?;
        let tmp = self.history_path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &self.history_path)
    }
}

// Plan 037 M2.0: these were under frontend/ but are terminal-dep-free. Moved
// to the crate-root `ai/` module so they don't get pulled into ash-tui.
pub mod ask;
pub mod brief;
pub mod context;
pub mod suggest;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    // ── PLAN-083 T-02 thinking override resolution ─────────────────────

    #[test]
    fn thinking_env_pins_valid_levels() {
        for level in ["off", "low", "high", "max"] {
            assert_eq!(
                resolve_thinking_override(Some(level)),
                Some(level.to_string()),
                "explicit level passes through"
            );
        }
    }

    #[test]
    fn thinking_default_is_off_and_inherit_drops_override() {
        // Unset / unknown → default off (zhipu's provider default is
        // deep-thinking-on, which measured 42.6s on the du reproduction).
        assert_eq!(resolve_thinking_override(None), Some("off".to_string()));
        assert_eq!(
            resolve_thinking_override(Some("turbo")),
            Some("off".to_string())
        );
        // inherit → None: follow the role (pre-PLAN-083 behavior).
        assert_eq!(resolve_thinking_override(Some("inherit")), None);
    }

    // ── Plan 079 extract_transcript ─────────────────────────────────────

    #[test]
    fn transcript_skips_tool_blocks_and_keeps_text() {
        use auto_ai_client::ContentBlock;
        let messages = vec![
            Message::user("这个目录有多少子目录?"),
            Message {
                role: "assistant".into(),
                content: vec![
                    ContentBlock::ToolUse {
                        id: "call-1".into(),
                        name: "ls".into(),
                        input: serde_json::json!({"args": []}),
                    },
                    ContentBlock::Text {
                        text: "共 28 个子目录".into(),
                    },
                ],
            },
            Message {
                role: "user".into(),
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "call-1".into(),
                    content: "Name Type Size".into(),
                    is_error: false,
                }],
            },
        ];
        let t = extract_transcript(&messages);
        assert_eq!(t.len(), 2, "tool_use/tool_result blocks must be skipped");
        assert_eq!(t[0], (true, "这个目录有多少子目录?".to_string()));
        assert_eq!(t[1], (false, "共 28 个子目录".to_string()));
    }

    #[test]
    fn transcript_joins_multi_text_blocks_and_skips_empty() {
        use auto_ai_client::ContentBlock;
        let messages = vec![
            Message {
                role: "assistant".into(),
                content: vec![
                    ContentBlock::Text { text: "第一段".into() },
                    ContentBlock::Text { text: "第二段".into() },
                ],
            },
            Message {
                role: "user".into(),
                content: vec![ContentBlock::Text { text: "   ".into() }],
            },
        ];
        let t = extract_transcript(&messages);
        assert_eq!(t.len(), 1, "whitespace-only messages are skipped");
        assert_eq!(t[0], (false, "第一段\n第二段".to_string()));
    }

    #[test]
    fn transcript_empty_history() {
        assert!(extract_transcript(&[]).is_empty());
    }

    // ── F3 validate_suggestion ─────────────────────────────────────────

    #[test]
    fn validate_clean_command_no_findings() {
        assert!(validate_suggestion("ls -la | grep foo").is_empty());
        assert!(validate_suggestion("cat README.md").is_empty());
    }

    #[test]
    fn validate_flags_destructive_patterns() {
        let f = validate_suggestion("rm -rf /");
        assert!(f.iter().any(|x| matches!(x, ValidationFinding::Danger(_))));
        let f = validate_suggestion("mkfs.ext4 /dev/sda1");
        assert!(f.iter().any(|x| matches!(x, ValidationFinding::Danger(_))));
    }

    #[test]
    fn validate_danger_case_insensitive() {
        let f = validate_suggestion("RM -RF /");
        assert!(f.iter().any(|x| matches!(x, ValidationFinding::Danger(_))));
    }

    #[test]
    fn validate_unbalanced_quotes() {
        let f = validate_suggestion("echo \"unterminated");
        assert!(f.iter().any(|x| matches!(x, ValidationFinding::Warning(_))));
    }

    #[test]
    fn validate_balanced_quotes_inside_other_type() {
        // Double quotes inside single-quoted string should not unbalance.
        assert!(validate_suggestion("echo 'he said \"hi\"'").is_empty());
    }

    #[test]
    fn validate_unbalanced_parens() {
        let f = validate_suggestion("echo foo)");
        assert!(f.iter().any(|x| matches!(x, ValidationFinding::Warning(_))));
    }

    #[test]
    fn validate_escaped_quote_does_not_toggle() {
        assert!(validate_suggestion(r#"echo "say \"hi\"""#).is_empty());
    }

    #[test]
    fn validate_balanced_complex() {
        // A pipeline with brackets/quotes all balanced.
        assert!(validate_suggestion(r#"find . -name "*.rs" | wc -l"#).is_empty());
    }

    // ── F3 split_steps ─────────────────────────────────────────────────

    #[test]
    fn split_single_command() {
        assert_eq!(split_steps("ls -la"), vec!["ls -la"]);
    }

    #[test]
    fn split_and_chain() {
        assert_eq!(
            split_steps("cd src && ls && echo done"),
            vec!["cd src", "ls", "echo done"]
        );
    }

    #[test]
    fn split_respects_double_quotes() {
        // && inside a double-quoted string is not a separator.
        let steps = split_steps(r#"echo "a && b" && cat f"#);
        assert_eq!(steps, vec![r#"echo "a && b""#, "cat f"]);
    }

    #[test]
    fn split_respects_single_quotes() {
        let steps = split_steps("echo 'x && y' && pwd");
        assert_eq!(steps, vec!["echo 'x && y'", "pwd"]);
    }

    #[test]
    fn split_respects_brackets() {
        // && inside [...] (e.g. a test) is not a separator.
        let steps = split_steps("[ -f x ] && echo exists");
        assert_eq!(steps, vec!["[ -f x ]", "echo exists"]);
    }

    #[test]
    fn split_empty_returns_input() {
        assert_eq!(split_steps(""), vec![""]);
    }

    #[test]
    fn split_trims_whitespace() {
        let steps = split_steps("  ls   &&   pwd  ");
        assert_eq!(steps, vec!["ls", "pwd"]);
    }

    #[test]
    fn block_on_async_runs_future() {
        let val = block_on_async(async { 42 });
        assert_eq!(val, 42);
    }

    #[test]
    fn parse_slash_commands() {
        assert_eq!(parse_slash_command("/clear"), Some(SlashCommand::Clear));
        assert_eq!(parse_slash_command("/exit"), Some(SlashCommand::Exit));
        assert_eq!(parse_slash_command("  /CLEAR  "), Some(SlashCommand::Clear));
        assert_eq!(parse_slash_command("/Exit"), Some(SlashCommand::Exit));
        assert_eq!(parse_slash_command("hello"), None);
        assert_eq!(parse_slash_command("/unknown"), None);
        assert_eq!(parse_slash_command(""), None);
    }

    #[test]
    fn history_file_under_is_home_plus_filename() {
        let home = Path::new("/home/user");
        let p = history_file_under(home);
        assert_eq!(p, Path::new("/home/user/.auto-shell-ai-chat.json"));
    }

    #[test]
    fn history_path_has_correct_filename() {
        let p = history_path();
        assert_eq!(
            p.file_name().and_then(|s| s.to_str()),
            Some(".auto-shell-ai-chat.json")
        );
    }

    /// Build a ChatSession at `path` with a no-op client (no daemon probe).
    fn session_at(path: PathBuf) -> ChatSession {
        let client: Arc<dyn AgentClient> =
            Arc::new(AiClient::with_url("http://0.0.0.0:0"));
        ChatSession::with_client_and_path(client, path)
    }

    #[test]
    fn load_from_missing_file_is_empty() {
        let tmp = std::env::temp_dir().join("ash_ai_missing_test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("chat.json");
        assert!(!path.exists());

        let s = session_at(path.clone());
        assert_eq!(s.turn_count(), 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn load_from_corrupt_file_is_empty() {
        let tmp = std::env::temp_dir().join("ash_ai_corrupt_test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("chat.json");
        std::fs::write(&path, "this is { not valid json").unwrap();

        let s = session_at(path.clone());
        assert_eq!(s.turn_count(), 0, "corrupt file should recover to empty");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn clear_empties_turn_count() {
        // We can't easily seed agent memory with turns without a live LLM,
        // but clear() must leave turn_count at 0 and keep tools working.
        let tmp = std::env::temp_dir().join("ash_ai_clear_test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("chat.json");

        let mut s = session_at(path.clone());
        s.clear();
        assert_eq!(s.turn_count(), 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The shell thread must survive clear() — otherwise tools would report
    /// "shell thread has exited" after a /clear.
    #[test]
    fn clear_keeps_shell_thread_alive() {
        use auto_ai_agent::tool::Tool;

        let tmp = std::env::temp_dir().join("ash_ai_clearthread_test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("chat.json");

        // Construct on a SYNCHRONOUS thread — Shell::new() (called inside
        // with_client_and_path to read command signatures) does AutoLang VM
        // init that can't run inside a tokio runtime.
        let mut s = session_at(path.clone());
        s.clear();
        // Build a tool on the surviving shell thread and run it via a one-shot
        // runtime (mirrors how the sync REPL drives async tool calls).
        let tool = AshCommandTool::new(
            crate::cmd::Signature::new("pwd", "print cwd"),
            s.shell_thread.sender(),
        );
        let result = block_on_async(async {
            tool.execute(&serde_json::Value::Null).await
        });
        assert!(result.is_ok(), "tool should still work after clear: {:?}", result);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// save() writes a JSON array that load_messages can read back.
    #[test]
    fn save_roundtrips_empty_session() {
        let tmp = std::env::temp_dir().join("ash_ai_save_empty_test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("chat.json");

        let s = session_at(path.clone());
        s.save().unwrap();
        assert!(path.exists(), "save should write the file");
        let reloaded = load_messages(&path);
        assert!(reloaded.is_empty(), "empty session saves empty history");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn save_persists_preloaded_text_turns() {
        let tmp = std::env::temp_dir().join("ash_ai_save_preloaded_test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("chat.json");

        // Seed a history file with two text turns, load it (preloads into
        // agent memory), then save and reload to confirm round-trip.
        let seed = serde_json::to_string(&vec![
            Message::user("hello"),
            Message::assistant("hi there"),
        ])
        .unwrap();
        std::fs::write(&path, &seed).unwrap();

        let s = session_at(path.clone());
        assert_eq!(s.turn_count(), 1, "one user turn preloaded");
        s.save().unwrap();
        let reloaded = load_messages(&path);
        assert_eq!(reloaded.len(), 2, "both text turns persisted");
        assert_eq!(reloaded[0].role, "user");
        assert_eq!(reloaded[1].role, "assistant");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    // ── register_all (Plan 029) ────────────────────────────────────────

    #[test]
    fn registry_has_many_commands_not_just_six() {
        // register_ash_tools now reads every command from the registry, so
        // this count is the lower bound on how many tools the agent gets.
        let sigs = crate::shell::Shell::new().registry().params();
        assert!(
            sigs.len() > 6,
            "registry should expose far more than the old hardcoded 6, got {}",
            sigs.len()
        );
        // Spot-check that key commands are present (the old hardcoded set).
        let names: Vec<&str> = sigs.iter().map(|s| s.name.as_str()).collect();
        for key in &["pwd", "ls", "cat", "cd", "echo", "grep"] {
            assert!(names.contains(key), "registry should include '{key}'");
        }
    }
}
