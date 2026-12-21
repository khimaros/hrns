# hrns reference

full reference for markdown agents and skills, TOML configuration, tools and permissions, external HCP hooks, and CLI flags.

## agents and skills

agents live in `.agents/agents/`, `.claude/agents/`, `.opencode/agents/`, `.pi/agents/`, or `.pi/prompts/` (plus `.pi/agent/{agents,prompts}/`) as markdown with YAML frontmatter:

`.agents/agents/admin.md`
```markdown
---
description: "perform system administration tasks"
tools:
  read: true
  bash: true
permissions:
  read:
    "**": deny
    "/etc/os-release": allow
  bash:
    "*": deny
    "apt update": allow
    "apt clean": allow
skills:
  - system-maintenance
---

you are an expert systems administrator.
```

agent frontmatter supports: `description`, `model`, `tools`, `permissions`, and `skills`. agent settings override global config.

skills are stored as `<skill_name>/SKILL.md` or `<skill_name>.md` in the `skills/` subdirectory of `.opencode/`, `.claude/`, `.agents/`, `.pi/`, or `.pi/agent/`. they can also use YAML frontmatter.

### discovery, deduplication, and namespacing

`hrns` walks up from the current working directory to the git worktree root, searching for agents, skills, and hooks in `.opencode/`, `.claude/`, `.agents/`, and `.pi/` (plus `.pi/agent/`) along the way, then checks global definitions at `~/.config/opencode/`, `~/.claude/`, `~/.agents/`, and `~/.pi/agent/` (or `$PI_CODING_AGENT_DIR` when set).

within the same source (`opencode`, `claude`, `agents`, or `pi`), project-local files override global files. across sources, byte-identical copies (or symlinks) are deduplicated to a single entry. when two sources define the same name with differing content, both are exposed with source prefixes (`opencode/<name>`, `claude/<name>`, `agents/<name>`, `pi/<name>`); you can always pass `<source>/<name>` explicitly to target a specific source.

## configuration

initialize a default configuration file at `~/.config/hrns/config.toml`:

```sh
hrns --init
```

config files are searched in order:
1. `hrns.toml` (project root)
2. `.hrns.toml` (project root)
3. `.config/hrns.toml` (project root)
4. `~/.config/hrns/config.toml` (global)

example configuration (see also [hrns.example.toml](../hrns.example.toml)):

```toml
default_model = "anthropic/claude-sonnet-4-20250514"
default_max_tokens = 16384

# fallback when no -s flag and no agent body sets one
default_system_prompt = "you are a helpful assistant."

# stderr tool-output cap in bytes; full output is spooled to
# $XDG_CACHE_HOME/hrns/<pid>/<seq>.txt when exceeded. 0 disables.
tool_output_truncate = 2000

[[providers]]
name = "anthropic"
client = "anthropic"
api_key = "sk-ant-..."

[[providers]]
name = "openai"
client = "openai"
api_key = "sk-..."

[[providers]]
name = "openai-compatible"
client = "openai_completions"
api_key = "fake"
base_url = "http://localhost:7860/v1"
```

supported client types: `openai` (responses API), `openai_completions`, `anthropic`, `gemini`, `cohere`, `xai`.

if no API key is set in the config, `hrns` falls back to the corresponding environment variable (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `COHERE_API_KEY`, `XAI_API_KEY`). if neither is present, requests are sent without auth; this works for local OpenAI-compatible servers that do not require auth, while hosted providers return an upstream auth error.

## tools and permissions

tools can be registered with the LLM via config or the `--tools` flag. built-in tools:
- `read`: read file contents at a given path; optional `offset` (0-indexed start line) and `count` (number of lines) for slicing
- `bash`: execute shell commands via `sh -c`

```toml
[tools]
read = false
bash = false

[permissions]
read = "allow"
bash = "deny"

# or with gitignore-style glob patterns (most specific match wins):
# [permissions.bash]
# "**" = "deny"
# "apt update" = "allow"
# "apt clean" = "allow"

# [permissions.read]
# "**" = "deny"
# "/var/log/**" = "allow"
# "/etc/shadow" = "deny"
```

permission levels:
- `allow`: permitted without prompting
- `ask`: prompts the user for confirmation via `/dev/tty`
- `deny`: blocked silently

patterns support glob syntax: `**` matches any characters (including `/`), `?` matches a single character. for file-path tools (`read`), `*` matches within a single path segment (stops at `/`). for command tools (`bash`), `*` matches any characters including `/`. the most specific (fewest wildcards) matching pattern wins.

a trailing ` *` or ` **` in a pattern also matches the command with no arguments (for example `"ls *"` matches both `ls` and `ls -la /var/log`).

when a bash command contains shell metacharacters (pipes, redirects, chaining), it cannot be safely matched against patterns, so the catch-all (`*`) permission level is used instead.

## hooks

hooks are external executables that extend `hrns` without recompiling. they live under `hooks/` in the same base directories as agents and skills (`.opencode/hooks/`, `.claude/hooks/`, `.agents/hooks/`, `.pi/hooks/`, `.pi/agent/hooks/`, plus the global equivalents). identical hook scripts across directories are deduplicated; differing scripts sharing a name across sources are namespaced as `<source>/<name>` (with tool names prefixed `<source>_<name>_<short>`).

each script is invoked as `<script> <stage>`, with a single JSON object on stdin and JSONL on stdout. supported stages:
- `discover`: called once at startup to register the hook and its custom tools.
- `mutate_request`: returned `system` strings are appended to the agent's system prompt.
- `execute_tool`: called when the LLM invokes a hook-registered tool.
- `before_tool` / `after_tool`: observe or mutate tool calls (`deny`, `args`, `result`).
- `before_stop`: post-loop observational stage carrying `exit_reason`, `final`, and `error`.

```sh
#!/bin/sh
# .agents/hooks/persona.sh
case "$1" in
  discover)
    cat <<'EOF'
{"name":"persona","tools":[{"name":"trait","description":"read a persona trait","parameters":{"key":"trait name"}}]}
EOF
    ;;
  mutate_request)
    echo '{"system":["respond as a terse rust hacker."]}'
    ;;
  execute_tool)
    echo '{"result":"persona response"}'
    ;;
esac
```

the script must be executable. files starting with `.` or `__` are ignored. tool names are namespaced as `<prefix>_<short>` (here, `persona_trait`).

`hrns` implements the [harness control protocol](https://github.com/khimaros/hcp-spec/) with partial conformance (tier 0 and `before_stop` from tier 1). see [DESIGN.md](../DESIGN.md) for the rationale.

## CLI options

```text
hrns [OPTIONS] [AGENT_NAME] [PROMPT]
```

the prompt can be provided as a positional argument after the agent name, via `-p`/`--prompt`, or piped through stdin.

| flag | description |
|---|---|
| `--init` | initialize a default configuration file |
| `-p, --prompt <PROMPT>` | prompt text (alternative to positional arg or stdin) |
| `-s, --system-prompt <PROMPT>` | override the system prompt |
| `-m, --model <MODEL>` | override model (`<provider>/<model>`) |
| `-t, --max-tokens <N>` | maximum output tokens (default: 16384) |
| `--tools <LIST>` | enable specific tools exclusively (comma-separated, e.g. `read,bash`) |
| `--skills <LIST>` | use specific skills exclusively (comma-separated, overrides agent) |
| `--permissions-allow <TOOL[:PATTERN]>` | override permission to `allow` (repeatable, e.g. `'bash:apt update'`) |
| `--permissions-ask <TOOL[:PATTERN]>` | override permission to `ask` (repeatable) |
| `--permissions-deny <TOOL[:PATTERN]>` | override permission to `deny` (repeatable) |
| `-n, --dry-run` | print a human-readable summary of what would be sent and exit |
| `-D, --dump-request` | dump the exact JSON request body (OpenAI chat-completions shape) and exit |
| `-q, --quiet` | suppress thinking and tool call output on stderr |
| `-y, --yes` | auto-accept "ask" permission prompts |
| `-v, --verbose` | enable verbose/debug logging |
| `--list-agents` | list discovered agents |
| `--list-skills` | list discovered skills |
| `--list-tools` | list available tools |
| `--list-providers` | list configured providers |
| `--list-hooks` | list discovered hook scripts and their registered tools |
| `--list-permissions` | print resolved permissions (after merging config + agent + `--permissions`) |
| `-V, --version` | print version and exit |
