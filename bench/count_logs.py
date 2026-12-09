#!/usr/bin/env python3
"""Count selected activity in local assistant logs without exposing log content."""

from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import statistics
import sys
from collections import Counter, defaultdict
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any, Iterable


SOURCES = ("Claude Code", "Codex", "Antigravity (Orca)")
WEB_CATEGORIES = (
    "WebFetch",
    "WebSearch",
    "Codex web",
    "Antigravity web",
    "shell curl",
    "shell wget",
    "shell fastsh fetch",
    "shell other web",
)
WEB_GROUPS = ("Web 関連呼び出し合計", "ページ取得", "検索", "ページ取得＋検索（併用）", "区別不能")
POLL_TOOLS = {
    "bashoutput", "taskoutput", "writestdin", "monitor",
}
STOP_TOOLS = {
    "killshell", "taskstop", "kill", "terminate", "stop_process",
}
READ_TOOLS = {"read", "grep", "glob"}
SAVE_RE = re.compile(
    r"output\s+too\s+large|saved\s+(?:(?:full|large)\s+)?(?:output|to|in)|"
    r"output\s+saved|persisted[-_ ]output|written\s+to\s+(?:a\s+)?file",
    re.IGNORECASE,
)
QUOTED_PATH_RE = re.compile(r"['\"](/[^'\"]+)['\"]")
ABS_PATH_RE = re.compile(r"(?<![A-Za-z0-9_.-])(/[A-Za-z0-9_./@+ -]+)")
REL_OUTPUT_RE = re.compile(
    r"(?<![A-Za-z0-9_.-])((?:[^\s/'\"]*/)?(?:persisted[-_ ]output[^\s/'\"]*|"
    r"[^\s/'\"]+\.(?:txt|log|out|md|json|jsonl)))(?![A-Za-z0-9_.-])",
    re.IGNORECASE,
)
TIMESTAMP_KEYS = {
    "timestamp", "created_at", "createdat", "event_time", "eventtime", "ts",
}
SESSION_KEYS = {"sessionid", "session_id", "conversation_id", "conversationid"}
UNKNOWN = object()


def parse_datetime(value: str) -> datetime:
    text = value.strip()
    if text.endswith("Z"):
        text = text[:-1] + "+00:00"
    parsed = datetime.fromisoformat(text)
    if parsed.tzinfo is None:
        parsed = parsed.astimezone()
    return parsed.astimezone(timezone.utc)


def as_datetime(value: Any) -> datetime | None:
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        number = float(value)
        if number > 10**12:
            number /= 1000.0
        try:
            return datetime.fromtimestamp(number, tz=timezone.utc)
        except (OverflowError, OSError, ValueError):
            return None
    if isinstance(value, str):
        try:
            return parse_datetime(value)
        except (ValueError, OverflowError, OSError):
            return None
    return None


def walk(value: Any) -> Iterable[Any]:
    yield value
    if isinstance(value, dict):
        for nested in value.values():
            yield from walk(nested)
    elif isinstance(value, list):
        for nested in value:
            yield from walk(nested)


def find_datetime(record: Any, fallback: datetime | None) -> datetime | None:
    if isinstance(record, dict):
        for key, value in record.items():
            if key.lower() in TIMESTAMP_KEYS:
                found = as_datetime(value)
                if found is not None:
                    return found
        # A few exporters nest event time inside one wrapper.
        for key in ("message", "payload", "event", "item"):
            child = record.get(key)
            if isinstance(child, dict):
                found = find_datetime(child, None)
                if found is not None:
                    return found
    return fallback


def collect_session_ids(record: Any, found: set[str]) -> None:
    if not isinstance(record, dict):
        return
    candidates = [record]
    for wrapper in ("payload", "metadata", "session_meta", "conversation"):
        child = record.get(wrapper)
        if isinstance(child, dict):
            candidates.append(child)
    for node in candidates:
        for key, value in node.items():
            if key.lower() in SESSION_KEYS and isinstance(value, (str, int)):
                # IDs stay in memory and are never serialized or printed.
                found.add(str(value))
        if node.get("type") == "session_meta" and isinstance(node.get("id"), (str, int)):
            found.add(str(node["id"]))
    payload = record.get("payload")
    if record.get("type") == "session_meta" and isinstance(payload, dict) and isinstance(payload.get("id"), (str, int)):
        found.add(str(payload["id"]))


def value_text(value: Any) -> str:
    if isinstance(value, str):
        return value
    if isinstance(value, (int, float, bool)):
        return str(value)
    if isinstance(value, list):
        return "\n".join(part for part in (value_text(item) for item in value) if part)
    if isinstance(value, dict):
        for key in ("text", "output_text", "stdout", "content", "output", "result", "body"):
            if key in value:
                text = value_text(value[key])
                if text:
                    return text
        return ""
    return ""


def output_bytes(value: Any) -> int | None:
    if value is None:
        return None
    text = value_text(value)
    if not text:
        return None
    return len(text.encode("utf-8"))


def norm_name(value: Any) -> str:
    return str(value or "").strip().lower().replace("-", "_").replace(" ", "_")


def direct_tool_name(node: dict[str, Any]) -> str:
    for key in ("name", "tool_name", "toolName", "tool"):
        value = node.get(key)
        if isinstance(value, str):
            return value
    function = node.get("function")
    if isinstance(function, dict) and isinstance(function.get("name"), str):
        return function["name"]
    return ""


def make_call(name: str, args: Any, call_id: Any = None, result: Any = None) -> dict[str, Any]:
    return {
        "name": name,
        "args": args if isinstance(args, (dict, list, str)) else {},
        "id": str(call_id) if call_id is not None else None,
        "result": result,
    }


def content_items(content: Any) -> list[Any]:
    if isinstance(content, list):
        return content
    if isinstance(content, dict):
        return [content]
    return []


def normalize_record(source: str, record: Any, index: int) -> tuple[list[dict[str, Any]], list[dict[str, Any]], bool]:
    """Return message events, standalone tool results, and whether shape was recognized."""
    messages: list[dict[str, Any]] = []
    results: list[dict[str, Any]] = []
    recognized = False
    if not isinstance(record, dict):
        return messages, results, False

    if source == "Claude Code":
        message = record.get("message")
        if not isinstance(message, dict):
            message = record
        role = str(message.get("role", record.get("type", ""))).lower()
        raw_content = message.get("content", record.get("content"))
        parts = content_items(raw_content)
        calls: list[dict[str, Any]] = []
        result_parts: list[dict[str, Any]] = []
        for part_index, part in enumerate(parts):
            if not isinstance(part, dict):
                continue
            part_type = norm_name(part.get("type"))
            if part_type in {"tool_use", "tool_call", "function_call"}:
                name = direct_tool_name(part)
                if name:
                    calls.append(make_call(name, part.get("input", part.get("arguments", {})),
                                           part.get("id", part.get("call_id", f"{index}:{part_index}")),
                                           part.get("toolUseResult")))
                    recognized = True
            elif part_type in {"tool_result", "function_call_output"}:
                result_parts.append({
                    "id": part.get("tool_use_id", part.get("tool_call_id", part.get("call_id"))),
                    "value": part.get("content", part.get("output", part.get("result"))),
                })
                recognized = True
        if record.get("toolUseResult") is not None and calls:
            calls[0]["result"] = record.get("toolUseResult")
        if calls or role in {"assistant", "user"}:
            is_tool_result = bool(result_parts) or (role == "user" and "toolUseResult" in record)
            messages.append({
                "role": "assistant" if calls else role,
                "user": role == "user" and not is_tool_result,
                "calls": calls,
            })
        results.extend(result_parts)
        if role in {"assistant", "user"} or record.get("type") in {"assistant", "user"}:
            recognized = True
        return messages, results, recognized

    # Codex and Antigravity exporters vary. Use only structural tool/message fields.
    payload = record.get("payload", record.get("item", record))
    if not isinstance(payload, dict):
        return messages, results, False
    kind = norm_name(payload.get("type", record.get("type", "")))
    role = str(payload.get("role", record.get("role", ""))).lower()
    content = payload.get("content", payload.get("message", record.get("content")))

    if kind in {"function_call_output", "custom_tool_call_output", "tool_result", "tool_output"}:
        results.append({
            "id": payload.get("call_id", payload.get("tool_call_id", payload.get("tool_use_id"))),
            "value": payload.get("output", payload.get("content", payload.get("result"))),
        })
        return messages, results, True

    if kind in {"user_message", "user_input"} or role == "user":
        messages.append({"role": "user", "user": True, "calls": []})
        recognized = True

    calls: list[dict[str, Any]] = []
    possible_nodes = [payload]
    if isinstance(record.get("tool_calls"), list):
        possible_nodes.extend(x for x in record["tool_calls"] if isinstance(x, dict))
    for node in possible_nodes:
        node_kind = norm_name(node.get("type"))
        name = direct_tool_name(node)
        if source == "Antigravity (Orca)" and name in {"run_command", "read_file", "write_file", "edit_file"}:
            args = node.get("args", node.get("input", node.get("arguments", {})))
            calls.append(make_call(name, args, node.get("id", f"{index}:{len(calls)}"), node.get("output")))
            recognized = True
            continue
        if source == "Codex" and name == "exec":
            code = node.get("input", node.get("arguments", ""))
            if isinstance(code, str):
                web_objects = extract_codex_tool_objects(code, "web__run")
                web_keys: list[str] = []
                for object_text in web_objects:
                    for key in object_args(object_text):
                        if key not in web_keys:
                            web_keys.append(key)
                if "tools.web__run(" in code:
                    calls.append(make_call("codex_web", {"code": code, "web_keys": web_keys}, node.get("call_id", node.get("id")), node.get("output")))
                if "tools.exec_command(" in code:
                    for sub_index, args in enumerate(extract_codex_exec_commands(code)):
                        args["sub_index"] = sub_index
                        calls.append(make_call("exec_command", args, node.get("call_id", node.get("id")), node.get("output")))
                for sub_index, object_text in enumerate(extract_codex_tool_objects(code, "write_stdin")):
                    args = object_args(object_text)
                    args["sub_index"] = sub_index
                    calls.append(make_call("write_stdin", args, node.get("call_id", node.get("id"))))
            recognized = True
            continue
        looks_like_call = (
            node_kind in {"function_call", "custom_tool_call", "tool_call", "tool_use", "web_search_call",
                          "command_execution", "exec_command", "browser_call"}
            or (bool(name) and any(k in node for k in ("arguments", "input", "parameters", "args")))
        )
        if looks_like_call and name:
            args = node.get("arguments", node.get("input", node.get("parameters", node.get("args", {}))))
            if isinstance(args, str):
                try:
                    parsed = json.loads(args)
                    if isinstance(parsed, (dict, list)):
                        args = parsed
                except (ValueError, TypeError):
                    pass
            calls.append(make_call(name, args, node.get("call_id", node.get("tool_call_id", node.get("id"))),
                                   node.get("output", node.get("result"))))
            recognized = True
    if calls:
        messages.append({"role": "assistant", "user": False, "calls": calls})
    elif role == "assistant" or kind in {"message", "assistant_message"}:
        messages.append({"role": "assistant", "user": False, "calls": []})
        recognized = True

    # Some transcript formats put tool calls in content parts.
    for part_index, part in enumerate(content_items(content)):
        if not isinstance(part, dict):
            continue
        part_type = norm_name(part.get("type"))
        if part_type in {"tool_use", "tool_call", "function_call", "web_search_call"}:
            name = direct_tool_name(part)
            if name:
                if not messages or messages[-1].get("role") != "assistant":
                    messages.append({"role": "assistant", "user": False, "calls": []})
                messages[-1]["calls"].append(make_call(name, part.get("input", part.get("arguments", {})),
                    part.get("id", part.get("call_id", f"{index}:{part_index}")), part.get("output")))
                recognized = True
        elif part_type in {"tool_result", "function_call_output"}:
            results.append({"id": part.get("tool_use_id", part.get("call_id", part.get("tool_call_id"))),
                            "value": part.get("content", part.get("output", part.get("result")))})
            recognized = True

    return messages, results, recognized


def get_command(args: Any) -> str:
    if isinstance(args, str):
        return args
    if isinstance(args, list):
        return " ".join(str(item) for item in args)
    if isinstance(args, dict):
        if isinstance(args.get("CommandLine"), str):
            return args["CommandLine"]
        for key in ("command", "cmd", "script", "shell_command", "code"):
            value = args.get(key)
            if isinstance(value, str):
                match = re.search(r"(?:cmd|command)\s*:\s*(['\"])(.*?)\1", value, re.DOTALL)
                if match:
                    return match.group(2)
                return value
            if isinstance(value, list):
                return " ".join(str(item) for item in value)
    return ""


def extract_codex_tool_objects(code: str, tool: str) -> list[str]:
    """Extract object arguments passed to tools.<tool>(...) in source order."""
    objects: list[str] = []
    marker = f"tools.{tool}("
    position = 0
    while (call_start := code.find(marker, position)) >= 0:
        position = call_start + len(marker)
        while position < len(code) and code[position].isspace():
            position += 1
        if position >= len(code) or code[position] != "{":
            continue
        object_start = position
        depth = 0
        quote: str | None = None
        escaped = False
        while position < len(code):
            char = code[position]
            if quote:
                if escaped:
                    escaped = False
                elif char == "\\":
                    escaped = True
                elif char == quote:
                    quote = None
            elif char in {"'", '"', '`'}:
                quote = char
            elif char == "{":
                depth += 1
            elif char == "}":
                depth -= 1
                if depth == 0:
                    position += 1
                    objects.append(code[object_start:position])
                    break
            position += 1
    return objects


def object_args(text: str) -> dict[str, Any]:
    """Read top-level object keys and JSON-compatible values from JS-like text."""
    args: dict[str, Any] = {}
    decoder = json.JSONDecoder()
    object_text = text.strip()
    if object_text.startswith("{") and object_text.endswith("}"):
        object_text = object_text[1:-1]
    position = 0
    while position < len(object_text):
        while position < len(object_text) and (object_text[position].isspace() or object_text[position] == ","):
            position += 1
        if position >= len(object_text):
            break
        key_start = position
        if object_text[position] in {'"', "'"}:
            q = object_text[position]
            position += 1
            chars = []
            while position < len(object_text) and object_text[position] != q:
                if object_text[position] == "\\" and position + 1 < len(object_text):
                    position += 1
                chars.append(object_text[position])
                position += 1
            key = "".join(chars)
            position += position < len(object_text)
        else:
            match = re.match(r"[A-Za-z_$][\w$]*", object_text[position:])
            if not match:
                position += 1
                continue
            key = match.group(0)
            position += len(key)
        while position < len(object_text) and object_text[position].isspace():
            position += 1
        if position >= len(object_text) or object_text[position] != ":":
            position = max(position, key_start + 1)
            continue
        position += 1
        while position < len(object_text) and object_text[position].isspace():
            position += 1
        value_start = position
        if position < len(object_text) and object_text[position] == "'":
            position += 1
            chars: list[str] = []
            while position < len(object_text) and object_text[position] != "'":
                char = object_text[position]
                if char == "\\" and position + 1 < len(object_text):
                    position += 1
                    char = {"n": "\n", "t": "\t", "\\": "\\", "'": "'", '"': '"'}.get(object_text[position], object_text[position])
                chars.append(char)
                position += 1
            position += position < len(object_text)
            args[key] = "".join(chars)
        else:
            try:
                value, end = decoder.raw_decode(object_text, position)
                args[key] = value
                position = end
            except (ValueError, TypeError):
                args[key] = UNKNOWN
                # Skip a JS expression, respecting nested delimiters and quoted text.
                depth = 0
                quote: str | None = None
                escaped = False
                while position < len(object_text):
                    char = object_text[position]
                    if quote:
                        if escaped:
                            escaped = False
                        elif char == "\\":
                            escaped = True
                        elif char == quote:
                            quote = None
                    elif char in {'"', "'", '`'}:
                        quote = char
                    elif char in "([{":
                        depth += 1
                    elif char in ")]}" and depth:
                        depth -= 1
                    elif char == "," and depth == 0:
                        break
                    position += 1
        if position == value_start:
            position += 1
    return args


def extract_codex_exec_commands(code: str) -> list[dict[str, Any]]:
    """Extract shell commands from JavaScript-like Codex exec input."""
    commands: list[dict[str, Any]] = []
    for object_text in extract_codex_tool_objects(code, "exec_command"):
        args = object_args(object_text)
        value = args.get("cmd")
        if isinstance(value, str):
            command = value
        elif isinstance(value, list):
            command = " ".join(str(part) for part in value)
        else:
            args["command"] = code
            commands.append(args)
            continue
        try:
            tokens = shlex.split(command, posix=True)
        except ValueError:
            tokens = []
        if len(tokens) >= 3 and os.path.basename(tokens[0]) in {"bash", "zsh"} and tokens[1] == "-lc":
            command = tokens[2]
        args["command"] = command
        commands.append(args)
    return commands


def web_category(source: str, name: str, args: Any) -> str | None:
    tool = norm_name(name)
    if source == "Codex" and tool == "codex_web":
        return "Codex web"
    if tool in {"webfetch", "web_fetch"}:
        return "WebFetch"
    if tool in {"websearch", "web_search"}:
        return "WebSearch" if source == "Claude Code" else (
            "Codex web" if source == "Codex" else "Antigravity web")
    if source == "Codex" and tool in {"search_query", "open", "click", "find", "browse", "web_search_call"}:
        return "Codex web"
    if source == "Antigravity (Orca)" and any(word in tool for word in ("web", "browser", "search", "fetch")):
        return "Antigravity web"
    if tool in {"bash", "shell", "exec_command", "command", "terminal", "run", "run_command"}:
        command = get_command(args).lower()
        if re.search(r"(?:^|[;&|\s])curl(?:\s|$)", command):
            return "shell curl"
        if re.search(r"(?:^|[;&|\s])wget(?:\s|$)", command):
            return "shell wget"
        if re.search(r"(?:^|[;&|\s])fastsh\s+fetch(?:\s|$)", command):
            return "shell fastsh fetch"
        if re.search(r"(?:^|[;&|\s])(?:fastsh\s+websearch|websearch)(?:\s|$)", command):
            return "shell other web"
    return None


def web_group(source: str, name: str, args: Any) -> str | None:
    category = web_category(source, name, args)
    if category is None:
        return None
    tool = norm_name(name)
    if category in {"WebFetch", "shell curl", "shell wget", "shell fastsh fetch"}:
        return "ページ取得"
    if category == "WebSearch":
        return "検索"
    if source == "Codex":
        command = get_command(args).lower()
        if category.startswith("shell "):
            return "検索" if "websearch" in command else "ページ取得"
        keys = set(args.get("web_keys", [])) if isinstance(args, dict) else set()
        page = bool(keys & {"open", "find", "click", "screenshot"})
        search = bool(keys & {"search_query", "image_query"})
        if page and search:
            return "ページ取得＋検索（併用）"
        if page:
            return "ページ取得"
        if search:
            return "検索"
        return "区別不能"
    return "ページ取得"


def shell_read_only(command: str) -> bool:
    if not command.strip():
        return False
    # A command is read-only only if every simple pipeline/chain segment starts with a known reader.
    segments = re.split(r"\s*(?:&&|\|\||;|\|)\s*", command)
    if not segments:
        return False
    for segment in segments:
        try:
            tokens = shlex.split(segment, posix=True)
        except ValueError:
            return False
        while tokens and (tokens[0] == "sudo" or re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", tokens[0])):
            tokens.pop(0)
        if not tokens:
            return False
        executable = os.path.basename(tokens[0])
        if executable == "git":
            if len(tokens) < 2 or tokens[1] not in {"status", "log", "diff", "show", "rev-parse", "branch"}:
                return False
        elif executable not in {"ls", "cat", "head", "tail", "sed", "grep", "rg", "find", "wc", "stat", "pwd", "file"}:
            return False
        if any(token in {">", ">>", "-i", "--in-place", "-delete", "-exec"} for token in tokens):
            return False
    return True


def is_read_call(call: dict[str, Any]) -> bool:
    name = norm_name(call.get("name"))
    if name in READ_TOOLS or name == "read_file":
        return True
    if name in {"bash", "shell", "exec_command", "command", "terminal", "run", "run_command"}:
        return shell_read_only(get_command(call.get("args", {})))
    return False


def call_paths(call: dict[str, Any]) -> set[str]:
    args = call.get("args", {})
    candidates: list[str] = []
    if isinstance(args, dict):
        for key, value in args.items():
            if key.lower() in {"path", "file_path", "filepath", "filename", "target", "targetfile", "file"} and isinstance(value, str):
                candidates.append(value)
        command = get_command(args)
        if command:
            candidates.append(command)
    elif isinstance(args, str):
        candidates.append(args)
    found: set[str] = set()
    for candidate in candidates:
        found.update(extract_paths(candidate))
    return found


def extract_paths(text: str) -> set[str]:
    values: set[str] = set()
    for match in QUOTED_PATH_RE.findall(text):
        values.add(os.path.normpath(match.rstrip(".,;:)")))
    for match in ABS_PATH_RE.findall(text):
        cleaned = match.rstrip(".,;:)]}")
        if len(cleaned) > 1:
            values.add(os.path.normpath(cleaned))
    for match in REL_OUTPUT_RE.findall(text):
        values.add(os.path.normpath(match.rstrip(".,;:)]}")))
    return values


def shape_template(value: Any, depth: int = 0) -> str:
    if isinstance(value, dict):
        if depth >= 2:
            return "<object>"
        types = sorted({shape_template(v, depth + 1) for v in value.values()})
        return "<object>{" + ", ".join("<field>: " + t for t in types[:6]) + (", …" if len(types) > 6 else "") + "}"
    if isinstance(value, list):
        kinds = sorted({shape_template(v, depth + 1) for v in value[:20]})
        return "<array>[" + (", ".join(kinds[:4]) if kinds else "<empty>") + "]"
    if isinstance(value, str):
        return "<string>"
    if isinstance(value, bool):
        return "<boolean>"
    if isinstance(value, (int, float)):
        return "<number>"
    if value is None:
        return "<null>"
    return "<value>"


def reason_for_error(error: BaseException) -> str:
    if isinstance(error, PermissionError):
        return "permission_denied"
    if isinstance(error, UnicodeError):
        return "invalid_encoding"
    if isinstance(error, FileNotFoundError):
        return "file_disappeared"
    return "read_error"


def discover() -> dict[str, list[Path]]:
    home = Path.home()
    roots = {
        "Claude Code": home / ".claude" / "projects",
        "Codex": home / ".codex" / "sessions",
        "Antigravity (Orca)": home / "Library" / "Application Support" / "orca" / "agy-sessions",
    }
    output: dict[str, list[Path]] = {}
    for source, root in roots.items():
        if source == "Antigravity (Orca)":
            output[source] = sorted(root.glob("*/brain/*/.system_generated/logs/transcript.jsonl")) if root.is_dir() else []
        else:
            output[source] = sorted(root.rglob("*.jsonl")) if root.is_dir() else []
    return output


def new_source_data() -> dict[str, Any]:
    return {
        "files": 0,
        "sessions": 0,
        "records": 0,
        "in_period_records": 0,
        "reasons": Counter(),
        "web": {category: {"calls": 0, "sizes": []} for category in WEB_CATEGORIES},
        "web_groups": {category: {"calls": 0, "sizes": []} for category in WEB_GROUPS},
        "large_saved": 0,
        "reread_saved": 0,
        "reread_saved_raw": 0,
        "mergeable_turns": 0,
        "background_started": 0,
        "background_polled": 0,
        "background_stopped": 0,
        "codex_poll_empty_write_stdin": 0,
        "codex_poll_input_write_stdin": 0,
        "codex_poll_unknown_write_stdin": 0,
        "codex_poll_wait": 0,
        "codex_poll_linked_session": 0,
        "codex_poll_session_link_reason": None,
        "antigravity_shapes": Counter(),
    }


def process_file(source: str, path: Path, start: datetime, end: datetime, data: dict[str, Any], file_slot: int) -> set[str]:
    ids: set[str] = set()
    file_fallback = f"<file-{file_slot}>"
    web_calls_before = sum(metric["calls"] for metric in data["web"].values())
    messages: list[dict[str, Any]] = []
    output_by_id: dict[str, Any] = {}
    records: list[tuple[Any, datetime | None, int, list[dict[str, Any]], list[dict[str, Any]], bool]] = []
    try:
        stat = path.stat()
        mtime = datetime.fromtimestamp(stat.st_mtime, tz=timezone.utc)
    except OSError:
        mtime = None
        data["reasons"]["mtime_unavailable"] += 1
    try:
        with path.open("r", encoding="utf-8", errors="strict") as stream:
            for line_no, line in enumerate(stream, 1):
                if not line.strip():
                    continue
                try:
                    record = json.loads(line)
                except (json.JSONDecodeError, UnicodeError):
                    data["reasons"]["invalid_json"] += 1
                    continue
                timestamp = find_datetime(record, mtime)
                event_messages, result_events, recognized = normalize_record(source, record, line_no)
                records.append((record, timestamp, line_no, event_messages, result_events, recognized))
    except OSError as error:
        data["reasons"][reason_for_error(error)] += 1
        ids.add(file_fallback)
        return ids
    except UnicodeError:
        data["reasons"]["invalid_encoding"] += 1
        ids.add(file_fallback)
        return ids

    if not records:
        data["reasons"]["empty_file"] += 1
        ids.add(file_fallback)
        return ids

    data["records"] += len(records)
    recognized_count = 0
    period_records_here = 0
    for record, timestamp, line_no, event_messages, result_events, recognized in records:
        collect_session_ids(record, ids)
        if source == "Antigravity (Orca)":
            data["antigravity_shapes"][shape_template(record)] += 1
        if recognized:
            recognized_count += 1
        in_period = timestamp is not None and start <= timestamp <= end
        if in_period:
            data["in_period_records"] += 1
            period_records_here += 1
        for result in result_events:
            call_id = result.get("id")
            if call_id is not None:
                output_by_id[str(call_id)] = result.get("value")
        if source == "Codex" and result_events:
            messages.append({"role": "tool", "user": False, "calls": [],
                             "in_period": in_period, "timestamp": timestamp, "record_line": line_no})
        for message in event_messages:
            message = dict(message)
            message["in_period"] = in_period
            message["timestamp"] = timestamp
            message["record_line"] = line_no
            messages.append(message)

    if not recognized_count:
        data["reasons"]["unsupported_schema"] += 1
    if period_records_here == 0:
        data["reasons"]["no_records_in_period"] += 1

    calls_seen: set[tuple[str, str, Any]] = set()
    background_sessions: set[str] = set()
    save_artifacts: set[str] = set()
    for message in messages:
        for call_index, call in enumerate(message.get("calls", [])):
            name = str(call.get("name", ""))
            call_id = call.get("id") or f"{file_slot}:{message['record_line']}:{call_index}"
            # A call may be repeated in lifecycle records; count each call ID once.
            sub_index = call.get("args", {}).get("sub_index") if isinstance(call.get("args"), dict) else None
            identity = (name, str(call_id), sub_index)
            if identity in calls_seen:
                continue
            calls_seen.add(identity)
            result = call.get("result")
            if result is None:
                result = output_by_id.get(str(call_id))
            if not message.get("in_period"):
                continue

            category = web_category(source, name, call.get("args"))
            if category:
                metric = data["web"].setdefault(category, {"calls": 0, "sizes": []})
                metric["calls"] += 1
                size = output_bytes(result)
                if size is not None:
                    metric["sizes"].append(size)
                group = web_group(source, name, call.get("args"))
                for group_name in ("Web 関連呼び出し合計", group):
                    if group_name:
                        grouped = data["web_groups"][group_name]
                        grouped["calls"] += 1
                        if size is not None:
                            grouped["sizes"].append(size)

            tool = norm_name(name)
            args = call.get("args", {})
            if tool in {"bash", "shell", "exec_command", "command", "terminal", "run", "run_command"}:
                if isinstance(args, dict) and any(
                    args.get(flag) is True for flag in ("run_in_background", "background", "detach")
                ):
                    data["background_started"] += 1
                elif source == "Codex" and isinstance(args, dict):
                    result_text = value_text(result)
                    session_matches = re.findall(
                        r'\\?"wall_time_seconds\\?"\s*:\s*[0-9.eE+-]+\s*,\s*\\?"session_id\\?"\s*:\s*(\d+)',
                        result_text,
                    )
                    session_matches.extend(re.findall(r"Process running with session ID (\d+)", result_text))
                    new_sessions = set(session_matches) - background_sessions
                    data["background_started"] += len(new_sessions)
                    background_sessions.update(new_sessions)
                elif source == "Antigravity (Orca)" and isinstance(args, dict):
                    wait_ms = args.get("WaitMsBeforeAsync")
                    if isinstance(wait_ms, (int, float)) and wait_ms > 0:
                        data["background_started"] += 1
            if tool in POLL_TOOLS or tool.replace("_", "") in POLL_TOOLS:
                data["background_polled"] += 1
            if source == "Codex" and tool == "write_stdin":
                args = call.get("args", {})
                chars = args.get("chars") if isinstance(args, dict) else None
                if chars == "":
                    data["codex_poll_empty_write_stdin"] += 1
                elif isinstance(chars, str):
                    data["codex_poll_input_write_stdin"] += 1
                else:
                    data["codex_poll_unknown_write_stdin"] += 1
                session_id = args.get("session_id") if isinstance(args, dict) else None
                if isinstance(session_id, (str, int)) and session_id is not UNKNOWN and str(session_id) in background_sessions:
                    data["codex_poll_linked_session"] += 1
            if source == "Codex" and tool == "wait":
                data["codex_poll_wait"] += 1
                args = call.get("args", {})
                session_id = args.get("session_id") if isinstance(args, dict) else None
                if isinstance(session_id, (str, int)) and session_id is not UNKNOWN and str(session_id) in background_sessions:
                    data["codex_poll_linked_session"] += 1
            if source == "Codex" and tool == "wait":
                data["background_polled"] += 1
            if tool.replace("_", "") in STOP_TOOLS:
                data["background_stopped"] += 1

            result_text = value_text(result)
            if result_text and SAVE_RE.search(result_text):
                data["large_saved"] += 1
                save_artifacts.update(extract_paths(result_text))

    if source == "Antigravity (Orca)" and sum(metric["calls"] for metric in data["web"].values()) == web_calls_before:
        data["reasons"]["no_matching_web_calls"] += 1

    # Observe reads before registering results from the same record.
    artifacts: set[str] = set()
    reread_ids: set[tuple[str, str, Any]] = set()
    read_events_raw = 0
    for _record, timestamp, line_no, row_messages, row_results, _recognized in records:
        in_period = timestamp is not None and start <= timestamp <= end
        for message in row_messages:
            for call_index, call in enumerate(message.get("calls", [])):
                if not in_period or message.get("role") != "assistant" or not is_read_call(call):
                    continue
                paths = call_paths(call)
                if any(path in artifacts or any(path.endswith(saved) or saved.endswith(path) for saved in artifacts if len(saved) > 3)
                       for path in paths):
                    read_events_raw += 1
                    call_id = call.get("id") or f"{file_slot}:{line_no}:{call_index}"
                    sub_index = call.get("args", {}).get("sub_index") if isinstance(call.get("args"), dict) else None
                    reread_ids.add((str(call.get("name", "")), str(call_id), sub_index))
        if in_period:
            result_values = [item.get("value") for item in row_results]
            for message in row_messages:
                if message.get("role") != "assistant":
                    continue
                for call in message.get("calls", []):
                    if call.get("result") is not None:
                        result_values.append(call["result"])
            for value in result_values:
                text_value = value_text(value)
                if text_value and SAVE_RE.search(text_value):
                    artifacts.update(extract_paths(text_value))
    data["reread_saved"] += len(reread_ids)
    data["reread_saved_raw"] += read_events_raw

    # Count at most once per user turn, and only across separate assistant messages.
    turn_has_pair = False
    previous_assistant_read = False
    pending_codex_read: bool | None = None

    def flush_codex_group() -> None:
        nonlocal pending_codex_read, previous_assistant_read, turn_has_pair
        if pending_codex_read is not None:
            if pending_codex_read and previous_assistant_read:
                turn_has_pair = True
            previous_assistant_read = pending_codex_read
            pending_codex_read = None

    for message in messages:
        if message.get("user"):
            flush_codex_group()
            if turn_has_pair:
                data["mergeable_turns"] += 1
            turn_has_pair = False
            previous_assistant_read = False
            continue
        if source == "Codex" and message.get("role") == "assistant" and message.get("calls"):
            current_read = message.get("in_period", False) and any(is_read_call(call) for call in message["calls"])
            pending_codex_read = current_read if pending_codex_read is None else (pending_codex_read or current_read)
            continue
        if source == "Codex" and message.get("role") == "tool":
            flush_codex_group()
            continue
        flush_codex_group()
        if message.get("role") != "assistant":
            continue
        current_read = message.get("in_period", False) and any(is_read_call(call) for call in message.get("calls", []))
        if current_read and previous_assistant_read:
            turn_has_pair = True
        previous_assistant_read = current_read
    flush_codex_group()
    if turn_has_pair:
        data["mergeable_turns"] += 1

    if not ids:
        ids.add(file_fallback)
    return ids


def stats(values: list[int]) -> dict[str, int | float | None]:
    if not values:
        return {"sample_count": 0, "median": None, "mean": None, "max": None}
    return {
        "sample_count": len(values),
        "median": statistics.median(values),
        "mean": round(statistics.fmean(values), 2),
        "max": max(values),
    }


def build_report(days: int, reference: datetime, run_at: datetime, files: dict[str, list[Path]]) -> tuple[dict[str, Any], dict[str, Any]]:
    start = reference - timedelta(days=days)
    summary: dict[str, Any] = {
        "run_at": run_at.isoformat(),
        "reference_at": reference.isoformat(),
        "days": days,
        "period_start": start.date().isoformat(),
        "period_end": reference.date().isoformat(),
        "sources": {},
    }
    internal: dict[str, Any] = {}
    for source in SOURCES:
        data = new_source_data()
        data["files"] = len(files[source])
        ids: set[str] = set()
        for index, path in enumerate(files[source]):
            file_ids = process_file(source, path, start, reference, data, index)
            ids.update(file_ids)
        data["sessions"] = len(ids) if ids else len(files[source])
        if not files[source]:
            data["reasons"]["no_files"] += 1
        web = {
            category: {"calls": metric["calls"], "result_size_bytes": stats(metric["sizes"])}
            for category, metric in sorted(data["web"].items())
        }
        web_groups = {category: {"calls": metric["calls"], "result_size_bytes": stats(metric["sizes"])}
                      for category, metric in data["web_groups"].items()}
        item = {
            "sessions": data["sessions"],
            "files": data["files"],
            "records": data["records"],
            "records_in_period": data["in_period_records"],
            "web": web,
            "web_groups": web_groups,
            "large_output_saved": data["large_saved"],
            "saved_output_reread_same_session": data["reread_saved"],
            "saved_output_reread_events_raw": data["reread_saved_raw"],
            "mergeable_read_turns": data["mergeable_turns"],
            "background_started": data["background_started"],
            "background_output_polls": data["background_polled"],
            "background_forced_stops": data["background_stopped"],
            "codex_background_session_calls": {
                "empty_write_stdin": data["codex_poll_empty_write_stdin"],
                "input_write_stdin": data["codex_poll_input_write_stdin"],
                "unknown_write_stdin": data["codex_poll_unknown_write_stdin"],
                "wait": data["codex_poll_wait"],
                "linked_to_prior_background_session": data["codex_poll_linked_session"] if data["codex_poll_linked_session"] else None,
                "linkage_note": "No session_id matched a prior background start in this file." if not data["codex_poll_linked_session"] else None,
            },
            "reasons": dict(sorted(data["reasons"].items())),
        }
        if source == "Antigravity (Orca)":
            shapes = sorted(data["antigravity_shapes"].keys())
            item["observed_structure"] = shapes[:5] or ["<no readable record>"]
            if len(shapes) > 5:
                item["observed_structure"].append("<additional-shapes>")
            item["expected_structure"] = (
                "<hash>/brain/<conversation-id>/.system_generated/logs/transcript.jsonl; "
                "each line: <object> with placeholder fields only"
            )
        summary["sources"][source] = item
        internal[source] = data
    return summary, internal


def markdown_report(summary: dict[str, Any]) -> str:
    lines = [
        "# Local assistant log counts",
        "",
        f"- Run time: `{summary['run_at']}`",
        "- Reference time: `{}`".format(summary["reference_at"]),
        "- Command: `python3 -I <script> --days 30 --format md`",
        f"- Period: {summary['period_start']} through {summary['period_end']} (timestamp when present; file modification time otherwise)",
        "- Claude Code includes all nested project JSONL files, including subagent files. Session counts use unique recorded session IDs when present, plus one fallback per file with no ID; if no IDs are present they equal the file count.",
        "- Privacy: this report contains counts, byte statistics, reason categories, and placeholder-only structure descriptions; it contains no transcript content, prompts, commands, URLs, domains, local paths, IDs, or project names.",
        "",
        "## Files and sessions",
        "",
        "| Source | Sessions | JSONL files | Parsed records | Records in period |",
        "| --- | ---: | ---: | ---: | ---: |",
    ]
    for source, data in summary["sources"].items():
        lines.append(f"| {source} | {data['sessions']} | {data['files']} | {data['records']} | {data['records_in_period']} |")
    lines.extend(["", "## Web retrievals", "", "Calls count tool invocations. Result byte sizes use logged result text encoded as UTF-8; rows with no recorded result have no size sample.", ""])
    for source, data in summary["sources"].items():
        lines.extend([f"### {source}", "", "| Retrieval type | Calls | Size samples | Median bytes | Mean bytes | Maximum bytes |", "| --- | ---: | ---: | ---: | ---: | ---: |"])
        for category, metric in data["web_groups"].items():
            size = metric["result_size_bytes"]
            vals = ["—" if size[k] is None else str(size[k]) for k in ("median", "mean", "max")]
            lines.append(f"| {category} | {metric['calls']} | {size['sample_count']} | {vals[0]} | {vals[1]} | {vals[2]} |")
        for category, metric in data["web"].items():
            size = metric["result_size_bytes"]
            median = "—" if size["median"] is None else str(size["median"])
            mean = "—" if size["mean"] is None else str(size["mean"])
            maximum = "—" if size["max"] is None else str(size["max"])
            lines.append(f"| {category} | {metric['calls']} | {size['sample_count']} | {median} | {mean} | {maximum} |")
        lines.append("")
    lines.extend([
        "## Saved output, read batching, and background work",
        "",
        "| Source | Saved as too large | Same-session rereads | Turns with separate consecutive read messages | Background starts | Output polls | Forced stops |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ])
    for source, data in summary["sources"].items():
        lines.append(
            f"| {source} | {data['large_output_saved']} | {data['saved_output_reread_same_session']} | "
            f"{data['mergeable_read_turns']} | {data['background_started']} | "
            f"{data['background_output_polls']} | {data['background_forced_stops']} |"
        )
    lines.append(f"\nClaude Code raw reread events before deduplication: {summary['sources']['Claude Code']['saved_output_reread_events_raw']}.")
    codex_polls = summary["sources"]["Codex"]["codex_background_session_calls"]
    lines.extend([
        "",
        "Codex: 背景セッションへの write_stdin / wait 呼び出しの内訳",
        "",
        "| 空入力の write_stdin | 文字を送った write_stdin | 入力不明の write_stdin | wait | 背景開始セッションに紐付いた呼び出し |",
        "| ---: | ---: | ---: | ---: | ---: |",
        f"| {codex_polls['empty_write_stdin']} | {codex_polls['input_write_stdin']} | {codex_polls['unknown_write_stdin']} | {codex_polls['wait']} | {codex_polls['linked_to_prior_background_session']} |",
    ])
    agy = summary["sources"]["Antigravity (Orca)"]
    lines.extend(["", "## Source read reasons", "", "| Source | Reason categories and counts |", "| --- | --- |"])
    for source, data in summary["sources"].items():
        reason_text = ", ".join(f"{kind}: {count}" for kind, count in data["reasons"].items()) or "none"
        lines.append(f"| {source} | {reason_text} |")
    lines.extend(["", "## Antigravity structure", ""])
    lines.extend([
        f"- Expected placeholder path structure: `{agy['expected_structure']}`",
        f"- Observed placeholder-only record shapes: `{'; '.join(agy['observed_structure'])}`",
        "- Reason counts are categories only and never identify an affected file.",
        "",
        "## Counting rules and limits",
        "",
        "1. Web calls are classified from Claude tool names, Codex `exec` inputs containing `tools.web__run(...)`, and Antigravity `run_command` shell input; shell command tokens identify curl, wget, and `fastsh fetch`. Sizes are UTF-8 bytes from linked logged result text, including Codex custom-tool output. Results may be absent or truncated, so size samples can be fewer than calls; these counts do not measure bytes transferred on the network. Codex web calls are grouped by the top-level keys of every tools.web__run object in one exec: open/find/click/screenshot = page, search_query/image_query = search, both = page+search, neither or unreadable = unknown. Every exec_command and write_stdin inside one exec is counted separately.",
        "2. A saved output is counted when a tool result contains an output-too-large, saved-output, or persisted-output marker. Saved paths are registered at the line and period of the result event itself (standalone result records or results embedded in the call); a read call counts as a reread only if a saved path was registered on an earlier record. Each read call (name, call ID, position in the exec) is counted once; the raw event count before this deduplication is shown separately. Exporters that omit the marker or path can cause undercounts; broad marker wording can cause false positives.",
        "3. A mergeable turn has at least one pair of adjacent assistant messages in one user turn, each with a recognized read call. Read tools include `Read`/`Grep`/`Glob`, Antigravity `read_file`, and Codex shell calls found inside one `exec`; a Codex `exec` is one assistant invocation even if it contains several shell calls. Shell reads are limited to ls/cat/head/tail/sed/grep/rg/find/wc/stat/pwd/file and read-only git status/log/diff/show/rev-parse/branch. The logs do not prove independence, so this remains an opportunity heuristic.",
        "4. Background starts use Claude `run_in_background`, Antigravity `WaitMsBeforeAsync`, or a Codex exec whose result envelope reports a running session (wall_time_seconds followed by session_id instead of exit_code); each new Codex session ID counts once. Codex write_stdin calls are split into empty input, text input, and unknown input (an argument that is not a literal string); write_stdin and wait calls are linked when their literal session_id matches a prior start. Polls use BashOutput/TaskOutput/Monitor, Codex write_stdin and wait, and Antigravity polling tools. Stops use KillShell/TaskStop/kill/terminate-style names. Other exporter-specific names may be missed.",
        "5. Time filtering uses a record timestamp when recognized and otherwise the containing file modification time. Subagent files are included as independent Claude JSONL files. Missing or unreadable sources stay at zero and carry only a reason category.",
        "",
        "## Execution",
        "",
        f"- Command used for the saved report: `python3 -I <script> --days {summary['days']} --format md`",
        f"- Reference time: `{summary['reference_at']}`",
        f"- Execution time: `{summary['run_at']}`",
        f"- Date range: `{summary['period_start']}` to `{summary['period_end']}`",
        "",
    ])
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Count local assistant log activity without printing log content.")
    parser.add_argument("--days", type=int, default=30, help="lookback window in days (default: 30)")
    parser.add_argument("--now", help="reference datetime in ISO-8601 form, for reproducible runs")
    parser.add_argument("--format", choices=("md", "json"), default="md", help="output format")
    parser.add_argument("--output", help="write report to a file instead of stdout")
    args = parser.parse_args()
    if args.days < 1:
        parser.error("--days must be at least 1")
    try:
        reference = parse_datetime(args.now) if args.now else datetime.now().astimezone().astimezone(timezone.utc)
    except ValueError:
        parser.error("--now must be a valid ISO-8601 datetime")
    run_at = datetime.now().astimezone().astimezone(timezone.utc)
    try:
        summary, _internal = build_report(args.days, reference, run_at, discover())
    except Exception:
        # Keep unexpected diagnostics from exposing user paths or log details.
        sys.stderr.write("error: internal_error\n")
        return 1
    rendered = (json.dumps(summary, ensure_ascii=True, indent=2, sort_keys=True) + "\n"
                if args.format == "json" else markdown_report(summary))
    if args.output:
        Path(args.output).write_text(rendered, encoding="utf-8")
    else:
        sys.stdout.write(rendered)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
