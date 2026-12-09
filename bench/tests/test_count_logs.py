import importlib.util
import json
import shutil
import tempfile
import unittest
from datetime import datetime, timezone
from pathlib import Path

SCRIPT = Path(__file__).parents[1] / "count_logs.py"
SPEC = importlib.util.spec_from_file_location("count_logs", SCRIPT)
count_logs = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(count_logs)
shutil.rmtree(Path(__file__).parents[1] / "__pycache__", ignore_errors=True)


class CountLogsTests(unittest.TestCase):
    def process(self, source, records):
        start = datetime(2026, 12, 1, tzinfo=timezone.utc)
        end = datetime(2026, 12, 10, tzinfo=timezone.utc)
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "events.jsonl"
            path.write_text("".join(json.dumps(row) + "\n" for row in records), encoding="utf-8")
            data = count_logs.new_source_data()
            count_logs.process_file(source, path, start, end, data, 0)
            return data

    def test_codex_tool_object_parser(self):
        self.assertEqual(count_logs.object_args('{open:[{ref_id:"x"}]}').keys(), {"open"})
        self.assertEqual(count_logs.object_args('{search_query:[{q:"a"}]}').keys(), {"search_query"})
        args = count_logs.object_args("{chars:'y\\n', unknown:JSON.stringify(x), empty:\"\"}")
        self.assertEqual(args["chars"], "y\n")
        self.assertIs(args["unknown"], count_logs.UNKNOWN)
        self.assertEqual(args["empty"], "")

    def test_web_groups(self):
        cases = [
            ({"open": [{"ref_id": "x"}]}, "ページ取得"),
            ({"search_query": [{"q": "a"}]}, "検索"),
            ({"search_query": [{"q": "a"}], "find": [{"ref_id": "x"}]}, "ページ取得＋検索（併用）"),
            ({"time": "now"}, "区別不能"),
        ]
        for args, expected in cases:
            self.assertEqual(count_logs.web_group("Codex", "codex_web", {"web_keys": list(args)}), expected)

    def test_multiple_exec_commands_and_write_stdin(self):
        timestamp = "2026-12-05T00:00:00Z"
        records = [
            {"timestamp": timestamp, "type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c1", "input": 'tools.exec_command({cmd:"pwd"}); tools.exec_command({cmd:"curl -s https://example.com"})'}},
        ]
        data = self.process("Codex", records)
        self.assertEqual(data["web"]["shell curl"]["calls"], 1)

    def test_saved_reread_order_and_dedup(self):
        ts = "2026-12-05T00:00:00Z"
        before = {"timestamp": ts, "type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Write", "input": {}}]}}
        read = {"timestamp": ts, "type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "r1", "name": "Read", "input": {"file_path": "/tmp/x/persisted-output-1.txt"}}]}}
        result = {"timestamp": ts, "type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "Output too large; saved to /tmp/x/persisted-output-1.txt"}]}}
        self.assertEqual(self.process("Claude Code", [before, read, result])["reread_saved"], 0)
        data = self.process("Claude Code", [before, result, read, read])
        self.assertEqual(data["reread_saved"], 1)
        self.assertEqual(data["reread_saved_raw"], 2)

    def test_saved_result_outside_period(self):
        old = "2026-11-20T00:00:00Z"
        ts = "2026-12-05T00:00:00Z"
        result = {"timestamp": old, "type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "Output too large; saved to /tmp/x/persisted-output-1.txt"}]}}
        read = {"timestamp": ts, "type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "r1", "name": "Read", "input": {"file_path": "/tmp/x/persisted-output-1.txt"}}]}}
        self.assertEqual(self.process("Claude Code", [result, read])["reread_saved"], 0)

    def test_background_session_link(self):
        ts = "2026-12-05T00:00:00Z"
        start = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c1", "input": 'tools.exec_command({cmd:"sleep 5", yield_time_ms:1000})'}}
        output = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": "Process running with session ID 7"}}
        poll = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c2", "input": 'tools.write_stdin({session_id:7, chars:"y\\n"})'}}
        data = self.process("Codex", [start, output, poll])
        self.assertEqual(data["background_started"], 1)
        self.assertEqual(data["codex_poll_input_write_stdin"], 1)
        self.assertEqual(data["codex_poll_empty_write_stdin"], 0)
        self.assertEqual(data["codex_poll_linked_session"], 1)

    def test_background_session_without_yield_time(self):
        ts = "2026-12-05T00:00:00Z"
        start = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c1", "input": 'tools.exec_command({cmd:"sleep 5"})'}}
        output = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": "Process running with session ID 7"}}
        poll = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c2", "input": 'tools.write_stdin({session_id:7, chars:\'\'})'}}
        data = self.process("Codex", [start, output, poll])
        self.assertEqual(data["background_started"], 1)
        self.assertEqual(data["codex_poll_empty_write_stdin"], 1)
        self.assertEqual(data["codex_poll_linked_session"], 1)

    def test_session_word_in_output_is_not_background_start(self):
        ts = "2026-12-05T00:00:00Z"
        start = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c1", "input": 'tools.exec_command({cmd:"cat log"})'}}
        output = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": "cat log: session_id: 12 in displayed text"}}
        data = self.process("Codex", [start, output])
        self.assertEqual(data["background_started"], 0)

    def test_session_json_without_wall_time_is_not_background_start(self):
        ts = "2026-12-05T00:00:00Z"
        start = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c1", "input": 'tools.exec_command({cmd:"cat x"})'}}
        output = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": 'cat x: {"session_id":9}'}}
        data = self.process("Codex", [start, output])
        self.assertEqual(data["background_started"], 0)

    def test_json_background_session_results(self):
        ts = "2026-12-05T00:00:00Z"
        start = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c1", "input": 'tools.exec_command({cmd:"sleep 1"})'}}
        result = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": '{"wall_time_seconds":1.0,"session_id":7,"output":""}'}}
        poll = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c2", "input": 'tools.write_stdin({session_id:7, chars:""})'}}
        data = self.process("Codex", [start, result, poll])
        self.assertEqual(data["background_started"], 1)
        self.assertEqual(data["codex_poll_empty_write_stdin"], 1)
        self.assertEqual(data["codex_poll_linked_session"], 1)

    def test_one_exec_multiple_commands_counts_one_new_session(self):
        ts = "2026-12-05T00:00:00Z"
        start = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c1", "input": 'tools.exec_command({cmd:"pwd"}); tools.exec_command({cmd:"sleep 9"})'}}
        result = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": '{"wall_time_seconds":1.0,"session_id":7}'}}
        data = self.process("Codex", [start, result])
        self.assertEqual(data["background_started"], 1)

        escaped = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": '{\\"wall_time_seconds\\":1.0e+0,\\"session_id\\":8}'}}
        data = self.process("Codex", [start, escaped])
        self.assertEqual(data["background_started"], 1)

        completed = {"timestamp": ts, "type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": '{"wall_time_seconds":1.0,"exit_code":0}'}}
        data = self.process("Codex", [start, completed])
        self.assertEqual(data["background_started"], 0)


if __name__ == "__main__":
    unittest.main()
