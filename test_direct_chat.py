"""End-to-end direct conversations with offline runners and fresh on-disk storage."""
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event
import sqlite3
import unittest
from unittest.mock import patch

from desktop import Bridge
from providers import Result
from relay import App


class DirectChatTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(TemporaryDirectory()))
        self.data = root / 'RelayAI'
        self.project = root / 'Dự án riêng'
        self.project.mkdir()
        self.calls = []
        self.app = App(self.data, self.run_cli, online=False)
        self.api = Bridge(self.app)
        self.git = self.enterContext(patch('memory._git_status', return_value='project-only diff'))
        self.snapshot = self.enterContext(patch('project_state._git_snapshot', return_value=('a', 'b')))
        self.dialog = self.enterContext(patch.object(self.api, '_dialog', return_value=str(self.project)))

    def run_cli(self, key, model, prompt, folder, cancel, emit):
        self.calls.append((key, folder, prompt))
        emit('text', 'Đang trả lời ' + key)
        return Result('ok', 'Câu trả lời ' + key)

    def call(self, action, **payload):
        result = self.api.request(action, payload)
        self.assertTrue(result['ok'], result)
        return result['data']

    def reject(self, action, **payload):
        result = self.api.request(action, payload)
        self.assertFalse(result['ok'], (action, result))
        self.assertTrue(result['error'])

    def finish(self):
        self.app.worker.join(5)
        self.assertFalse(self.app.worker.is_alive())
        events = self.api.poll()
        self.assertFalse([ev for ev in events if ev['kind'] == 'error'], events)
        self.assertEqual(events[-1], {'kind': 'done', 'data': self.app.history()})

    def send(self, question):
        self.call('send', text=question, approved=True)
        self.finish()

    def test_start_send_and_restart_without_folder(self):
        initial = self.call('init')
        self.assertEqual((initial['path'], initial['messages'], initial['projects']), ('', [], []))
        self.reject('send', text='No consent')
        self.send('Trò chuyện ngay')
        self.assertEqual(self.calls[0][:2], ('gemini', ''))
        self.assertEqual([m['text'] for m in self.app.history()], ['Trò chuyện ngay', 'Câu trả lời gemini'])
        reopened = App(self.data, self.run_cli, online=False)
        self.assertEqual(reopened.history(), self.app.history())
        self.assertEqual(reopened.projects(), [])
        for filename, count in [('direct_chat.sqlite3', 2), ('history.sqlite3', 0)]:
            with closing(sqlite3.connect(self.data / filename)) as db:
                self.assertEqual(db.execute('SELECT COUNT(*) FROM messages').fetchone()[0], count)
        self.dialog.assert_not_called()
        self.git.assert_not_called()
        self.snapshot.assert_not_called()

    def test_all_three_clis_can_reply_without_project(self):
        for key in ('codex', 'gemini', 'claude'):
            self.call('configure', first=key, fallback=False)
            self.call('send', text='Câu hỏi ' + key)
            self.finish()
            self.assertEqual(self.calls[-1][:2], (key, ''))
        self.assertIn('Câu trả lời gemini', self.calls[-1][2])
        self.assertIn('Câu hỏi codex', self.calls[-1][2])
        self.assertNotIn('Trạng thái Git', self.calls[-1][2])
        self.assertEqual(len(self.app.history()), 6)

    def test_fallback_carries_history_partial_answer_and_latest_question(self):
        self.send('Tôi muốn học tiếng Anh')
        self.calls.clear()
        def limited(key, model, prompt, folder, cancel, emit):
            self.calls.append((key, folder, prompt))
            if key == 'claude':
                return Result('ok', 'Trả lời tiếp')
            emit('text', 'Một phần từ ' + key)
            return Result('quota')
        self.app.runner = limited
        with (patch.object(self.app.project_state, 'checkpoint') as save,
              patch.object(self.app.project_state, 'context') as context):
            self.send('Cho ba ví dụ đơn giản')
            save.assert_not_called()
            context.assert_not_called()
        self.assertEqual([r[:2] for r in self.calls], [('gemini',''),('codex',''),('claude','')])
        text = self.calls[-1][2]
        for fragment in ('Tôi muốn học tiếng Anh', 'Câu trả lời gemini', 'Một phần từ gemini',
                         'Một phần từ codex', 'tiếp quản', 'Cho ba ví dụ đơn giản'):
            self.assertIn(fragment, text)
        self.assertEqual(self.app.history()[-1]['provider'], 'Claude')
        self.assertEqual(len([m for m in self.app.history() if m['role'] == 'user']), 2)
        self.git.assert_not_called()
        self.snapshot.assert_not_called()

    def test_roundtrip_no_context_leak_and_deleted_project_does_not_become_direct(self):
        self.send('Tin trực tiếp bí mật')
        direct = self.app.history()
        self.assertFalse(self.call('pick')['messages'])
        self.call('notes', text='Ghi chú riêng của thư mục')
        self.send('Yêu cầu của dự án')
        self.assertNotIn('Tin trực tiếp bí mật', self.calls[-1][2])
        self.assertIn('project-only diff', self.calls[-1][2])
        self.assertEqual(self.calls[-1][1], str(self.project))
        project_rows = self.app.history()
        self.assertEqual(self.call('direct')['messages'], direct)
        self.assertEqual(self.app.notes(), '')
        self.send('Tiếp tục nào')
        for text in ('Ghi chú riêng của thư mục', 'Yêu cầu của dự án', 'project-only diff', str(self.project)):
            self.assertNotIn(text, self.calls[-1][2])
        self.assertEqual(self.call('open', path=str(self.project))['messages'], project_rows)
        self.project.rmdir()
        self.reject('send', approved=True, text='Không được chuyển nhầm')
        self.assertEqual(len(self.call('direct')['messages']), 4)
        self.assertEqual(self.app.projects(), [str(self.project)])

    def test_guard_all_project_actions(self):
        for name in ('notes','import','project_state','save_state','export_state','muse_code',
                     'plan','review','task','task_preview','task_web','task_code','task_export',
                     'skills','skill_text'):
            self.reject(name)
        self.assertEqual(self.call('board'), {'board':None, 'hasCLI':False})
        self.reject('mcp_send', text='Hi', path='', approved=True, job={'id': 'old','index': 0})
        self.dialog.assert_not_called()
        self.assertFalse(self.app.history())
        self.assertFalse(self.app.busy())

    def test_direct_muse_opt_in_save_recent_and_stale_draft(self):
        with patch('desktop.muse_mcp.send', return_value='Phản hồi từ Muse') as send:
            self.reject('mcp_send', path='', approved=False, text='Hỏi Muse')
            send.assert_not_called()
            result = self.call('mcp_send', path='', approved=True, text='Hỏi Muse', job=None)
            self.assertEqual(result['answer'], 'Phản hồi từ Muse')
            self.assertEqual(send.call_args.args[0], 'Hỏi Muse')
        self.assertFalse(self.app.history())
        data = dict(path='', direct=True, question='Hỏi Muse', answer=result['answer'])
        self.assertEqual(self.call('muse_save', **data)[-1]['provider'], 'Muse')
        self.assertNotIn(result['answer'], self.call('muse_preview', text='Hi'))
        self.assertIn(result['answer'], self.call('muse_preview', text='Hi', recent=True))
        self.send('Hỏi thêm')
        self.assertIn(result['answer'], self.calls[-1][2])
        self.dialog.assert_not_called()
        self.call('pick')
        self.reject('muse_save', **data)
        self.assertEqual(self.app.history(), [])
        self.assertNotIn(result['answer'], self.call('muse_preview', text='Hi', recent=True))

    def test_direct_retry_and_export(self):
        self.send('Đề bài ban đầu')
        self.reject('retry', approved=True)
        self.call('retry', confirmed=True, approved=True)
        self.finish()
        self.assertTrue(self.calls[-1][2].endswith('Đề bài ban đầu'))
        self.assertEqual(sum(m['role'] == 'user' for m in self.app.history()), 1)
        target = self.data.parent / 'Chat.md'
        self.dialog.return_value = str(target)
        self.assertTrue(self.call('export'))
        text = target.read_text(encoding='utf-8')
        self.assertIn('Chat trực tiếp', text)
        self.assertIn('Đề bài ban đầu', text)
        self.assertNotIn('Ghi chú dự án', text)
        self.assertNotIn(str(Path.cwd()), text)

    def test_no_switch_while_running_and_cancel(self):
        started = Event()
        def slow(key, model, prompt, folder, cancel, emit):
            started.set()
            cancel.wait(3)
            return Result('cancelled')
        self.app.runner = slow
        self.call('send', approved=True, text='Chờ')
        self.assertTrue(started.wait(2))
        self.reject('direct')
        self.reject('pick')
        self.reject('configure', first='claude')
        self.call('stop')
        self.finish()
        self.assertEqual(self.app.history()[-1]['text'], 'Đã dừng trả lời.')
        self.assertFalse(self.app.path)

    def test_no_billing_without_direct_consent(self):
        self.app.runner = lambda *args: Result('quota')
        with patch.object(self.app.spark, 'run') as run:
            self.send('Câu hỏi tiếp theo')
            run.assert_not_called()
        self.assertIn('Thử lại', self.app.history()[-1]['text'])

    def test_direct_prompt_is_bounded_and_redacted(self):
        self.app.direct.append('', 'user', 'API_KEY=privateExampleValue')
        for i in range(10):
            self.app.direct.append('', 'assistant', str(i) * 15000)
        self.app.direct.append('', 'user', 'Câu cuối cùng')
        prompt = self.app.direct.prompt('', handoff=True, checkpoint='PROJECT_CONTEXT_SHOULD_BE_IGNORED')
        self.assertLessEqual(len(prompt), 60000)
        self.assertNotIn('privateExampleValue', prompt)
        self.assertNotIn('PROJECT_CONTEXT_SHOULD_BE_IGNORED', prompt)
        self.assertTrue(prompt.endswith('Câu cuối cùng'))

