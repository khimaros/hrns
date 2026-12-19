//! compaction: replace the older part of a conversation with a summary of it.
//!
//! PORTED FROM PI, AND MEANT TO STAY IN STEP WITH IT (`@earendil-works/pi-coding-agent`,
//! `dist/core/compaction/{compaction,utils}.js` and `core/messages.js`, read at 1.x on
//! 2026-10-11): the same numbers, the same rule for where to cut, the same way of writing the
//! conversation out for the model, and the same prompts, word for word. a session moved between
//! the two harnesses is summarised the same way by either, and a fix made there has one place
//! to land here. what pi has that this does not: branch summaries, context edits and its
//! recovery of an omitted attempt, none of which hrns has anything to apply to.
//!
//! WHAT IT DOES: everything before a cut is summarised by the model and the conversation goes on
//! from that summary and the most recent messages, kept as they were. the cut keeps about
//! [`KEEP_RECENT_TOKENS`] and never falls on a tool result, so a call is never parted from what
//! it returned. a cut that lands inside a turn summarises the start of that turn separately.
//!
//! THE MODEL IS BEHIND [`Summarizer`], so where the cut falls and what is asked are tested
//! without a provider; [`ModelSummarizer`] is the one that asks one, through [`crate::run`].

use crate::agent::{history_items, HistoryItem, Observer, RunConfig};
use crate::config::ToolsConfig;
use crate::permission::{PermissionResolver, PermissionsConfig};
use crate::tools::{BeforeTool, ToolMiddleware};
use crate::ChatMessage;
use rig::completion::Usage;
use rig::message::UserContent;
use rig::tool::ToolDyn;
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// room left in the window for the reply to come: compaction is due once the conversation is
/// within this of the window (`reserveTokens`).
pub const RESERVE_TOKENS: u64 = 16_384;
/// about how much of the end of the conversation is kept as it was (`keepRecentTokens`).
pub const KEEP_RECENT_TOKENS: u64 = 20_000;
/// characters to a token, for an estimate that errs high.
const CHARS_PER_TOKEN: u64 = 4;
/// what an image is counted as, in characters.
const IMAGE_CHARS: u64 = 4800;
/// how much of a tool's result is shown to the model that summarises.
const TOOL_RESULT_MAX_CHARS: usize = 2000;
/// the share of the reserve a summary may spend, and a turn prefix's smaller one.
const SUMMARY_SHARE: f64 = 0.8;
const PREFIX_SHARE: f64 = 0.5;

/// how the model is told that what follows is a summary and not the conversation.
pub const SUMMARY_PREFIX: &str =
    "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
pub const SUMMARY_SUFFIX: &str = "\n</summary>";

const SYSTEM_PROMPT: &str = "You are a context summarization assistant. Your task is to read a conversation between a user and an AI assistant, then produce a structured summary following the exact format specified.\n\nDo NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the structured summary.";

const SUMMARIZATION_PROMPT: &str = "The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work.\n\nUse this EXACT format:\n\n## Goal\n[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]\n\n## Constraints & Preferences\n- [Any constraints, preferences, or requirements mentioned by user]\n- [Or \"(none)\" if none were mentioned]\n\n## Progress\n### Done\n- [x] [Completed tasks/changes]\n\n### In Progress\n- [ ] [Current work]\n\n### Blocked\n- [Issues preventing progress, if any]\n\n## Key Decisions\n- **[Decision]**: [Brief rationale]\n\n## Next Steps\n1. [Ordered list of what should happen next]\n\n## Critical Context\n- [Any data, examples, or references needed to continue]\n- [Or \"(none)\" if not applicable]\n\nKeep each section concise. Preserve exact file paths, function names, and error messages.";

const UPDATE_SUMMARIZATION_PROMPT: &str = "The messages above are NEW conversation messages to incorporate into the existing summary provided in <previous-summary> tags.\n\nUpdate the existing structured summary with new information. RULES:\n- PRESERVE all existing information from the previous summary\n- ADD new progress, decisions, and context from the new messages\n- UPDATE the Progress section: move items from \"In Progress\" to \"Done\" when completed\n- UPDATE \"Next Steps\" based on what was accomplished\n- PRESERVE exact file paths, function names, and error messages\n- If something is no longer relevant, you may remove it\n\nUse this EXACT format:\n\n## Goal\n[Preserve existing goals, add new ones if the task expanded]\n\n## Constraints & Preferences\n- [Preserve existing, add new ones discovered]\n\n## Progress\n### Done\n- [x] [Include previously done items AND newly completed items]\n\n### In Progress\n- [ ] [Current work - update based on progress]\n\n### Blocked\n- [Current blockers - remove if resolved]\n\n## Key Decisions\n- **[Decision]**: [Brief rationale] (preserve all previous, add new)\n\n## Next Steps\n1. [Update based on current state]\n\n## Critical Context\n- [Preserve important context, add new if needed]\n\nKeep each section concise. Preserve exact file paths, function names, and error messages.";

const TURN_PREFIX_PROMPT: &str = "The messages above are earlier context from an ongoing conversation. Later messages are stored separately and do not need to be reconstructed.\n\nCreate a concise checkpoint of the user's request and the progress shown above. This checkpoint will be placed before the later messages so the conversation can continue with the necessary context.\n\n## Original Request\n[What did the user ask for?]\n\n## Progress So Far\n- [Key decisions and work completed in these messages]\n\n## Context Needed to Continue\n- [Information from these messages needed to understand the later work]\n\nOnly summarize information explicitly present above. Do not infer or recreate later messages.";

/// when to compact and how much to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub reserve_tokens: u64,
    pub keep_recent_tokens: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            reserve_tokens: RESERVE_TOKENS,
            keep_recent_tokens: KEEP_RECENT_TOKENS,
        }
    }
}

/// is a conversation of `context_tokens` in a window of `window` due for compaction?
pub fn should_compact(context_tokens: u64, window: u64, settings: Settings) -> bool {
    context_tokens > window.saturating_sub(settings.reserve_tokens)
}

/// about how many tokens a message is: its characters over four, an image as a fixed size.
pub fn estimate_tokens(message: &ChatMessage) -> u64 {
    let images = match message {
        ChatMessage::User { content } => content
            .iter()
            .filter(|c| matches!(c, UserContent::Image(_)))
            .count() as u64,
        _ => 0,
    };
    let chars: u64 = history_items(std::slice::from_ref(message))
        .iter()
        .map(|item| match item {
            HistoryItem::User(t) | HistoryItem::Assistant(t) | HistoryItem::Reasoning(t) => t.len(),
            HistoryItem::ToolCall { name, args, .. } => name.len() + args.to_string().len(),
            HistoryItem::ToolResult { text, .. } => text.len(),
        } as u64)
        .sum();
    (chars + images * IMAGE_CHARS).div_ceil(CHARS_PER_TOKEN)
}

/// about how many tokens a whole conversation is.
pub fn estimate_history(history: &[ChatMessage]) -> u64 {
    history.iter().map(estimate_tokens).sum()
}

/// the message a compacted conversation opens with.
pub fn summary_message(summary: &str) -> ChatMessage {
    ChatMessage::user(format!("{SUMMARY_PREFIX}{summary}{SUMMARY_SUFFIX}"))
}

/// the summary a message carries, when it is one a compaction wrote.
pub fn summary_of(message: &ChatMessage) -> Option<String> {
    let items = history_items(std::slice::from_ref(message));
    let [HistoryItem::User(text)] = items.as_slice() else {
        return None;
    };
    let inner = text.strip_prefix(SUMMARY_PREFIX)?;
    Some(
        inner
            .strip_suffix(SUMMARY_SUFFIX)
            .unwrap_or(inner)
            .to_owned(),
    )
}

/// does a turn start here: something a person said, and not a tool answering?
fn starts_turn(message: &ChatMessage) -> bool {
    let said = |item: &HistoryItem| matches!(item, HistoryItem::User(_));
    matches!(message, ChatMessage::User { .. })
        && history_items(std::slice::from_ref(message))
            .iter()
            .any(said)
}

/// may the conversation be cut before this message? never before a tool's result, which has
/// to stay with the call that asked for it.
fn cut_point(message: &ChatMessage) -> bool {
    starts_turn(message) || matches!(message, ChatMessage::Assistant { .. })
}

/// what a compaction will do, decided before the model is asked anything.
#[derive(Debug, Clone, PartialEq)]
pub struct Preparation {
    /// the messages a summary replaces.
    pub to_summarize: Vec<ChatMessage>,
    /// the start of the turn the cut fell inside, summarised on its own. empty when the cut
    /// fell between turns.
    pub turn_prefix: Vec<ChatMessage>,
    /// the end of the conversation, kept as it was.
    pub kept: Vec<ChatMessage>,
    /// the summary the conversation already opened with, which this one updates.
    pub previous_summary: Option<String>,
    /// about how large the conversation was.
    pub tokens_before: u64,
    pub settings: Settings,
}

/// decide where `history` is cut. none when there is nothing before the cut to summarise: a
/// conversation shorter than what is kept, or one compacted and not added to since.
pub fn prepare(history: &[ChatMessage], settings: Settings) -> Option<Preparation> {
    let previous_summary = history.first().and_then(summary_of);
    let start = usize::from(previous_summary.is_some());
    let cuts: Vec<usize> = (start..history.len())
        .filter(|i| cut_point(&history[*i]))
        .collect();
    let mut cut = *cuts.first()?;
    let mut kept_tokens = 0;
    for i in (start..history.len()).rev() {
        kept_tokens += estimate_tokens(&history[i]);
        if kept_tokens >= settings.keep_recent_tokens {
            // the nearest place at or after here: results that are over the budget by
            // themselves keep the call before them rather than everything.
            cut = cuts
                .iter()
                .copied()
                .find(|c| *c >= i)
                .unwrap_or(*cuts.last()?);
            break;
        }
    }
    let turn_start = (start..=cut).rev().find(|i| starts_turn(&history[*i]));
    let split = turn_start.filter(|at| *at != cut);
    let history_end = split.unwrap_or(cut);
    let to_summarize = history[start..history_end].to_vec();
    let turn_prefix = history[history_end..cut].to_vec();
    if to_summarize.is_empty() && turn_prefix.is_empty() {
        return None;
    }
    Some(Preparation {
        to_summarize,
        turn_prefix,
        kept: history[cut..].to_vec(),
        previous_summary,
        tokens_before: estimate_history(history),
        settings,
    })
}

fn truncated(text: &str, max: usize) -> String {
    let Some((at, _)) = text.char_indices().nth(max) else {
        return text.to_owned();
    };
    let more = text.chars().count() - max;
    format!("{}\n\n[... {more} more characters truncated]", &text[..at])
}

/// write a conversation out as text, so the model summarises it and does not carry it on.
pub fn serialize(messages: &[ChatMessage]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for message in messages {
        let items = history_items(std::slice::from_ref(message));
        let text = |want: fn(&HistoryItem) -> Option<&String>| -> Vec<&String> {
            items.iter().filter_map(want).collect()
        };
        let joined = |found: Vec<&String>, sep: &str| -> String {
            found
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(sep)
        };
        let said = text(|i| match i {
            HistoryItem::User(t) => Some(t),
            _ => None,
        });
        if !said.is_empty() {
            parts.push(format!("[User]: {}", joined(said, "")));
        }
        let thought = text(|i| match i {
            HistoryItem::Reasoning(t) => Some(t),
            _ => None,
        });
        if !thought.is_empty() {
            parts.push(format!("[Assistant thinking]: {}", joined(thought, "\n")));
        }
        let answered = text(|i| match i {
            HistoryItem::Assistant(t) => Some(t),
            _ => None,
        });
        if !answered.is_empty() {
            parts.push(format!("[Assistant]: {}", joined(answered, "")));
        }
        let calls: Vec<String> = items.iter().filter_map(call_text).collect();
        if !calls.is_empty() {
            parts.push(format!("[Assistant tool calls]: {}", calls.join("; ")));
        }
        for item in &items {
            if let HistoryItem::ToolResult { text, .. } = item {
                if !text.is_empty() {
                    let shown = truncated(text, TOOL_RESULT_MAX_CHARS);
                    parts.push(format!("[Tool result]: {shown}"));
                }
            }
        }
    }
    parts.join("\n\n")
}

/// a tool call as `name(key=value, ...)`.
fn call_text(item: &HistoryItem) -> Option<String> {
    let HistoryItem::ToolCall { name, args, .. } = item else {
        return None;
    };
    let pairs: Vec<String> = match args.as_object() {
        Some(map) => map.iter().map(|(k, v)| format!("{k}={v}")).collect(),
        None => Vec::new(),
    };
    Some(format!("{name}({})", pairs.join(", ")))
}

/// the files the summarised messages read and changed, as the tags a summary ends with: a
/// model that has lost the turns still knows what it has open.
fn file_operations(messages: &[ChatMessage]) -> String {
    let (mut read, mut changed) = (BTreeSet::new(), BTreeSet::new());
    for item in history_items(messages) {
        let HistoryItem::ToolCall { name, args, .. } = item else {
            continue;
        };
        let Some(path) = args.get("path").and_then(|p| p.as_str()) else {
            continue;
        };
        match name.as_str() {
            "read" => read.insert(path.to_owned()),
            "write" | "edit" => changed.insert(path.to_owned()),
            _ => false,
        };
    }
    let only_read: Vec<&String> = read.difference(&changed).collect();
    let listed = |tag: &str, files: Vec<&String>| {
        let lines: Vec<&str> = files.iter().map(|f| f.as_str()).collect();
        (!lines.is_empty()).then(|| format!("<{tag}>\n{}\n</{tag}>", lines.join("\n")))
    };
    let sections: Vec<String> = [
        listed("read-files", only_read),
        listed("modified-files", changed.iter().collect()),
    ]
    .into_iter()
    .flatten()
    .collect();
    match sections.is_empty() {
        true => String::new(),
        false => format!("\n\n{}", sections.join("\n\n")),
    }
}

/// what the model said when asked for a summary, and what the asking cost.
#[derive(Debug, Clone)]
pub struct Summarized {
    pub text: String,
    pub usage: Usage,
}

/// whatever answers a request for a summary: a model, or a test standing in for one.
#[async_trait::async_trait]
pub trait Summarizer: Send + Sync {
    /// answer `prompt` under `system` in at most `max_tokens`. an error is why there is no
    /// summary, in words fit to show somebody.
    async fn summarize(
        &self,
        system: &str,
        prompt: &str,
        max_tokens: u64,
    ) -> Result<Summarized, String>;
}

/// a conversation after compaction.
#[derive(Debug, Clone)]
pub struct Compacted {
    pub summary: String,
    /// the summary's message, and then what was kept.
    pub history: Vec<ChatMessage>,
    pub tokens_before: u64,
    pub usage: Usage,
}

fn share(reserve: u64, of: f64) -> u64 {
    (reserve as f64 * of).floor() as u64
}

/// the request for a summary of `messages`, updating `previous` when there is one.
fn summary_prompt(messages: &[ChatMessage], previous: Option<&str>, focus: Option<&str>) -> String {
    let mut prompt = format!(
        "<conversation>\n{}\n</conversation>\n\n",
        serialize(messages)
    );
    if let Some(previous) = previous {
        prompt.push_str(&format!(
            "<previous-summary>\n{previous}\n</previous-summary>\n\n"
        ));
    }
    prompt.push_str(match previous {
        Some(_) => UPDATE_SUMMARIZATION_PROMPT,
        None => SUMMARIZATION_PROMPT,
    });
    if let Some(focus) = focus.map(str::trim).filter(|f| !f.is_empty()) {
        prompt.push_str(&format!("\n\nAdditional focus: {focus}"));
    }
    prompt
}

/// carry out a prepared compaction. `focus` is what somebody asked the summary to attend to.
pub async fn compact(
    preparation: Preparation,
    focus: Option<&str>,
    summarizer: &dyn Summarizer,
) -> Result<Compacted, String> {
    let reserve = preparation.settings.reserve_tokens;
    let previous = preparation.previous_summary.as_deref();
    let mut usage = Usage::new();
    let mut summary = previous.unwrap_or("No prior history.").to_owned();
    if !preparation.to_summarize.is_empty() || preparation.turn_prefix.is_empty() {
        let prompt = summary_prompt(&preparation.to_summarize, previous, focus);
        let said = summarizer
            .summarize(SYSTEM_PROMPT, &prompt, share(reserve, SUMMARY_SHARE))
            .await?;
        usage += said.usage;
        summary = said.text;
    }
    if !preparation.turn_prefix.is_empty() {
        let written = serialize(&preparation.turn_prefix);
        let prompt = format!("# Conversation\n{written}\n\n# Instructions\n{TURN_PREFIX_PROMPT}");
        let said = summarizer
            .summarize(SYSTEM_PROMPT, &prompt, share(reserve, PREFIX_SHARE))
            .await?;
        usage += said.usage;
        summary = format!(
            "{summary}\n\n---\n\n**Turn Context (split turn):**\n\n{}",
            said.text
        );
    }
    let summarised: Vec<ChatMessage> =
        [&preparation.to_summarize[..], &preparation.turn_prefix[..]].concat();
    summary.push_str(&file_operations(&summarised));
    let mut history = vec![summary_message(&summary)];
    history.extend(preparation.kept);
    Ok(Compacted {
        summary,
        history,
        tokens_before: preparation.tokens_before,
        usage,
    })
}

/// the provider to ask for a summary: the fields of a [`RunConfig`] a summary needs.
pub struct ModelSummarizer<'a> {
    pub client_type: &'a str,
    pub model_name: &'a str,
    pub api_key: &'a str,
    pub base_url: Option<&'a str>,
    /// stops the request, as it stops a turn.
    pub cancel: CancellationToken,
}

/// collects what the model writes, and notes what a summary must not do.
#[derive(Default)]
struct Collector {
    text: String,
    called_a_tool: bool,
}

impl Observer for Collector {
    fn text(&mut self, delta: &str) {
        self.text.push_str(delta);
    }
    fn reasoning(&mut self, _: &str) {}
    fn tool_call(&mut self, _: &str, _: &str) {
        self.called_a_tool = true;
    }
    fn tool_result(&mut self, _: &str) {}
    fn error(&mut self, _: &str) {}
    fn restart(&mut self) {}
    fn end_stream(&mut self) {}
}

/// a summary has no tools to call and nothing to be asked about.
struct NoTools;

#[async_trait::async_trait]
impl ToolMiddleware for NoTools {
    async fn before_tool(&self, _: &str, _: &str, _: &serde_json::Value) -> BeforeTool {
        BeforeTool::default()
    }
    async fn after_tool(&self, _: &str, _: &str, _: &str) -> Option<String> {
        None
    }
    fn extra_tools(&self) -> Vec<Box<dyn ToolDyn>> {
        Vec::new()
    }
}

#[async_trait::async_trait]
impl PermissionResolver for NoTools {
    async fn confirm(&self, _: &str, _: &str) -> Result<(), String> {
        Err("a summary runs no tools".to_owned())
    }
}

#[async_trait::async_trait]
impl Summarizer for ModelSummarizer<'_> {
    async fn summarize(
        &self,
        system: &str,
        prompt: &str,
        max_tokens: u64,
    ) -> Result<Summarized, String> {
        let none: Option<Vec<String>> = Some(Vec::new());
        let (tools, permissions) = (ToolsConfig::default(), PermissionsConfig::default());
        let cfg = RunConfig {
            client_type: self.client_type,
            model_name: self.model_name,
            api_key: self.api_key,
            base_url: self.base_url,
            max_tokens,
            max_turns: 1,
            tools: &tools,
            tools_override: &none,
            permissions: &permissions,
            system_prompt: system,
            user_prompt: prompt,
            attachments: &[],
            additional_params: None,
        };
        let mut collected = Collector::default();
        // nothing steers a summary; the sender is held so the channel stays open and silent.
        let (_steer, steer_rx) = tokio::sync::mpsc::unbounded_channel();
        let ran = crate::run(
            cfg,
            Arc::new(NoTools),
            Arc::new(NoTools),
            &mut collected,
            Vec::new(),
            self.cancel.clone(),
            steer_rx,
        )
        .await
        .map_err(|e| format!("Summarization failed: {e}"))?;
        match (ran.exit_reason, ran.exit_error) {
            ("aborted", _) => return Err("compaction cancelled".to_owned()),
            ("stop", _) => {}
            (_, why) => {
                let why = why.unwrap_or_else(|| "Unknown error".to_owned());
                return Err(format!("Summarization failed: {why}"));
            }
        }
        if collected.called_a_tool {
            return Err("Summarization attempted to call a tool".to_owned());
        }
        // A SUMMARY THAT RAN INTO THE CAP IS HALF A SUMMARY, and must not become what the
        // conversation goes on from.
        if ran.usage.output_tokens >= max_tokens {
            let why = "generation hit the token cap and the summary is incomplete";
            return Err(format!("Summarization failed: {why}"));
        }
        Ok(Summarized {
            text: collected.text,
            usage: ran.usage,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig::message::AssistantContent;
    use rig::OneOrMany;
    use std::sync::Mutex;

    fn called(id: &str, tool: &str, args: serde_json::Value) -> ChatMessage {
        ChatMessage::Assistant {
            id: None,
            content: OneOrMany::one(AssistantContent::tool_call(id, tool, args)),
        }
    }

    /// keep about `tokens` of the end.
    fn keeping(tokens: u64) -> Settings {
        Settings {
            reserve_tokens: RESERVE_TOKENS,
            keep_recent_tokens: tokens,
        }
    }

    /// answers every request with the same words and remembers what it was asked.
    #[derive(Default)]
    struct Stub(Mutex<Vec<(String, u64)>>);

    #[async_trait::async_trait]
    impl Summarizer for Stub {
        async fn summarize(&self, _: &str, prompt: &str, max: u64) -> Result<Summarized, String> {
            let mut asked = self.0.lock().unwrap();
            asked.push((prompt.to_owned(), max));
            Ok(Summarized {
                text: format!("SUMMARY-{}", asked.len()),
                usage: Usage::new(),
            })
        }
    }

    #[test]
    fn a_message_is_about_a_quarter_of_its_characters() {
        assert_eq!(estimate_tokens(&ChatMessage::user("12345678")), 2);
        assert_eq!(
            estimate_tokens(&ChatMessage::user("123456789")),
            3,
            "rounded up"
        );
        let call = called("c1", "read", serde_json::json!({"path": "a"}));
        assert_eq!(
            estimate_tokens(&call),
            ("read".len() as u64 + 12).div_ceil(4)
        );
    }

    #[test]
    fn compaction_is_due_inside_the_reserve_and_not_before() {
        let settings = Settings::default();
        assert!(!should_compact(100_000 - RESERVE_TOKENS, 100_000, settings));
        assert!(should_compact(
            100_000 - RESERVE_TOKENS + 1,
            100_000,
            settings
        ));
        assert!(
            should_compact(10, 5, settings),
            "a window smaller than the reserve"
        );
    }

    #[test]
    fn a_short_conversation_is_left_alone() {
        let history = vec![ChatMessage::user("hello"), ChatMessage::assistant("hi")];
        assert_eq!(prepare(&history, Settings::default()), None);
        assert_eq!(prepare(&[], Settings::default()), None);
    }

    #[test]
    fn the_cut_falls_between_turns_and_keeps_the_end() {
        let history = vec![
            ChatMessage::user("a".repeat(400)),
            ChatMessage::assistant("b".repeat(400)),
            ChatMessage::user("c".repeat(400)),
            ChatMessage::assistant("d".repeat(400)),
        ];
        // 100 tokens each: keeping 150 reaches back into the third message.
        let prep = prepare(&history, keeping(150)).expect("there is something to summarise");
        assert_eq!(prep.to_summarize, history[..2]);
        assert!(
            prep.turn_prefix.is_empty(),
            "the cut is where a turn starts"
        );
        assert_eq!(prep.kept, history[2..]);
        assert_eq!(prep.tokens_before, 400);
    }

    #[test]
    fn a_tool_result_is_never_parted_from_its_call() {
        let history = vec![
            ChatMessage::user("a".repeat(400)),
            ChatMessage::assistant("b".repeat(400)),
            ChatMessage::user("look at it"),
            called("c1", "read", serde_json::json!({"path": "note.md"})),
            ChatMessage::tool_result("c1", "r".repeat(400)),
            ChatMessage::assistant("done"),
        ];
        // the budget runs out inside the result: the cut may not be there, so it is after it.
        let prep = prepare(&history, keeping(50)).expect("there is something to summarise");
        assert_eq!(
            prep.kept,
            history[5..],
            "from the next place a cut is allowed"
        );
        // and the turn it fell inside is summarised apart from what came before it.
        assert_eq!(prep.to_summarize, history[..2]);
        assert_eq!(prep.turn_prefix, history[2..5]);
    }

    #[test]
    fn a_conversation_is_written_out_as_text_with_long_results_cut_short() {
        let history = vec![
            ChatMessage::user("read the note"),
            called("c1", "read", serde_json::json!({"path": "note.md"})),
            ChatMessage::tool_result("c1", "x".repeat(TOOL_RESULT_MAX_CHARS + 7)),
            ChatMessage::assistant("it says x"),
        ];
        let written = serialize(&history);
        let shown = format!("{}\n\n[... 7 more characters truncated]", "x".repeat(2000));
        assert_eq!(
            written,
            format!(
                "[User]: read the note\n\n[Assistant tool calls]: read(path=\"note.md\")\n\n\
                 [Tool result]: {shown}\n\n[Assistant]: it says x"
            )
        );
    }

    #[tokio::test]
    async fn a_compaction_goes_on_from_the_summary_and_what_was_kept() {
        let history = vec![
            ChatMessage::user("a".repeat(400)),
            called("c1", "read", serde_json::json!({"path": "seen.md"})),
            ChatMessage::tool_result("c1", "contents"),
            called("c2", "edit", serde_json::json!({"path": "changed.md"})),
            ChatMessage::tool_result("c2", "ok"),
            ChatMessage::assistant("b".repeat(400)),
            ChatMessage::user("c".repeat(400)),
            ChatMessage::assistant("d".repeat(400)),
        ];
        let stub = Stub::default();
        let prep = prepare(&history, keeping(150)).expect("there is something to summarise");
        let done = compact(prep, Some("the edits"), &stub)
            .await
            .expect("a summary");

        let asked = stub.0.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "one request, for the history");
        assert!(asked[0].0.starts_with("<conversation>\n[User]: aaaa"));
        assert!(asked[0].0.contains(SUMMARIZATION_PROMPT));
        assert!(asked[0].0.ends_with("\n\nAdditional focus: the edits"));
        assert_eq!(asked[0].1, 13_107, "four fifths of the reserve");
        assert_eq!(
            done.summary,
            "SUMMARY-1\n\n<read-files>\nseen.md\n</read-files>\n\n\
             <modified-files>\nchanged.md\n</modified-files>"
        );
        assert_eq!(
            summary_of(&done.history[0]).as_deref(),
            Some(done.summary.as_str())
        );
        assert_eq!(done.history[1..], history[6..]);
    }

    #[tokio::test]
    async fn compacted_again_the_summary_is_updated_and_not_summarised() {
        let mut history = vec![summary_message("WHAT CAME BEFORE")];
        history.extend([
            ChatMessage::user("a".repeat(400)),
            ChatMessage::assistant("b".repeat(400)),
            ChatMessage::user("c".repeat(400)),
            ChatMessage::assistant("d".repeat(400)),
        ]);
        let stub = Stub::default();
        let prep = prepare(&history, keeping(150)).expect("there is something to summarise");
        assert_eq!(prep.previous_summary.as_deref(), Some("WHAT CAME BEFORE"));
        assert_eq!(
            prep.to_summarize,
            history[1..3],
            "the old summary is not a message to summarise"
        );
        let done = compact(prep, None, &stub).await.expect("a summary");
        let asked = stub.0.lock().unwrap().clone();
        assert!(asked[0]
            .0
            .contains("<previous-summary>\nWHAT CAME BEFORE\n</previous-summary>"));
        assert!(asked[0].0.ends_with(UPDATE_SUMMARIZATION_PROMPT));
        assert_eq!(
            done.history.len(),
            3,
            "one summary, and the two messages kept"
        );

        // AND NOTHING ADDED SINCE, THERE IS NOTHING TO DO.
        assert_eq!(prepare(&done.history, keeping(150)), None);
    }

    #[tokio::test]
    async fn a_cut_inside_a_turn_summarises_the_start_of_that_turn_apart() {
        let history = vec![
            ChatMessage::user("a".repeat(400)),
            ChatMessage::assistant("b".repeat(400)),
            ChatMessage::user("look at it"),
            called("c1", "read", serde_json::json!({"path": "note.md"})),
            ChatMessage::tool_result("c1", "r".repeat(400)),
            ChatMessage::assistant("done"),
        ];
        let stub = Stub::default();
        let prep = prepare(&history, keeping(50)).expect("there is something to summarise");
        let done = compact(prep, None, &stub).await.expect("a summary");
        let asked = stub.0.lock().unwrap().clone();
        assert_eq!(asked.len(), 2);
        assert!(asked[1].0.starts_with("# Conversation\n[User]: look at it"));
        assert_eq!(asked[1].1, 8_192, "half the reserve");
        assert!(done
            .summary
            .starts_with("SUMMARY-1\n\n---\n\n**Turn Context (split turn):**\n\nSUMMARY-2"));
    }
}
