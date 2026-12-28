"""Exercise Relay's headless planning adapter using only synthetic CLI streams."""
import io
import json
import threading
import unittest
from unittest.mock import MagicMock, patch

from providers import Decoder, NEON_MODELS, Result, model_command, run_planner, run_reviewer


PLAN = {'tasks': [{'title': 'Kiểm tra', 'instructions': 'Đọc tệp', 'acceptance': 'Đã xác minh'}]}


def terminal(**fields):
    return {'event': 'result', 'result': {'status': 'SUCCESS', **fields}}


def tool(state):
    return {'event': 'step_update', 'step_update': {
        'step_type': 'tool', 'step_index': 0, 'tool_name': 'read_file', 'state': state}}


class TestPlanner(unittest.TestCase):
    def setUp(self):
        self.cancel = threading.Event()
        self.prompt = '/run\nHãy lập kế hoạch cho dự án tiếng Việt.'
        self.events = []
        self.proc = MagicMock(returncode=0)
        self.proc.poll.return_value = 0
        self.proc.stdin = MagicMock()
        self.input_written = threading.Event()
        self.proc.stdin.write.side_effect = lambda _: self.input_written.set()
        self.cli = self.enterContext(patch('providers.find_cli', return_value='agy.exe'))
        self.spawn = self.enterContext(patch('providers.sp.Popen', return_value=self.proc))

    def plan(self, *events, level='high'):
        self.proc.stdout = io.BytesIO(b''.join(json.dumps(row).encode() + b'\n' for row in events))
        self.proc.stderr = io.BytesIO()
        return run_planner(level, self.prompt, 'workspace', self.cancel,
                           lambda kind, value: self.events.append((kind, value)))

    def test_read_only_plan_command_and_input(self):
        self.assertEqual(NEON_MODELS, {'high': 'gemini-4-neon-high', 'medium': 'gemini-4-neon-medium'})
        for level, model in NEON_MODELS.items():
            with self.subTest(level=level):
                self.input_written.clear()
                result = self.plan(terminal(structured_output=PLAN), level=level)
                self.assertEqual(result.state, 'ok')
                self.assertEqual(json.loads(result.message), PLAN)
                self.assertTrue(self.input_written.wait(1))
                args = self.spawn.call_args.args[0]
                self.assertEqual(self.spawn.call_args.kwargs['cwd'], 'workspace')
                self.assertEqual(args[args.index('--mode') + 1], 'plan')
                self.assertEqual(args[args.index('--model') + 1], model)
                self.assertIn('--sandbox', args)
                self.assertIn('--disable-slash-commands', args)
                self.assertNotIn('accept-edits', args)
                settings = json.loads(args[args.index('--settings') + 1])
                self.assertTrue({'write_file(*)', 'command(*)', 'mcp(*)', 'execute_url(*)'}
                                <= set(settings['permissions']['deny']))
                self.assertNotIn(self.prompt, ' '.join(args))
                user = json.loads(self.proc.stdin.write.call_args.args[0])
                self.assertEqual(user['message']['content'], self.prompt)

    def test_schema_bounds_and_required_fields(self):
        self.plan(terminal(response=PLAN))
        args = self.spawn.call_args.args[0]
        schema = json.loads(args[args.index('--json-schema') + 1])
        self.assertEqual(schema['required'], ['tasks'])
        self.assertFalse(schema['additionalProperties'])
        tasks = schema['properties']['tasks']
        self.assertEqual((tasks['type'], tasks['minItems'], tasks['maxItems']), ('array', 1, 12))
        task = tasks['items']
        self.assertFalse(task['additionalProperties'])
        self.assertEqual(set(task['required']), {'title', 'instructions', 'acceptance'})
        self.assertEqual(task['properties'], {name: {'type': 'string'} for name in task['required']})

    def test_structured_output_and_plain_text(self):
        result = self.plan(terminal(response='summary', structured_output=PLAN))
        self.assertEqual(json.loads(result.message), PLAN)
        result = self.plan(terminal(response=PLAN))
        self.assertEqual(json.loads(result.message), PLAN)
        markdown = '  # Bước một\nĐọc nội dung.\n'
        self.assertEqual(self.plan(terminal(response=markdown)), Result('ok', markdown))

    def test_no_executor_after_premature_success(self):
        result = self.plan(tool('RUNNING'), terminal(structured_output=PLAN))
        self.assertEqual(result.state, 'error')
        self.assertIn('công cụ chưa hoàn tất', result.message)
        result = self.plan(tool('RUNNING'), tool('DONE'), terminal(structured_output=PLAN))
        self.assertEqual(result.state, 'ok')
        self.assertEqual([kind for kind, _ in self.events], ['activity', 'activity', 'action'])
        d = Decoder('codex', lambda *_: None)
        d.feed({'type': 'item.started', 'item': {'type': 'command_execution', 'id': 'a'}})
        d.feed({'type': 'item.completed', 'item': {'type': 'agent_message', 'text': 'done'}})
        d.feed({'type': 'turn.completed'})
        self.assertEqual(d.finish(0).state, 'error')

    def test_invalid_level_or_cancel_never_launches_cli(self):
        self.assertEqual(self.plan(level='--model=other').state, 'error')
        self.cancel.set()
        self.assertEqual(self.plan().state, 'cancelled')
        self.cli.assert_not_called()
        self.spawn.assert_not_called()

    def test_quota_and_missing_cli_do_not_try_another_model(self):
        self.proc.returncode = 1
        self.assertEqual(self.plan(terminal(status='ERROR', error='HTTP 429')).state, 'quota')
        self.cli.side_effect = ValueError('CLI unavailable')
        self.assertEqual(self.plan().state, 'error')
        self.spawn.assert_called_once()

    def test_execution_command_is_unchanged(self):
        args, _ = model_command('gemini', 'agy.exe', NEON_MODELS['high'], self.prompt)
        self.assertEqual(args[args.index('--mode') + 1], 'accept-edits')
        self.assertNotIn('--json-schema', args)
        self.assertNotIn('--settings', args)

    def test_read_only_review_returns_markdown_without_plan_schema(self):
        markdown = '## Nhận xét\n\n- Cần kiểm tra lại kết quả của Muse.'
        for level, model in NEON_MODELS.items():
            with self.subTest(level=level):
                self.proc.stdout = io.BytesIO(json.dumps(terminal(response=markdown)).encode())
                self.proc.stderr = io.BytesIO()
                result = run_reviewer(level, self.prompt, 'workspace', self.cancel, lambda *_: None)
                self.assertEqual(result, Result('ok', markdown))
                args = self.spawn.call_args.args[0]
                self.assertEqual(args[args.index('--model') + 1], model)
                self.assertEqual(args[args.index('--mode') + 1], 'plan')
                self.assertIn('--sandbox', args)
                self.assertIn('--disable-slash-commands', args)
                self.assertNotIn('--json-schema', args)
                self.assertNotIn('accept-edits', args)
                settings = json.loads(args[args.index('--settings') + 1])
                self.assertTrue({'write_file(*)', 'command(*)', 'mcp(*)', 'execute_url(*)'}
                                <= set(settings['permissions']['deny']))

    def test_reviewer_rejects_invalid_level_and_cancel_before_launch(self):
        self.assertEqual(run_reviewer('other', 'review', '.', self.cancel, None).state, 'error')
        self.cancel.set()
        self.assertEqual(run_reviewer('high', 'review', '.', self.cancel, None).state, 'cancelled')
        self.spawn.assert_not_called()


if __name__ == '__main__':
    unittest.main()
