# hrns

one-shot unix agent runner for markdown agents and skills: pipe a prompt in, get a streaming response out.

![hrns CLI streaming agent pipeline](docs/media/hero.png)

status: active | tags: ai, cli

most LLM agent tools lock you into an interactive TUI with proprietary state and opaque tool access. `hrns` reads plain markdown agents and skills from `.agents/`, `.claude/`, `.opencode/`, and `.pi/`, streams final text to stdout while logging reasoning and tool calls to stderr, and composes cleanly with standard unix pipes.

## features

- **markdown agents and skills**: walks up from the current directory to the git root searching `.agents/`, `.claude/`, `.opencode/`, and `.pi/` (plus global dirs), deduplicating identical files and namespacing conflicts by source (`opencode/`, `claude/`, `agents/`, `pi/`).
- **unix stream separation**: reads prompts from stdin or CLI args, streams response text to stdout, and writes dim-italic reasoning tokens plus tool activity to stderr.
- **scoped tools and glob permissions**: built-in `read` and `bash` tools gated by `allow`, `ask` (`/dev/tty`), or `deny` rules with most-specific glob matching.
- **multi-provider endpoints**: supports OpenAI, Anthropic, Gemini, Cohere, xAI, and OpenAI-compatible HTTP endpoints via TOML config and standard API key env vars.
- **external HCP hooks**: extend system prompts and register custom namespaced tools through executable scripts over JSONL stdin/stdout without recompiling.

## quick start

install the prebuilt Linux or macOS binary via `reap` (or download a verified archive with `SHA256SUMS` from [GitHub Releases](https://github.com/khimaros/hrns/releases)):

```sh
reap install github.com/khimaros/hrns
hrns --init
$EDITOR ~/.config/hrns/config.toml
echo "explain quicksort in one sentence" | hrns
```

## usage

```sh
hrns --list-agents                                    # list discovered agents
echo "what time is it?" | hrns my-agent               # pipe stdin to a named agent
hrns admin "list installed packages" | bash           # compose agent stdout with a shell
hrns -m openai/gpt-4o --tools read -p "audit main.rs" # override model and allowed tools
hrns -n admin "check disk usage"                      # dry-run resolved prompt and config
```

see [docs/reference.md](docs/reference.md) and [hrns.example.toml](hrns.example.toml) for agent frontmatter, TOML config, glob permissions, HCP hooks, and all CLI flags.

## architecture

```text
stdin / prompt  ->  agent + skill + hook discovery  ->  rig-core stream  ->  stdout (text)
                          |                                   |
                    TOML config +                       read / bash /
                    glob permissions                    hook tools  ->  stderr (reasoning + logs)
```

`hrns` is a Rust CLI backed by `hrns-core` (config loading, markdown frontmatter parsing, glob permission resolution, and history compaction) and `rig-core` for async provider streaming. external hook scripts follow the [harness control protocol](https://github.com/khimaros/hcp-spec/).

caveats: the CLI is strictly one-shot and keeps no session history on disk; interactive `ask` permissions require `/dev/tty` (or `-y` to auto-accept); hook support declares partial HCP conformance (tier 0 plus `before_stop`, omitting session-bound stages).

## development

toolchains are pinned in [mise.toml](mise.toml):

```sh
mise install
make            # build stripped release binary (target/release/hrns)
make lint       # cargo check and clippy
make test       # cargo unit/integration and workflow tests
make test-e2e   # end-to-end HCP conformance suite
make precommit  # full pre-commit gate
make media      # regenerate docs/media/hero.png via vhs + local mock server
make release    # package dist/ tarball + SHA256SUMS
```

see [REQUIREMENTS.md](REQUIREMENTS.md), [DESIGN.md](DESIGN.md), [ROADMAP.md](ROADMAP.md), and [docs/reference.md](docs/reference.md). licensed under [GPLv3](LICENSE).
