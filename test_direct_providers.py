"""Offline no-project adapter tests. All provider and authentication processes are stubs."""
import io
import json
from pathlib import Path
import threading
import unittest
from unittest.mock import MagicMock, patch

from providers import DEFAULTS, Result, run_model


class DirectProviders(unittest.TestCase):
    def setUp(self):
        self.cancel = threading.Event()
        self.resolve = self.enterContext(patch('providers.find_cli', side_effect=lambda key: key + '.exe'))
        self.login = self.enterContext(patch('providers.sp.run'))
        self.login.return_value.returncode = 0
        self.login.return_value.stdout = 'Logged in using ChatGPT'
        self.login.return_value.stderr = ''
        self.spawn = self.enterContext(patch('providers.sp.Popen', side_effect=self.process))
        self.project = str(Path.cwd())
        self.enterContext(patch('providers.environment', return_value={
            'PWD': self.project, 'OLDPWD': self.project, 'INIT_CWD': self.project,
            'PATH': self.project, 'GIT_DIR': self.project, 'VSCODE_CWD': self.project,
            'RELAY_PROJECT': self.project, 'MCP_CONFIG': self.project,
        }))
        self.folders = []
        self.events = []
        self.prompt = '/test\nKiểm tra trò chuyện không có dự án.'
        self.extra = []
        self.written = threading.Event()

    def process(self, args, *, cwd, env, **kwargs):
        folder = Path(cwd)
        if str(folder) != self.project:
            self.assertTrue(folder.is_absolute())
            self.assertNotIn(folder, (Path.cwd(), Path.home()))
            self.assertNotIn(Path.cwd(), folder.parents)
            self.assertEqual(list(folder.iterdir()), [])
            self.assertNotIn(self.project, str(env))
            self.assertNotIn(self.project, str(args))
            self.assertNotIn(self.prompt, str(args))
            (folder / 'temporary.txt').write_text('Expect cleanup', encoding='utf-8')
        self.folders.append(folder)
        if args[0] == 'codex.exe':
            events = [{'type': 'item.completed', 'item': {'type': 'agent_message', 'text': 'OK'}},
                      {'type': 'turn.completed'}]
        else:
            events = [{'event': 'result', 'result': {'status': 'SUCCESS', 'response': 'OK'}}]
        proc = MagicMock(returncode=0)
        proc.poll.return_value = 0
        proc.stdout = io.BytesIO(b''.join(json.dumps(row).encode() + b'\n' for row in self.extra + events))
        proc.stderr = io.BytesIO()
        self.written.clear()
        proc.stdin.write.side_effect = lambda _: self.written.set()
        self.proc = proc
        return proc

    def submit(self, key, folder=''):
        return run_model(key, DEFAULTS[key], self.prompt, folder, self.cancel,
                         lambda *event: self.events.append(event))

    def test_codex_text_only(self):
        self.assertEqual(self.submit('codex'), Result('ok', 'OK'))
        args = self.spawn.call_args.args[0]
        self.assertEqual(args[args.index('--sandbox') + 1], 'read-only')
        self.assertEqual(args[args.index('--web-search') + 1], 'disabled')
        self.assertTrue({'--ignore-user-config', '--ignore-rules', '--no-read-memories',
                         '--no-subagents', '--ephemeral', 'mcp_servers={}', 'approval_policy="never"',
                         '--skip-git-repo-check'} <= set(args))
        self.assertEqual(args[args.index('--enable') + 1], 'skip_host_skill_discovery')
        disabled = {args[i + 1] for i, flag in enumerate(args) if flag == '--disable'}
        self.assertTrue({'shell_tool', 'shell_snapshot', 'unified_exec', 'incremental_exec_tools',
                         'hooks', 'apps', 'plugins', 'computer_use', 'image_generation', 'view_image',
                         'code_mode', 'skill_mcp_dependency_install', 'multi_agent_v2'} <= disabled)
        self.assertNotIn('workspace-write', args)
        self.assertEqual(self.login.call_args.args[0], ['codex.exe', 'login', 'status'])
        self.assertEqual(Path(self.login.call_args.kwargs['cwd']), self.folders[0])
        self.assertNotIn(self.project, str(self.login.call_args.kwargs['env']))
        self.assertTrue(self.written.wait(1))
        self.assertEqual(self.proc.stdin.write.call_args.args[0].decode(), self.prompt)
        self.assertFalse(self.folders[0].exists())

    def test_agy_restricts_plan_for_both_models_and_cleans_each_folder(self):
        for key in ('gemini', 'claude'):
            self.assertEqual(self.submit(key), Result('ok', 'OK'))
            args = self.spawn.call_args.args[0]
            self.assertTrue({'--sandbox', '--disable-slash-commands', '--no-server'} <= set(args))
            self.assertTrue({'--add-dir', '--continue', '--project', '--resume', 'accept-edits'}.isdisjoint(args))
            self.assertEqual(args[args.index('--mode') + 1], 'plan')
            self.assertEqual(args[args.index('--model') + 1], DEFAULTS[key])
            settings = json.loads(args[args.index('--settings') + 1])
            self.assertTrue({'read_file(*)', 'write_file(*)', 'command(*)', 'mcp(*)',
                             'execute_url(*)', 'read_url(*)'} <= set(settings['permissions']['deny']))
            self.assertTrue(self.written.wait(1))
            body = json.loads(self.proc.stdin.write.call_args.args[0])
            self.assertEqual(body['message']['content'], self.prompt)
            self.assertFalse(self.folders[-1].exists())
        self.assertNotEqual(*self.folders)
        self.login.assert_not_called()

    def test_unexpected_tool_events_abort_without_returning_tool_data(self):
        for key, event in [
            ('codex', {'type': 'item.started', 'item': {'type': 'command_execution'}}),
            ('codex', {'type': 'item.started', 'item': {'type': 'tool_call', 'tool': 'exec'}}),
            ('codex', {'type': 'item.completed', 'item': {'type': 'mcp_tool_call'}}),
            ('gemini', {'event': 'step_update', 'step_update': {'step_type': 'tool', 'state': 'RUNNING'}}),
            ('claude', {'event': 'step_update', 'step_update': {'step_type': 'tool', 'state': 'DONE'}}),
        ]:
            with self.subTest(key=key, event=event):
                self.extra = [event]
                result = self.submit(key)
                self.assertEqual(result.state, 'error')
                self.assertIn('công cụ', result.message)
                self.assertEqual(self.events, [])
                self.assertFalse(self.folders[-1].exists())
                self.proc.wait.assert_called_once()

    def test_codex_warning_items_are_not_treated_as_tools(self):
        self.extra = [
            {'type': 'item.completed', 'item': {'id': 'item_0', 'type': 'error', 'severity': 'warning',
             'message': 'Under-development features enabled: skip_host_skill_discovery'}},
            {'type': 'item.completed', 'item': {'id': 'item_1', 'type': 'error', 'severity': 'warning',
             'message': 'Code Mode is unavailable because code-mode host is disabled.'}},
        ]
        self.assertEqual(self.submit('codex'), Result('ok', 'OK'))

    def test_cleanup_after_login_refusal_process_error_or_cancel(self):
        self.login.return_value.returncode = 1
        self.assertEqual(self.submit('codex').state, 'error')
        self.assertFalse(Path(self.login.call_args.kwargs['cwd']).exists())
        self.spawn.assert_not_called()
        self.spawn.side_effect = OSError('mock spawn failure')
        with self.assertRaises(OSError):
            self.submit('claude')
        self.assertFalse(Path(self.spawn.call_args.kwargs['cwd']).exists())
        self.cancel.set()
        self.resolve.reset_mock()
        self.assertEqual(self.submit('gemini').state, 'cancelled')
        self.resolve.assert_not_called()

    def test_regular_project_keeps_existing_permissions(self):
        for key in ('codex', 'gemini', 'claude'):
            self.assertEqual(self.submit(key, self.project), Result('ok', 'OK'))
            args = self.spawn.call_args.args[0]
            self.assertEqual(self.spawn.call_args.kwargs['cwd'], self.project)
            self.assertIn('workspace-write' if key == 'codex' else 'accept-edits', args)
            self.assertTrue({'--no-server', '--settings', '--disable', '--no-subagents'}.isdisjoint(args))

    def test_project_read_only_mode_restricts_codex_and_agy(self):
        for key in ('codex', 'gemini', 'claude'):
            res = run_model(key, DEFAULTS[key], self.prompt, self.project, self.cancel,
                            lambda *event: self.events.append(event), read_only=True)
            self.assertEqual(res, Result('ok', 'OK'))
            args = self.spawn.call_args.args[0]
            self.assertEqual(self.spawn.call_args.kwargs['cwd'], self.project)
            if key == 'codex':
                self.assertEqual(args[args.index('--sandbox') + 1], 'read-only')
                self.assertNotIn('workspace-write', args)
            else:
                self.assertEqual(args[args.index('--mode') + 1], 'plan')
                settings = json.loads(args[args.index('--settings') + 1])
                self.assertIn('write_file(*)', settings['permissions']['deny'])
                self.assertNotIn('read_file(*)', settings['permissions']['deny'])


if __name__ == '__main__':
    unittest.main()
