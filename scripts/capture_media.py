#!/usr/bin/env python3
"""deterministic media capture for hrns using vhs and a local mock OpenAI server."""

import http.server
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import threading

ROOT = pathlib.Path(__file__).resolve().parents[1]
TAPE_SRC = ROOT / "docs/media/hero.tape"
HERO_OUT = ROOT / "docs/media/hero.png"
DEFAULT_BIN = ROOT / "target/release/hrns"


def _sse_chunk(delta: dict, finish_reason: str | None = None) -> bytes:
    payload = {
        "id": "chatcmpl-fixture",
        "object": "chat.completion.chunk",
        "created": 1700000000,
        "model": "fixture-model",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}],
    }
    return f"data: {json.dumps(payload)}\n\n".encode("utf-8")


class MockOpenAIHandler(http.server.BaseHTTPRequestHandler):
    """minimal local OpenAI chat-completions SSE server for deterministic demos."""

    def log_message(self, format, *args):
        return

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = json.loads(self.rfile.read(length).decode("utf-8"))
        messages = body.get("messages", [])
        has_tool_result = any(m.get("role") == "tool" for m in messages)
        user_text = " ".join(
            str(m.get("content", "")) for m in messages if m.get("role") == "user"
        )

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.end_headers()

        if "README.md" in user_text and not has_tool_result:
            chunks = [
                _sse_chunk({"role": "assistant", "reasoning_content": "reading README.md before summarizing."}),
                _sse_chunk(
                    {
                        "tool_calls": [
                            {
                                "index": 0,
                                "id": "call_read_1",
                                "type": "function",
                                "function": {
                                    "name": "read",
                                    "arguments": '{"path":"README.md"}',
                                },
                            }
                        ]
                    }
                ),
                _sse_chunk({}, finish_reason="tool_calls"),
            ]
        elif has_tool_result:
            chunks = [
                _sse_chunk(
                    {
                        "role": "assistant",
                        "content": (
                            "hrns is a one-shot unix agent runner for markdown agents and skills.\n"
                            "prompts stream in on stdin, responses write to stdout, and tool calls log to stderr."
                        ),
                    }
                ),
                _sse_chunk({}, finish_reason="stop"),
            ]
        else:
            chunks = [
                _sse_chunk(
                    {
                        "role": "assistant",
                        "reasoning_content": "pivot, partition, recurse -- keep it one sentence.",
                    }
                ),
                _sse_chunk(
                    {
                        "content": (
                            "quicksort picks a pivot, partitions elements around it, "
                            "and sorts each half recursively."
                        )
                    }
                ),
                _sse_chunk({}, finish_reason="stop"),
            ]

        for chunk in chunks:
            self.wfile.write(chunk)
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()


def seed_fixture(workdir: pathlib.Path, base_url: str) -> None:
    """populate an isolated fixture project with agents, config, and README."""
    (workdir / ".git").mkdir()
    agents_dir = workdir / ".agents/agents"
    agents_dir.mkdir(parents=True)
    (agents_dir / "admin.md").write_text(
        '---\ndescription: "perform scoped system administration tasks"\n'
        "tools:\n  read: true\n  bash: true\n"
        'permissions:\n  read:\n    "**": allow\n  bash:\n    "*": deny\n'
        '    "df *": allow\n---\n\nyou are a cautious systems administrator.\n',
        encoding="utf-8",
    )
    (agents_dir / "reviewer.md").write_text(
        '---\ndescription: "read and summarize repository files"\n'
        "tools:\n  read: true\n"
        'permissions:\n  read:\n    "**": allow\n---\n\nyou are a concise reviewer.\n',
        encoding="utf-8",
    )
    (agents_dir / "summarize.md").write_text(
        '---\ndescription: "distill piped text into brief notes"\n---\n\n'
        "summarize the input concisely.\n",
        encoding="utf-8",
    )
    (workdir / "README.md").write_text(
        "# hrns -- unix agent runner for markdown agents and skills.\n",
        encoding="utf-8",
    )
    (workdir / "hrns.toml").write_text(
        'default_model = "local/fixture-model"\n'
        "default_max_tokens = 2048\n\n"
        "[[providers]]\n"
        'name = "local"\n'
        'client = "openai_completions"\n'
        'api_key = "fixture"\n'
        f'base_url = "{base_url}"\n',
        encoding="utf-8",
    )


def resolve_vhs_tools() -> tuple[str, list[str]]:
    """return (vhs_binary, extra_path_dirs) using PATH or repo mise.toml."""
    if (vhs := shutil.which("vhs")) and shutil.which("ttyd"):
        return vhs, []
    if shutil.which("mise"):
        out = subprocess.check_output(
            ["mise", "exec", "--", "sh", "-c", "command -v vhs && command -v ttyd"],
            cwd=ROOT,
            text=True,
        ).splitlines()
        if len(out) >= 2:
            vhs_path, ttyd_path = out[0].strip(), out[1].strip()
            return vhs_path, [str(pathlib.Path(vhs_path).parent), str(pathlib.Path(ttyd_path).parent)]
    raise RuntimeError("vhs and ttyd not found; run `mise install`")


def main() -> int:
    hrns_bin = pathlib.Path(os.environ.get("HRNS_BIN", str(DEFAULT_BIN))).resolve()
    if not hrns_bin.is_file():
        print(f"error: hrns binary not found at {hrns_bin}; run `make build`", file=sys.stderr)
        return 1

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), MockOpenAIHandler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    try:
        with tempfile.TemporaryDirectory(prefix="hrns-media-") as tmp:
            tmp_path = pathlib.Path(tmp)
            project = tmp_path / "project"
            home = tmp_path / "home"
            bin_dir = tmp_path / "bin"
            project.mkdir()
            home.mkdir()
            bin_dir.mkdir()
            (bin_dir / "hrns").symlink_to(hrns_bin)

            seed_fixture(project, f"http://127.0.0.1:{port}/v1")
            (project / "docs/media").mkdir(parents=True)

            vhs_bin, extra_paths = resolve_vhs_tools()
            path_entries = [str(bin_dir), *extra_paths, os.environ.get("PATH", "")]
            env = {
                **os.environ,
                "PATH": ":".join(p for p in path_entries if p),
                "TERM": "xterm-256color",
                "HRNS_MEDIA_HOME": str(home),
                "XDG_CONFIG_HOME": str(home / ".config"),
                "XDG_CACHE_HOME": str(home / ".cache"),
                "HRNS_CONFIG": str(project / "hrns.toml"),
            }

            subprocess.run([vhs_bin, str(TAPE_SRC)], cwd=project, env=env, check=True)
            HERO_OUT.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(project / "docs/media/hero.png", HERO_OUT)
    finally:
        server.shutdown()
        server.server_close()

    size_kb = HERO_OUT.stat().st_size / 1024
    print(f"wrote {HERO_OUT.relative_to(ROOT)} ({size_kb:.1f} KB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
