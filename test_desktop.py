"""Desktop bridge tests using an isolated database, native dialog stubs and an offline runner."""

import json
from pathlib import Path
import sqlite3
import tempfile
from threading import Event
import unittest
from unittest.mock import Mock, patch

from webview import FileDialog

from desktop import Bridge
from providers import Result
from relay import App


class TestDesktop(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.folder = self.base / 'Dự án thử'
        self.folder.mkdir()
        self.app = App(self.base / 'data', runner=self.run_cli, online=False)
        self.api = Bridge(self.app)
        self.api._window = Mock()
        self.api._window.native.InvokeRequired = False
        self.dialog = self.api._window.create_file_dialog
        self.dialog.return_value = (str(self.folder),)
        self.enterContext(patch('memory._git_status', return_value=''))
        self.enterContext(patch('desktop.gemini_skills.catalog', return_value=[]))
        self.enterContext(patch('desktop.gemini_skills.auto_context', return_value={'active': [], 'text': ''}))

    @staticmethod
    def run_cli(key, model, prompt, folder, cancel, emit):
        emit('text', 'Đang làm')
        return Result('ok', 'Đã hoàn thành')

    def call(self, action, **payload):
        result = self.api.request(action, payload)
        json.dumps(result, allow_nan=False)
        self.assertTrue(result['ok'], result)
        return result['data']

    def rejected(self, action, **payload):
        result = self.api.request(action, payload)
        self.assertFalse(result['ok'], result)
        self.assertTrue(result['error'])

    def wait(self):
        self.app.worker.join(3)
        self.assertFalse(self.app.worker.is_alive())

    def test_stale_requests_do_not_cross_conversations_or_projects(self):
        original = self.call('new_conversation')['conversation']
        self.call('new_conversation')
        stale = dict(conversation=original, path='', approved=True, direct=True, text='Nháp')
        with patch('desktop.muse_mcp.send') as sender:
            for action in ('send', 'retry', 'muse_preview', 'mcp_send', 'muse_save'):
                reply = self.api.request(action, dict(stale, question='A', answer='B', confirmed=True))
                self.assertFalse(reply['ok'], action)
                self.assertIn('hội thoại đã thay đổi', reply['error'])
            sender.assert_not_called()
        self.assertEqual(self.app.history(), [])
        self.call('pick')
        self.rejected('send', text='Nháp', approved=True, conversation='', path='')
        self.assertEqual(self.app.history(), [])

    def test_reopen_restores_explicit_selection_including_default(self):
        self.app.direct.append('', 'user', 'Đầu tiên')
        other = self.call('new_conversation')['conversation']
        self.call('select_conversation', id='')
        self.assertEqual(App(self.app.base, online=False).conversation(), '')
        self.call('select_conversation', id=other)
        self.assertEqual(App(self.app.base, online=False).conversation(), other)

    def test_state_and_project_access(self):
        self.assertEqual([k for k in dir(self.api) if not k.startswith('_')], ['poll', 'request'])
        with patch.object(self.app, 'refresh') as refresh:
            initial = self.call('init')
            self.assertEqual(set(initial), {'path', 'projects', 'messages', 'notes', 'settings',
                                            'models', 'quotas', 'busy', 'theme', 'readOnly', 'leadWorker',
                                            'autoSkills', 'conversation', 'conversations', 'execMode', 'hasGit'})
            self.assertFalse(initial['path'])
            self.rejected('open', path=str(self.folder))
            opened = self.call('pick')
            self.assertEqual(self.dialog.call_args.args[0], FileDialog.FOLDER)
            self.assertEqual(opened['path'], str(self.folder))
            self.assertEqual(self.call('open', path=str(self.folder)), opened)
            refresh.assert_called_once_with()
            self.assertIsNone(self.call('refresh'))
            self.assertEqual(refresh.call_count, 2)
        self.dialog.return_value = None
        self.assertIsNone(self.call('pick'))
        self.assertEqual(self.app.path, str(self.folder))
        self.rejected('unknown')
        self.assertFalse(self.api.request('configure', None)['ok'])

    def test_theme_and_settings(self):
        self.assertEqual(self.call('init')['theme'], 'dark')
        self.assertEqual(self.call('theme', theme='light'), 'light')
        self.rejected('theme', theme='bad')
        self.rejected('configure', theme='dark')
        settings = self.call('configure', first='gemini', fallback=False)
        again = Bridge(App(self.app.base, online=False)).request('init', {})['data']
        self.assertEqual(again['theme'], 'light')
        self.assertEqual(again['settings'], settings)
        self.assertNotIn('theme', settings)

    def test_notes_import_and_export(self):
        self.call('pick')
        self.dialog.return_value = None
        self.assertIsNone(self.call('import'))
        self.rejected('export')
        source = self.base / 'Ghi chú.txt'
        self.dialog.return_value = (str(source),)
        source.write_text('Ghi chú thử', encoding='utf-8-sig')
        text = self.call('import')
        self.assertEqual(self.dialog.call_args.args[0], FileDialog.OPEN)
        self.assertEqual(text, 'Ghi chú thử')
        self.assertEqual(self.app.notes(), '')
        self.assertEqual(self.call('notes', text=text), text)
        source.write_text('X' * 12001, encoding='utf-8')
        self.rejected('import')
        self.rejected('notes', text='X' * 12001)
        source.write_bytes(bytes([255]))
        self.rejected('import')
        self.app.mem.append(self.app.path, 'user', 'Xin chào')
        self.dialog.return_value = None
        self.assertFalse(self.call('export'))
        dest = self.base / 'Chat.md'
        self.dialog.return_value = (str(dest),)
        self.assertTrue(self.call('export'))
        self.assertEqual(self.dialog.call_args.args[0], FileDialog.SAVE)
        self.assertIn(text, dest.read_text(encoding='utf-8'))
        self.assertIn('Xin chào', dest.read_text(encoding='utf-8'))

    def test_send_retry_and_drain(self):
        self.call('pick')
        for bad in (False, None, 1, 'true'):
            self.rejected('send', text='Test', approved=bad)
        self.assertEqual(self.app.history(), [])
        self.assertEqual(self.call('send', text='Test', approved=True)[0]['text'], 'Test')
        self.wait()
        self.assertTrue(self.call('init')['busy'])
        self.rejected('send', text='Test', approved=True)
        self.rejected('pick')
        self.rejected('configure', fallback=False)
        self.rejected('notes', text='test')
        events = self.api.poll()
        self.assertEqual(events[-1], {'kind': 'done', 'data': self.app.history()})
        self.assertNotIn('stream', [event['kind'] for event in events])
        self.assertEqual(self.api.poll(), [])
        self.assertFalse(self.call('init')['busy'])
        self.rejected('retry', confirmed=True)
        self.rejected('retry', approved=True, confirmed=1)
        self.call('retry', approved=True, confirmed=True)
        self.wait()
        self.api.poll()
        self.call('configure', fallback=False)
        self.call('send', text='Manual')
        self.wait()
        self.api.poll()
        self.rejected('retry')

    def test_no_legacy_muse_web_label_in_backend(self):
        for path in Path(__file__).parent.glob('*.py'):
            if not path.name.startswith('test_'):
                with self.subTest(file=path.name):
                    self.assertFalse('muse web' in path.read_text(encoding='utf-8').casefold(), path.name)

    def test_muse_preview_requires_explicit_context(self):
        self.assertEqual(self.call('muse_preview', text=''), '')
        self.assertEqual(self.call('muse_preview', text='Câu hỏi'), 'Câu hỏi')
        self.call('pick')
        self.call('notes', text='Ghi chú riêng. api_key=example01234567')
        self.app.mem.append(self.app.path, 'system', 'Tin cũ nhất')
        for index in range(1, 7):
            self.app.mem.append(self.app.path, 'assistant', f'Tin {index}', 'Gemini')
        with patch('memory._git_status') as git, patch.object(self.app, 'history') as history:
            prompt = self.call('muse_preview', text='Hỏi', notes='true', recent=1)
            self.assertEqual(prompt, 'Hỏi')
            notes = self.call('muse_preview', text='Hỏi', notes=True)
            self.assertIn('Ghi chú riêng', notes)
            self.assertNotIn('example01234567', notes)
            history.assert_not_called()
            git.assert_not_called()
        recent = self.call('muse_preview', text='Hỏi', recent=True)
        self.assertNotIn('Ghi chú riêng', recent)
        self.assertNotIn('Tin cũ nhất', recent)
        self.assertEqual(recent.count('[Gemini]'), 6)
        self.assertLess(recent.index('Tin 1'), recent.index('Tin 6'))
        self.assertTrue(recent.endswith('Hỏi'))

    def test_muse_preview_redacts_before_clipping(self):
        self.call('pick')
        self.call('notes', text='N' * 12000)
        secret = '-----BEGIN PRIVATE KEY-----' + 'S' * 18000 + '-----END PRIVATE KEY-----'
        self.app.mem.append(self.app.path, 'user', secret + 'X' * 20000)
        self.app.mem.append(self.app.path, 'assistant', self.folder.as_posix(), 'Claude')
        preview = self.call('muse_preview', text=self.app.path + ' token=example01234567',
                            notes=True, recent=True)
        self.assertLess(len(preview), 12000)
        self.assertIn('đã rút gọn', preview)
        self.assertIn('[đã ẩn]', preview)
        for value in ('SSSSS', 'example01234567', self.folder.name):
            self.assertNotIn(value, preview)

    def test_muse_save(self):
        self.rejected('muse_save', path='', question='Q', answer='A')
        path = self.call('pick')['path']
        self.rejected('muse_save', path=path + '2', question='Q', answer='A')
        for question, answer in [(' ', 'A'), ('Q', ''), ('q' * 50001, 'A'), ('Q', 'a' * 100001)]:
            self.rejected('muse_save', path=path, question=question, answer=answer)
        with patch.object(self.api, '_waiting', True):
            self.rejected('muse_save', path=path, question='Q', answer='A')
        with self.assertRaises(sqlite3.IntegrityError):
            self.app.mem.append_exchange(path, 'Không lưu riêng câu này', None, 'Muse')
        self.assertEqual(self.app.history(), [])
        rows = self.call('muse_save', path=path, question='Hỏi', answer='Trả lời')
        self.assertEqual([(r['role'], r['text'], r['provider']) for r in rows],
                         [('user', 'Hỏi', ''), ('assistant', 'Trả lời', 'Muse')])
        self.assertEqual(rows, self.app.history())
        self.assertFalse(self.app.busy())

    def test_manual_muse_browser_is_unavailable(self):
        with patch('desktop.os.startfile', create=True) as startfile:
            self.rejected('muse_browser')
            startfile.assert_not_called()

        import ui
        with (patch.object(ui, '_size', return_value=(1080, 720)),
              patch.object(ui, 'document', return_value='<html></html>'),
              patch.object(ui, 'webview') as webview):
            ui.run(self.app, hidden=True)
            webview.create_window.assert_called_once()
            exposed = webview.create_window.return_value.expose.call_args.args
            self.assertEqual({fn.__name__ for fn in exposed}, {'set_chrome', 'shutdown'})

    def test_stop(self):
        started = Event()

        def run(key, model, prompt, folder, cancel, emit):
            started.set()
            cancel.wait(2)
            return Result('cancelled')

        self.app.runner = run
        self.call('pick')
        self.call('send', text='Dừng thử', approved=True)
        self.assertTrue(started.wait(2))
        self.assertIsNone(self.call('stop'))
        self.wait()
        self.assertIn('Đã dừng', self.api.poll()[-1]['data'][-1]['text'])

    def test_poll_and_copy(self):
        self.call('pick')
        for event in [('stream', {'text': 'x'}), ('history', None), ('status', 'Bắt đầu'),
                      ('stream', {'text': 'a'}), ('quota', None), ('stream', {'text': 'ab'})]:
            self.app.events.put(event)
        with self.api._lock:
            self.assertEqual(self.api.poll(), [])
        self.assertEqual(self.api.poll(), [
            {'kind': 'history', 'data': []}, {'kind': 'status', 'data': 'Bắt đầu'},
            {'kind': 'quota', 'data': {'quotas': self.app.quotas(), 'models': self.app.models()}},
            {'kind': 'stream', 'data': {'text': 'ab'}},
        ])
        with patch('desktop._copy', return_value=True) as copy:
            self.assertTrue(self.call('copy', text='Relay'))
            copy.assert_called_once_with('Relay')

    def test_auto_skills_always_on_and_match_preview(self):
        self.assertTrue(self.call('init')['autoSkills'])
        self.rejected('auto_skills', enabled='yes')
        self.assertTrue(self.call('auto_skills', enabled=False))
        reopened = Bridge(App(self.app.base, online=False)).request('init', {})['data']
        self.assertTrue(reopened['autoSkills'])
        self.assertTrue(self.call('auto_skills', enabled=True))
        with patch('desktop.gemini_skills.match', return_value=[{'id': 'demo', 'name': 'demo', 'score': 10, 'reason': 'Khớp ngữ cảnh kích hoạt', 'description': 'Desc'}]) as m:
            matched = self.call('match_skills', query='demo query')
            self.assertEqual(matched[0]['id'], 'demo')
            m.assert_called_once_with('', 'demo query')

    def test_conversations_exec_mode_and_mentions(self):
        # New conversation in direct chat, switch, and delete.
        s1 = self.call('new_conversation')
        cid1 = s1['conversation']
        self.assertTrue(cid1)
        self.assertEqual(s1['messages'], [])
        self.call('send', text='Tin ở hội thoại 1', approved=True)
        self.wait()
        self.api.poll()
        s2 = self.call('new_conversation')
        cid2 = s2['conversation']
        self.assertNotEqual(cid1, cid2)
        self.assertEqual(s2['messages'], [])
        back = self.call('select_conversation', id=cid1)
        self.assertEqual(back['messages'][0]['text'], 'Tin ở hội thoại 1')
        self.rejected('select_conversation', id='nonexistent')
        after_del = self.call('delete_conversation', id=cid1)
        self.assertEqual(after_del['conversation'], cid2)
        # Execution modes & mentions in a non-git project folder.
        self.call('pick')
        (self.folder / 'app.py').write_text('print(1)', encoding='utf-8')
        ro = self.call('exec_mode', mode='readonly')
        self.assertEqual(ro, {'execMode': 'readonly', 'readOnly': True})
        self.rejected('exec_mode', mode='worktree')
        self.rejected('exec_mode', mode='invalid')
        loc = self.call('exec_mode', mode='local')
        self.assertEqual(loc, {'execMode': 'local', 'readOnly': False})
        mentions = self.call('mentions', query='app')
        self.assertTrue(any(m['value'] == 'app.py' and m['kind'] == 'file' for m in mentions))
