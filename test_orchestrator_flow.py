"""Exercise planning and manual review end to end without providers or a desktop."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event
import unittest
from unittest.mock import Mock, patch

from desktop import Bridge
from providers import Decoder, Result
from relay import App


GOAL = 'Cải thiện màn hình trò chuyện'
PLAN = json.dumps({'tasks': [
    dict(title='Thiết kế', instructions='Chỉnh phần nhập', acceptance='Hiển thị đủ nút gửi'),
    dict(title='Kiểm thử', instructions='Chạy bộ kiểm thử', acceptance='Báo cáo kết quả'),
]}, ensure_ascii=False)


class TestOrchestratorFlow(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.enterContext(patch('gemini_skills.Path.home', return_value=self.root / 'home'))
        self.project = self.root / 'Dự án mẫu'
        self.project.mkdir()
        self.spark = self.enterContext(patch('relay.Spark', autospec=True)).return_value
        self.spark.status.return_value = dict(enabled=True, hasKey=True, limitCents=100)
        self.runner = Mock(side_effect=AssertionError('Unexpected execution'))
        self.connect = self.enterContext(patch('socket.socket.connect', side_effect=AssertionError('Offline')))
        self.browser = self.enterContext(patch('desktop.os.startfile', create=True))
        self.cli = self.enterContext(patch('desktop._muse_cli', return_value=None))
        self.skills = self.enterContext(patch('desktop.gemini_skills.instructions', return_value=''))
        self.enterContext(patch('desktop.environment', return_value={}))
        self.spawn = self.enterContext(patch('desktop.subprocess.Popen'))
        self.enterContext(patch('memory._git_status', return_value=''))
        self.enterContext(patch('project_state._git_snapshot', return_value=('', '')))
        self.app = App(self.root / 'store', runner=self.runner, online=False)
        self.app.open(self.project)
        self.app.planner = Mock(return_value=Result('ok', PLAN))
        self.app.reviewer = Mock(return_value=Result('ok', 'Bổ sung kiểm thử bàn phím.'))
        self.bridge = Bridge(self.app)
        self.dialog = self.enterContext(patch.object(self.bridge, '_dialog', return_value=None))

    def tearDown(self):
        if self.app.busy():
            self.app.stop()
            self.app.worker.join(3)
        self.spark.run.assert_not_called()
        self.runner.assert_not_called()
        self.connect.assert_not_called()
        self.browser.assert_not_called()

    def call(self, action, **payload):
        reply = self.bridge.request(action, payload)
        self.assertTrue(reply['ok'], reply.get('error'))
        return reply['data']

    def reject(self, action, **payload):
        reply = self.bridge.request(action, payload)
        self.assertFalse(reply['ok'], reply)
        self.assertTrue(reply['error'])

    def finish(self, expected):
        self.app.worker.join(4)
        self.assertFalse(self.app.worker.is_alive())
        self.assertFalse(self.app.busy())
        events = self.bridge.poll()
        outcomes = [event for event in events if event['kind'] in ('plan_ready', 'plan_error', 'done')]
        self.assertEqual([event['kind'] for event in outcomes], [expected, 'done'], events)
        self.assertEqual(outcomes[-1]['data'], self.app.history())
        return outcomes[0]['data']

    def create(self, level='high', replace_id=None):
        self.call('plan', goal=GOAL, level=level, replaceId=replace_id)
        board = self.finish('plan_ready')['board']
        self.assertEqual(board, self.app.board.get(self.app.path))
        return board

    def task(self, board, operation, index=0, **fields):
        return self.call('task', id=board['id'], index=index, operation=operation, fields=fields)

    def test_plan_uses_only_requested_planner_preserving_chat(self):
        self.app.mem.append(self.app.path, 'user', 'Tin nhắn cũ')
        original = self.app.history()
        self.assertIsNone(self.call('board')['board'])
        first = self.create()
        self.assertEqual(first['goal'], GOAL)
        self.assertEqual(first['level'], 'high')
        self.assertEqual([t['status'] for t in first['tasks']], ['pending', 'pending'])
        self.assertEqual(self.call('board')['board'], first)
        self.assertFalse(self.call('board')['hasCLI'])
        self.app.planner.assert_called_once()
        level, prompt, folder, _, _ = self.app.planner.call_args.args
        self.assertEqual(level, 'high')
        self.assertIn(GOAL, prompt)
        self.assertEqual(Path(folder), self.project)
        self.reject('plan', goal=GOAL, level='medium', replaceId=None)
        self.reject('plan', goal=GOAL, level='medium', replaceId='old-id')
        self.app.planner.assert_called_once()
        second = self.create('medium', first['id'])
        self.assertNotEqual(first['id'], second['id'])
        self.assertEqual(second['level'], 'medium')
        self.assertEqual(self.app.history(), original)
        self.spawn.assert_not_called()
        self.assertFalse(list(self.project.iterdir()))

    def test_failed_or_malformed_replacement_keeps_saved_plan(self):
        previous = self.create()
        for outcome in (Result('quota', 'HTTP 429'), Result('error', 'CLI offline'),
                        Result('ok', '{"tasks": []}')):
            with self.subTest(outcome=outcome):
                self.app.planner.return_value = outcome
                self.call('plan', goal='Thay kế hoạch', level='medium', replaceId=previous['id'])
                error = self.finish('plan_error')
                self.assertIsInstance(error, str)
                self.assertTrue(error.strip())
                self.assertEqual(self.call('board')['board'], previous)
                self.assertFalse(self.app.history())
        self.assertEqual(self.app.planner.call_count, 4)
        self.spawn.assert_not_called()

    def test_stop_and_busy_guards_during_replacement(self):
        previous = self.create()
        started = Event()

        def wait_for_stop(level, prompt, folder, cancel, emit):
            started.set()
            cancel.wait(3)
            return Result('cancelled')

        self.app.planner.side_effect = wait_for_stop
        data = dict(goal=GOAL, level='high', replaceId=previous['id'])
        self.call('plan', **data)
        self.assertTrue(started.wait(2))
        self.reject('plan', **data)
        self.reject('send', text='Tin mới', approved=True)
        self.reject('task_web', id=previous['id'], index=0)
        self.reject('task', id=previous['id'], index=0, operation='edit', fields={'title':'B'})
        self.call('stop')
        self.assertTrue(self.finish('plan_error'))
        self.assertEqual(self.call('board')['board'], previous)
        self.assertEqual(self.app.history(), [])

    def test_web_assignment_and_manual_review(self):
        self.app.save_notes('Ghi chú không liên quan')
        self.app.mem.append(self.app.path, 'user', 'Lịch sử không liên quan')
        board = self.create()
        self.reject('task', id=board['id'], index=0, operation='dispatch', fields={'channel':'web'})
        self.reject('task_web', id=board['id'], index=1)
        self.reject('task_web', id='stale', index=0)
        instructions = 'Sửa khung ' + self.app.path + ' token=privateExampleValue'
        board = self.task(board, 'edit', instructions=instructions)
        work = self.call('task_web', id=board['id'], index=0)
        sent = work['board']['tasks'][0]
        self.assertEqual((sent['status'], sent['channel']), ('sent', 'web'))
        self.assertIn('Sửa khung', work['text'])
        self.assertIn(sent['acceptance'], work['text'])
        for forbidden in (self.app.path, 'privateExampleValue', 'không liên quan', 'Chạy bộ kiểm thử'):
            self.assertNotIn(forbidden, work['text'])
        review = self.task(board, 'result', result='Thay đổi lần đầu')
        self.assertEqual(review['tasks'][0]['status'], 'review')
        redo = self.task(board, 'rework')
        self.assertEqual(redo['tasks'][0]['status'], 'pending')
        self.call('task_web', id=board['id'], index=0)
        self.task(board, 'result', result='Đã căn lại nút')
        self.assertEqual(self.task(board, 'approve')['tasks'][0]['status'], 'done')
        self.assertEqual(self.task(board, 'reopen')['tasks'][0]['status'], 'pending')
        self.call('task_web', id=board['id'], index=0)
        self.task(board, 'result', result='Đã nghiệm thu. password="privateValue"')
        self.task(board, 'approve')
        second = self.call('task_web', id=board['id'], index=1)
        self.assertIn('Đã nghiệm thu', second['text'])
        self.assertNotIn('privateValue', second['text'])
        self.assertIn('Chạy bộ kiểm thử', second['text'])
        self.assertEqual(self.call('board')['board'], second['board'])
        self.app.planner.assert_called_once()
        self.dialog.assert_not_called()
        self.spawn.assert_not_called()
        self.assertFalse(list(self.project.iterdir()))

    def test_review_uses_plan_level_and_rework_carries_feedback(self):
        board = self.create('medium')
        task = board['tasks'][0]
        args = dict(id=board['id'], index=0)
        self.reject('review', **args)
        self.call('task_web', **args)
        self.reject('review', **args)
        self.app.reviewer.assert_not_called()
        self.task(board, 'result', result='Đã chỉnh ô nhập. token=exampleSecret12345')
        self.reject('task', **args, operation='feedback', fields={'feedback':'Giả lập duyệt'})
        self.app.reviewer.return_value = Result('ok', 'Bổ sung kiểm thử bàn phím. token=feedbackSecret123')
        self.call('review', **args, level='high')
        reviewed = self.finish('plan_ready')['board']
        self.app.reviewer.assert_called_once()
        level, prompt, folder, _, _ = self.app.reviewer.call_args.args
        self.assertEqual(level, 'medium')
        self.assertEqual(Path(folder), self.project)
        for fragment in (GOAL, task['instructions'], task['acceptance'], 'Đã chỉnh ô nhập.'):
            self.assertIn(fragment, prompt)
        self.assertNotIn('exampleSecret12345', prompt)
        self.assertEqual(reviewed, self.call('board')['board'])
        self.assertEqual(reviewed['tasks'][0]['status'], 'review')
        self.assertIn('Bổ sung kiểm thử bàn phím.', reviewed['tasks'][0]['feedback'])
        self.assertNotIn('feedbackSecret123', reviewed['tasks'][0]['feedback'])
        self.reject('task_preview', id=board['id'], index=1)
        self.task(board, 'rework')
        preview = self.call('task_preview', **args)
        self.assertIn('Đã chỉnh ô nhập.', preview)
        self.assertIn('Bổ sung kiểm thử bàn phím.', preview)
        for secret in ('exampleSecret12345', 'feedbackSecret123'):
            self.assertNotIn(secret, preview)
        self.call('task_web', **args, preview=preview)
        updated = self.task(board, 'result', result='Đã thử Enter và Shift + Enter.')
        self.assertFalse(updated['tasks'][0].get('feedback'))
        self.app.reviewer.return_value = Result('ok', 'Đề xuất duyệt.')
        self.call('review', **args)
        recommendation = self.finish('plan_ready')['board']['tasks'][0]
        self.assertEqual(recommendation['feedback'], 'Đề xuất duyệt.')
        self.assertEqual(recommendation['status'], 'review')
        self.assertEqual(self.task(board, 'approve')['tasks'][0]['status'], 'done')
        self.assertEqual(self.app.reviewer.call_count, 2)
        self.app.planner.assert_called_once()
        self.assertFalse(self.app.history())
        self.spawn.assert_not_called()

    def test_failed_review_preserves_previous_recommendation(self):
        board = self.create('high')
        args = dict(id=board['id'], index=0)
        self.call('task_web', **args)
        self.task(board, 'result', result='Đã xong bước đầu.')
        self.call('review', **args)
        previous = self.finish('plan_ready')['board']
        self.assertEqual(self.app.reviewer.call_args.args[0], 'high')
        self.app.reviewer.return_value = Result('quota', 'Hết hạn mức. token=reviewSecret456')
        self.call('review', **args)
        error = self.finish('plan_error')
        self.assertIn('Hết hạn mức.', error)
        self.assertNotIn('reviewSecret456', error)
        self.assertEqual(previous, self.call('board')['board'])
        self.assertEqual(previous['tasks'][0]['status'], 'review')
        self.app.planner.assert_called_once()
        self.assertFalse(self.app.history())
        self.spawn.assert_not_called()

    def test_skill_preview_rejects_changed_content_before_web_dispatch(self):
        board = self.create()
        args = dict(id=board['id'], index=0, skills=['fixture-layout'])
        self.skills.return_value = 'Kiểm tra chiều rộng. ' + self.app.path + ' token=secretFixture123'
        preview = self.call('task_preview', **args, channel='web')
        self.skills.assert_called_with(self.app.path, args['skills'])
        self.assertIn('Kiểm tra chiều rộng.', preview)
        self.assertNotIn(self.app.path, preview)
        self.assertNotIn('secretFixture123', preview)
        self.assertEqual(self.call('board')['board'], board)
        self.skills.return_value = 'Kiểm tra chiều cao.'
        self.reject('task_web', **args, preview=preview)
        self.assertEqual(self.call('board')['board'], board)
        fresh = self.call('task_preview', **args, channel='web')
        self.assertIn('Kiểm tra chiều cao.', fresh)
        self.assertNotIn('Kiểm tra chiều rộng.', fresh)
        sent = self.call('task_web', **args, preview=fresh)
        self.assertEqual(sent['text'], fresh)
        self.assertEqual(sent['board']['tasks'][0]['status'], 'sent')
        self.assertNotIn('Kiểm tra chiều cao.', str(sent['board']))
        self.dialog.assert_not_called()
        self.spawn.assert_not_called()

    def test_export_checks_channel_task_edits_and_markdown_before_saving(self):
        board = self.create()
        args = dict(id=board['id'], index=0, skills=['fixture-accessibility'])
        self.skills.return_value = 'Thử bằng phím Tab. password="private fixture"'
        web = self.call('task_preview', **args, channel='web')
        code = self.call('task_preview', **args, channel='code')
        self.assertNotEqual(web, code)
        self.reject('task_export', **args, preview=web)
        board = self.task(board, 'edit', acceptance='Kiểm tra khi thu gọn')
        self.reject('task_export', **args, preview=code)
        self.dialog.assert_not_called()
        fresh = self.call('task_preview', **args, channel='code')
        self.assertIn('Kiểm tra khi thu gọn', fresh)
        self.assertIn('Thử bằng phím Tab.', fresh)
        self.assertNotIn('private fixture', fresh)
        self.assertIsNone(self.call('task_export', **args, preview=fresh))
        wrong = self.root / 'export.txt'
        self.dialog.return_value = str(wrong)
        self.reject('task_export', **args, preview=fresh)
        self.assertFalse(wrong.exists())
        self.assertEqual(self.call('board')['board'], board)
        target = self.root / 'Bản giao việc.md'
        self.dialog.return_value = str(target)
        result = self.call('task_export', **args, preview=fresh)
        self.assertEqual(Path(result['path']), target)
        self.assertEqual(target.read_text(encoding='utf-8'), fresh + '\n')
        task = result['board']['tasks'][0]
        self.assertEqual((task['status'], task['channel']), ('sent', 'code'))
        self.assertEqual(self.call('board')['board'], result['board'])
        self.spawn.assert_not_called()
        self.assertFalse(list(self.project.iterdir()))

    def test_code_cancellation_and_interactive_handoff(self):
        board = self.create()
        target = self.root / 'Giao việc.md'
        cli = self.root / 'muse.exe'
        self.cli.return_value = cli
        self.assertTrue(self.call('board')['hasCLI'])
        self.assertIsNone(self.call('task_code', id=board['id'], index=0))
        self.assertEqual(self.call('board')['board'], board)
        self.spawn.assert_not_called()
        self.dialog.return_value = str(target)
        self.reject('task_code', id='stale', index=0)
        self.reject('task_code', id=board['id'], index=1)
        self.assertFalse(target.exists())
        self.spawn.assert_not_called()
        result = self.call('task_code', id=board['id'], index=0)
        self.assertEqual(Path(result['path']), target)
        sent = result['board']['tasks'][0]
        self.assertEqual((sent['status'], sent['channel']), ('sent', 'code'))
        self.assertEqual(result['board'], self.call('board')['board'])
        markdown = target.read_text(encoding='utf-8')
        self.assertIn(sent['instructions'], markdown)
        self.assertIn(sent['acceptance'], markdown)
        self.spawn.assert_called_once()
        launch = self.spawn.call_args
        self.assertEqual([str(arg) for arg in launch.args[0]], [str(cli)])
        self.assertEqual(Path(launch.kwargs['cwd']), self.project)
        self.assertFalse(launch.kwargs.get('shell'))
        self.assertFalse(list(self.project.iterdir()))


class TestMuseCodexPair(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.enterContext(patch('gemini_skills.Path.home', return_value=self.root / 'home'))
        self.project = self.root / 'Dự án cặp đôi'
        self.project.mkdir()
        self.spark = self.enterContext(patch('relay.Spark', autospec=True)).return_value
        self.spark.status.return_value = dict(enabled=True, hasKey=True, limitCents=100)
        self.enterContext(patch('socket.socket.connect', side_effect=AssertionError('Offline')))
        self.enterContext(patch('desktop._muse_cli', return_value=None))
        self.skills = self.enterContext(patch('relay_workflow.gemini_skills.instructions', return_value=''))
        self.enterContext(patch('memory._git_status', return_value=''))
        self.enterContext(patch('project_state._git_snapshot', return_value=('M app.py', '1 file changed')))
        self.enterContext(patch('project_state.is_git_repo', return_value=False))
        self.codex_calls = []
        self.muse_calls = []
        self.codex_replies = []
        self.muse_replies = []

        def fake_runner(key, model, prompt, folder, cancel, emit, *, read_only=False):
            self.codex_calls.append((key, model, prompt, folder))
            if self.codex_replies:
                reply = self.codex_replies.pop(0)
                return reply(cancel) if callable(reply) else reply
            return Result('ok', 'Codex đã triển khai và chạy test đạt.')

        def fake_muse(prompt, exchange):
            self.muse_calls.append(prompt)
            if self.muse_replies:
                reply = self.muse_replies.pop(0)
                return reply(exchange) if callable(reply) else reply
            return 'Muse đề xuất cấu trúc rõ ràng.'

        self.app = App(self.root / 'store', runner=fake_runner, online=False)
        self.app.open(self.project)
        self.app.planner = Mock(return_value=Result('ok', PLAN))
        self.app.reviewer = Mock(return_value=Result('ok', 'Đề xuất duyệt.'))
        self.app.muse_status = Mock(return_value={'model': 'muse-spark-1.3', 'endpoint': 'http://127.0.0.1:8787/v1'})
        self.app.muse_sender = fake_muse
        self.bridge = Bridge(self.app)
        self.board = self._create_board()

    def tearDown(self):
        if self.app.busy():
            self.app.stop()
            self.app.worker.join(3)
        self.spark.run.assert_not_called()

    def _create_board(self):
        self.assertTrue(self.bridge.request('plan', dict(goal=GOAL, level='high', replaceId=None))['ok'])
        self.app.worker.join(4)
        events = self.bridge.poll()
        return [e['data']['board'] for e in events if e['kind'] == 'plan_ready'][-1]

    def _finish(self):
        self.app.worker.join(4)
        self.assertFalse(self.app.busy())
        return self.bridge.poll()

    def test_read_only_and_human_gate_stop_before_any_worker_call(self):
        args = dict(id=self.board['id'], index=0, approved=True)
        self.app.set_read_only(True)
        self.app.open_direct()
        self.assertFalse(self.app.read_only())
        self.app.open(self.project)
        self.assertTrue(self.app.read_only())
        for action in ('codex_step', 'pair_run', 'task_code'):
            denied = self.bridge.request(action, args)
            self.assertFalse(denied['ok'])
            self.assertIn('Chỉ đọc', denied['error'])
        self.app.set_read_only(False)
        self.app.board.update(self.app.path, self.board['id'], 0, 'round', actor='muse', role='propose', text='Chờ')
        self.app.board.update(self.app.path, self.board['id'], 0, 'handoff', owner='human', verdict='needs_human')
        for action in ('codex_step', 'pair_run'):
            denied = self.bridge.request(action, args)
            self.assertFalse(denied['ok'])
            self.assertIn('xác nhận', denied['error'])
        self.app.muse_status.assert_not_called()
        self.assertEqual(self.codex_calls, [])

    def test_plan_and_review_fallback_remain_read_only_and_preserve_scope(self):
        self.app.set_read_only(True)
        self.app.save_notes('Màu chủ đạo xanh lam')
        self.app.mem.append(self.app.path, 'user', 'Tin nhắn ngoài tác vụ')

        def limited(level, prompt, folder, cancel, emit):
            emit('text', 'Đã chia công việc. token=privateFixtureToken')
            return Result('quota')

        self.app.planner.side_effect = limited
        self.app.runner = Mock(side_effect=[Result('quota'), Result('ok', PLAN), Result('ok', 'Đạt tiêu chí.')])
        args = dict(goal=GOAL, level='high', replaceId=self.board['id'], fallbackApproved=True)
        self.assertTrue(self.bridge.request('plan', args)['ok'])
        result = [e['data'] for e in self._finish() if e['kind'] == 'plan_ready'][-1]
        self.assertEqual(result['provider'], 'Claude')
        board = result['board']
        self.assertNotEqual(self.board['id'], board['id'])
        for call in self.app.runner.call_args_list:
            prompt = call.args[2]
            for marker in (GOAL, 'Màu chủ đạo xanh lam', 'Đã chia công việc', 'Bàn giao'):
                self.assertIn(marker, prompt)
            self.assertNotIn('privateFixtureToken', prompt)
            self.assertNotIn('Tin nhắn ngoài tác vụ', prompt)
        self.app.board.update(self.app.path, board['id'], 0, 'dispatch', channel='web')
        self.app.board.update(self.app.path, board['id'], 0, 'result', result='Báo cáo kiểm thử UI')
        self.app.reviewer.return_value = Result('quota')
        self.assertTrue(self.bridge.request('review', dict(id=board['id'], index=0, fallbackApproved=True))['ok'])
        review = [e['data'] for e in self._finish() if e['kind'] == 'plan_ready'][-1]
        self.assertEqual(review['provider'], 'Codex')
        self.assertEqual(review['board']['tasks'][0]['status'], 'review')
        self.assertIn('Đạt tiêu chí.', review['board']['tasks'][0]['feedback'])
        self.assertIn('Báo cáo kiểm thử UI', self.app.runner.call_args.args[2])
        self.assertEqual([c.args[0] for c in self.app.runner.call_args_list], ['codex', 'claude', 'codex'])
        for call in self.app.runner.call_args_list:
            self.assertIs(call.kwargs['read_only'], True)
            self.assertEqual(Path(call.args[3]), self.project)

    def test_neon_transfer_requires_opt_in_and_valid_plan(self):
        args = dict(goal=GOAL, level='high', replaceId=self.board['id'])
        for enabled, consent, state in ((True, 1, 'quota'), (False, True, 'quota'),
                                        (True, True, 'error'), (True, True, 'cancelled')):
            self.app.configure(fallback=enabled)
            self.app.planner.return_value = Result(state, 'Sự cố từ mô phỏng')
            self.assertTrue(self.bridge.request('plan', dict(args, fallbackApproved=consent))['ok'])
            self.assertIn('plan_error', [e['kind'] for e in self._finish()])
            self.assertEqual(self.app.board.get(self.app.path), self.board)
            self.assertFalse(self.codex_calls)
        self.app.planner.reset_mock()
        with patch.object(self.app, '_limited', side_effect=lambda key: key == 'gemini'):
            self.assertFalse(self.bridge.request('plan', args)['ok'])
            self.codex_replies = [Result('ok', 'Cần bổ sung mô tả.')]
            self.assertTrue(self.bridge.request('plan', dict(args, fallbackApproved=True))['ok'])
            self.assertIn('plan_error', [e['kind'] for e in self._finish()])
            self.app.planner.assert_not_called()
            self.assertEqual(self.app.board.get(self.app.path), self.board)
            self.assertEqual([c[0] for c in self.codex_calls], ['codex'])
            self.app._quotas['gemini']['halt'] = True
            self.assertFalse(self.bridge.request('plan', dict(args, fallbackApproved=True))['ok'])

    def test_worker_switch_saves_actual_task_and_both_partial_responses(self):
        self.app.mem.append(self.app.path, 'user', 'Không liên quan đến nhiệm vụ')
        self.muse_replies = ['Thêm kiểm thử bàn phím.', '[ĐẠT] Xác nhận kết quả.']
        snapshots = []

        def worker(key, model, prompt, folder, cancel, emit):
            self.codex_calls.append((key, model, prompt, folder))
            if key != 'codex':
                snapshots.append(self.app.project_state.load(self.app.path))
            if key == 'gemini':
                return Result('ok', 'Đã sửa và chạy kiểm thử.')
            emit('text', f'Tiến độ {key}. API_KEY=notForHandoff123456')
            emit('action', f'Đã kiểm tra {key}.py')
            return Result('quota')

        self.app.runner = worker
        args = dict(id=self.board['id'], index=0, approved=True, workerFallback=True, cycles=2)
        self.assertTrue(self.bridge.request('pair_run', args)['ok'])
        events = self._finish()
        self.assertNotIn('plan_error', [e['kind'] for e in events])
        self.assertEqual([c[0] for c in self.codex_calls], ['codex', 'claude', 'gemini'])
        self.assertEqual([s['provider'] for s in snapshots], ['Codex', 'Claude'])
        for provider, snap in zip(('codex', 'claude'), snapshots):
            self.assertEqual(snap['goal'], GOAL)
            self.assertIn('Tiến độ ' + provider, snap['lastProgress'])
            self.assertEqual(snap['lastError'], 'quota')
        prompt = self.codex_calls[-1][2]
        for marker in ('Tiến độ codex', 'Tiến độ claude', 'Đã kiểm tra codex.py', 'M app.py',
                       'Thêm kiểm thử bàn phím.', 'Hiển thị đủ nút gửi'):
            self.assertIn(marker, prompt)
        for forbidden in ('notForHandoff123456', 'Không liên quan đến nhiệm vụ'):
            self.assertNotIn(forbidden, prompt + str(snapshots))
        self.assertIn('Dự phòng từ Codex → Gemini', self.muse_calls[-1])
        self.assertEqual(self.app.board.get(self.app.path)['tasks'][0]['status'], 'review')

    def test_worker_never_switches_after_unfinished_tool_cancel_or_failed_checkpoint(self):
        decoder = Decoder('codex', lambda *args: None)
        decoder.feed({'type': 'item.started', 'item': {'type': 'command_execution', 'id': 'build'}})
        decoder.feed({'type': 'turn.failed', 'error': {'code': 'quota_exceeded'}})
        incomplete = decoder.finish(1)
        self.assertEqual(incomplete.state, 'error')
        args = dict(id=self.board['id'], index=0, approved=True)
        for response, opts in ((incomplete, {'workerFallback': True}),
                               (Result('cancelled'), {'workerFallback': True}),
                               (Result('quota'), {}), (Result('quota'), {'workerFallback': 1})):
            self.codex_replies = [response]
            self.codex_calls.clear()
            self.assertTrue(self.bridge.request('codex_step', dict(args, **opts))['ok'])
            self.assertIn('plan_error', [e['kind'] for e in self._finish()])
            self.assertEqual([c[0] for c in self.codex_calls], ['codex'])
        with patch.object(self.app.project_state, 'checkpoint', side_effect=OSError('disk')):
            self.codex_calls.clear()
            self.codex_replies = [Result('quota')]
            self.assertTrue(self.bridge.request('codex_step', dict(args, workerFallback=True))['ok'])
            self.assertIn('plan_error', [e['kind'] for e in self._finish()])
            self.assertEqual([c[0] for c in self.codex_calls], ['codex'])
        self.assertEqual(self.app.board.get(self.app.path), self.board)

    def test_known_worker_limits_skip_blocked_models_before_muse(self):
        args = dict(id=self.board['id'], index=0, approved=True, cycles=1)
        with patch.object(self.app, '_limited', return_value=True):
            self.assertFalse(self.bridge.request('pair_run', dict(args, workerFallback=True))['ok'])
        with patch.object(self.app, '_limited', side_effect=lambda key: key in ('claude', 'codex')):
            self.assertFalse(self.bridge.request('pair_run', args)['ok'])
            self.app.muse_status.assert_not_called()
            self.assertTrue(self.bridge.request('pair_run', dict(args, workerFallback=True))['ok'])
            self.assertNotIn('plan_error', [e['kind'] for e in self._finish()])
        self.assertEqual([c[0] for c in self.codex_calls], ['gemini'])
        self.assertIn('Muse đề xuất cấu trúc rõ ràng.', self.codex_calls[-1][2])

    def test_long_skill_cannot_hide_criteria_or_leak_worktree_to_muse(self):
        work = self.root / 'separate-checkout'
        work.mkdir()
        args = dict(id=self.board['id'], index=0, approved=True, cycles=2, skills=['sample'])
        self.app.board.update(self.app.path, self.board['id'], 0, 'handoff',
                              worktree=dict(path=str(work), branch='relay/task'))
        self.skills.return_value = 'Kỹ năng mẫu\n' + 'x' * 100000
        self.codex_replies = [Result('ok', 'Kết quả tại ' + str(work))]
        self.muse_replies = ['Đề xuất dùng phím Enter', '[ĐẠT] Đã xong']
        with patch('project_state.validate_worktree', return_value=work):
            self.assertTrue(self.bridge.request('pair_run', args)['ok'])
            self.assertNotIn('plan_error', [e['kind'] for e in self._finish()])
        self.assertEqual(len(self.muse_calls), 2)
        self.assertIn('Kết quả tại', self.muse_calls[1])
        for text in self.muse_calls:
            self.assertIn('Hiển thị đủ nút gửi', text)
            self.assertNotIn(str(work), text)
            self.assertLessEqual(len(text), 49000)

    def test_preflight_round_budget_and_restricted_fallback(self):
        args = dict(id=self.board['id'], index=0, approved=True)
        for i in range(10):
            self.app.board.update(self.app.path, self.board['id'], 0, 'round', actor='codex', role='implement', text=str(i))
        result = self.bridge.request('pair_run', dict(args, cycles=2))
        self.assertFalse(result['ok'])
        self.assertIn('Còn 2', result['error'])
        self.app.muse_status.assert_not_called()
        self.codex_replies = [Result('quota', 'Fixture')]
        self.app._quotas['claude']['halt'] = True
        self.assertTrue(self.bridge.request('codex_step', args)['ok'])
        events = self._finish()
        self.assertIn('plan_error', [event['kind'] for event in events])
        self.assertEqual([call[0] for call in self.codex_calls], ['codex'])

    def test_existing_worktree_is_used_by_worker_and_neon_review(self):
        work = self.root / 'worktree'
        work.mkdir()
        args = dict(id=self.board['id'], index=0, approved=True)
        self.app.board.update(self.app.path, self.board['id'], 0, 'handoff', worktree=dict(path=str(work), branch='relay/task'))
        with patch('project_state.validate_worktree', return_value=work) as validate:
            self.assertTrue(self.bridge.request('codex_step', args)['ok'])
            self._finish()
            self.assertEqual(self.codex_calls[-1][3], str(work))
            self.app.board.update(self.app.path, self.board['id'], 0, 'result', result='Đã kiểm thử')
            self.assertTrue(self.bridge.request('review', args)['ok'])
            self._finish()
            self.assertEqual(self.app.reviewer.call_args.args[2], str(work))
            self.assertGreaterEqual(validate.call_count, 2)
        self.app.board.update(self.app.path, self.board['id'], 0, 'approve')
        with patch('project_state.remove_worktree') as remove:
            self.assertFalse(self.bridge.request('worktree_remove', args)['ok'])
            updated = self.bridge.request('worktree_remove', dict(args, branch='relay/task'))
            self.assertTrue(updated['ok'], updated)
            self.assertNotIn('worktree', updated['data']['tasks'][0]['handoff'])
            remove.assert_called_once()

    def test_codex_step_and_manual_muse_round_with_from_rounds_submit(self):
        args = dict(id=self.board['id'], index=0)
        self.assertFalse(self.bridge.request('codex_step', args)['ok'])
        self.assertFalse(self.bridge.request('task', {**args, 'operation': 'round',
                                                      'fields': {'actor': 'codex', 'role': 'implement', 'text': 'bad'}})['ok'])
        self.assertTrue(self.bridge.request('task', {**args, 'operation': 'round',
                                                     'fields': {'actor': 'muse', 'role': 'propose',
                                                                'text': 'Muse gợi ý dùng nút gửi gọn.'}})['ok'])
        self.skills.return_value = 'Quy ước UI sạch.'
        self.assertTrue(self.bridge.request('codex_step', {**args, 'approved': True, 'skills': ['ui']})['ok'])
        events = self._finish()
        self.assertIn('plan_ready', [e['kind'] for e in events])
        self.assertEqual(len(self.codex_calls), 1)
        self.assertIn('Muse gợi ý dùng nút gửi gọn.', self.codex_calls[0][2])
        self.assertIn('Quy ước UI sạch.', self.codex_calls[0][2])
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual((task['status'], task['channel']), ('sent', 'pair'))
        self.assertEqual([r['actor'] for r in task['rounds']], ['muse', 'codex'])
        submitted = self.bridge.request('task', {**args, 'operation': 'result', 'fields': {'fromRounds': True}})
        self.assertTrue(submitted['ok'], submitted.get('error'))
        review_task = submitted['data']['tasks'][0]
        self.assertEqual(review_task['status'], 'review')
        self.assertIn('Tổng hợp đồng luyện Muse ↔ Codex (2 vòng)', review_task['result'])

    def test_pair_run_muse_lead_two_cycles_scrubs_muse_and_reaches_review(self):
        args = dict(id=self.board['id'], index=0)
        self.bridge.request('task', {**args, 'operation': 'edit',
                                     'fields': {'instructions': 'Sửa ' + str(self.project) + ' token=secretValue12345'}})
        self.muse_replies = ['Đề xuất chi tiết cho Codex.', 'Còn thiếu test cạnh biên Enter.']
        self.codex_replies = [Result('ok', 'Đã sửa lần 1 tại ' + str(self.project)), Result('ok', 'Đã thêm test Enter, 100% pass.')]
        res = self.bridge.request('pair_run', {**args, 'lead': 'muse', 'cycles': 2, 'approved': True})
        self.assertTrue(res['ok'], res.get('error'))
        events = self._finish()
        self.assertNotIn('plan_error', [e['kind'] for e in events])
        self.assertEqual(len(self.muse_calls), 2)
        self.assertEqual(len(self.codex_calls), 2)
        for prompt in self.muse_calls:
            self.assertNotIn(str(self.project), prompt)
            self.assertNotIn('secretValue12345', prompt)
        self.assertIn('M app.py', self.muse_calls[1])
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual(task['status'], 'review')
        self.assertEqual([(r['actor'], r['role']) for r in task['rounds']],
                         [('muse', 'propose'), ('codex', 'implement'), ('muse', 'critique'), ('codex', 'refine')])

    def test_pair_run_stops_early_when_muse_marks_dat(self):
        args = dict(id=self.board['id'], index=0)
        self.muse_replies = ['Phương án tối ưu.', '[ĐẠT] Đủ bằng chứng và test đạt hết.']
        self.codex_replies = [Result('ok', 'Đã triển khai xong và chạy test đạt.')]
        self.assertTrue(self.bridge.request('pair_run', {**args, 'lead': 'muse', 'cycles': 3, 'approved': True})['ok'])
        self._finish()
        self.assertEqual(len(self.muse_calls), 2)
        self.assertEqual(len(self.codex_calls), 1)
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual(task['status'], 'review')
        self.assertEqual((task['handoff']['owner'], task['handoff']['verdict']), ('neon', 'pass'))
        self.assertEqual(len(task['rounds']), 3)

    def test_pair_run_codex_lead_runs_implement_critique_refine(self):
        args = dict(id=self.board['id'], index=0)
        self.muse_replies = ['Cần xử lý thêm trường hợp rỗng.']
        self.codex_replies = [Result('ok', 'Bản đầu đã chạy.'), Result('ok', 'Đã bổ sung kiểm tra rỗng.')]
        self.assertTrue(self.bridge.request('pair_run', {**args, 'lead': 'codex', 'cycles': 1, 'approved': True})['ok'])
        self._finish()
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual(task['status'], 'review')
        self.assertEqual([(r['actor'], r['role']) for r in task['rounds']],
                         [('codex', 'implement'), ('muse', 'critique'), ('codex', 'refine')])

    def test_pair_run_fails_fast_when_muse_mcp_offline(self):
        args = dict(id=self.board['id'], index=0)
        self.app.muse_status.side_effect = ValueError('Chưa kết nối được Muse MCP.')
        self.assertTrue(self.bridge.request('pair_run', {**args, 'lead': 'muse', 'cycles': 2, 'approved': True})['ok'])
        events = self._finish()
        errors = [e['data'] for e in events if e['kind'] == 'plan_error']
        self.assertEqual(len(errors), 1)
        self.assertIn('Muse MCP', errors[0])
        self.assertEqual(self.codex_calls, [])
        self.assertEqual(self.app.board.get(self.app.path)['tasks'][0]['status'], 'pending')

    def test_pair_run_stop_preserves_completed_rounds(self):
        args = dict(id=self.board['id'], index=0)
        started = Event()

        def slow_codex(cancel):
            started.set()
            cancel.wait(3)
            return Result('cancelled')

        self.muse_replies = ['Đề xuất vòng 1.']
        self.codex_replies = [slow_codex]
        self.assertTrue(self.bridge.request('pair_run', {**args, 'lead': 'muse', 'cycles': 2, 'approved': True})['ok'])
        self.assertTrue(started.wait(2))
        self.bridge.request('stop', {})
        events = self._finish()
        self.assertIn('plan_error', [e['kind'] for e in events])
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual(task['status'], 'sent')
        self.assertEqual(len(task['rounds']), 1)
        self.assertEqual(task['rounds'][0]['actor'], 'muse')

        # A new explicit start resumes at the interrupted worker, without another proposal.
        self.muse_replies = ['[ĐẠT] Mọi tiêu chí đã được kiểm tra.']
        self.assertTrue(self.bridge.request('pair_run', {**args, 'lead': 'muse', 'cycles': 2, 'approved': True})['ok'])
        self.assertNotIn('plan_error', [e['kind'] for e in self._finish()])
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual([r['role'] for r in task['rounds']], ['propose', 'implement', 'critique'])
        self.assertEqual(task['status'], 'review')
        self.assertEqual(len(self.muse_calls), 2)

    def test_pair_resume_after_muse_error_preserves_worker_result(self):
        args = dict(id=self.board['id'], index=0, lead='muse', cycles=2, approved=True)

        def offline(exchange):
            raise ValueError('Mất kết nối với Muse.')

        self.muse_replies = ['Đề xuất ban đầu.', offline]
        self.codex_replies = [Result('ok', '[ĐẠT] Đã sửa phần nhập.')]
        self.assertTrue(self.bridge.request('pair_run', args)['ok'])
        self.assertIn('plan_error', [e['kind'] for e in self._finish()])
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual((task['status'], task['handoff']['verdict']), ('sent', 'refine'))
        self.assertEqual(len(self.muse_calls), 2)
        self.muse_replies = ['[ĐẠT] Đủ bằng chứng.']
        self.assertTrue(self.bridge.request('pair_run', args)['ok'])
        self.assertNotIn('plan_error', [e['kind'] for e in self._finish()])
        self.assertEqual(len(self.codex_calls), 1)
        self.assertIn('Đã sửa phần nhập.', self.muse_calls[-1])
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual([r['role'] for r in task['rounds']], ['propose', 'implement', 'critique'])
        self.assertEqual((task['status'], task['handoff']['verdict']), ('review', 'pass'))

    def test_worker_human_gate_resumes_with_guidance_and_defers_to_muse(self):
        args = dict(id=self.board['id'], index=0, lead='muse', cycles=2, approved=True)
        self.muse_replies = ['[ĐẠT] Tạm đủ dữ kiện để triển khai.', '[ĐẠT] Đã kiểm tra kết quả.']
        self.codex_replies = [Result('ok', 'Đã phân tích.\n[CẦN NGƯỜI DÙNG: Chọn phím nào?]'),
                              Result('ok', 'Đã áp dụng Enter.')]
        self.assertTrue(self.bridge.request('pair_run', args)['ok'])
        self._finish()
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual((task['status'], task['handoff']['verdict']), ('sent', 'needs_human'))
        self.assertFalse(self.bridge.request('pair_run', args)['ok'])
        self.assertEqual((len(self.muse_calls), len(self.codex_calls)), (1, 1))
        reply = self.bridge.request('task', {**args, 'operation': 'round', 'fields': {
            'actor': 'human', 'role': 'guidance', 'text': 'Dùng phím Enter.'}})
        self.assertTrue(reply['ok'])
        self.assertTrue(self.bridge.request('pair_run', args)['ok'])
        self.assertNotIn('plan_error', [e['kind'] for e in self._finish()])
        self.assertIn('Dùng phím Enter.', self.codex_calls[-1][2])
        self.assertIn('Đã áp dụng Enter.', self.muse_calls[-1])
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual([r['actor'] for r in task['rounds']], ['muse', 'codex', 'human', 'codex', 'muse'])
        self.assertEqual((task['status'], task['handoff']['verdict']), ('review', 'pass'))

    def test_stop_during_bridge_probe_does_not_create_worktree(self):
        self.app.muse_status.side_effect = lambda exchange: self.app.stop()
        args = dict(id=self.board['id'], index=0, lead='codex', cycles=1, approved=True, useWorktree=True)
        with patch('project_state.create_worktree') as create:
            self.assertTrue(self.bridge.request('pair_run', args)['ok'])
            self.assertIn('plan_error', [e['kind'] for e in self._finish()])
            create.assert_not_called()
        self.assertEqual((self.muse_calls, self.codex_calls), ([], []))
        self.assertEqual(self.app.board.get(self.app.path), self.board)

    def test_pair_run_stall_inspector_stops_early_on_repeated_critique(self):
        args = dict(id=self.board['id'], index=0)
        repeated = 'Thiếu kiểm thử phím Enter và Shift+Enter ở khung nhập liệu chính.'
        self.muse_replies = ['Đề xuất ban đầu.', repeated, repeated]
        self.codex_replies = [
            Result('ok', 'Đã chỉnh sửa sự kiện bàn phím ở ô nhập liệu.'),
            Result('ok', 'Đã rà soát lại bộ lắng nghe phím tắt toàn cục.'),
            Result('ok', 'Không nên chạy tới lần 3.'),
        ]
        self.assertTrue(self.bridge.request('pair_run', {**args, 'lead': 'muse', 'cycles': 3, 'approved': True})['ok'])
        self._finish()
        self.assertEqual(len(self.codex_calls), 2)
        self.assertEqual(len(self.muse_calls), 3)
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual(task['status'], 'review')
        self.assertEqual(task['handoff']['verdict'], 'stalled')
        self.assertIn('[Repetition Inspector]', task['result'])

    def test_pair_run_human_gate_pauses_and_records_question(self):
        args = dict(id=self.board['id'], index=0)
        self.muse_replies = ['[CẦN NGƯỜI DÙNG: Bạn muốn dùng JWT hay Cookie cho phiên đăng nhập?]']
        self.assertTrue(self.bridge.request('pair_run', {**args, 'lead': 'muse', 'cycles': 2, 'approved': True})['ok'])
        self._finish()
        self.assertEqual(len(self.codex_calls), 0)
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual(task['status'], 'sent')
        self.assertEqual(task['handoff']['owner'], 'human')
        self.assertEqual(task['handoff']['verdict'], 'needs_human')
        self.assertIn('JWT hay Cookie', task['handoff']['note'])

    def test_pair_run_handoff_brief_passes_to_next_agent(self):
        args = dict(id=self.board['id'], index=0)
        self.muse_replies = ['[CHUYỂN CODEX: Tập trung sửa hàm parse_header và thêm test rỗng]\nChi tiết bổ sung.']
        self.codex_replies = [Result('ok', 'Đã sửa parse_header và chạy test đạt.')]
        self.assertTrue(self.bridge.request('pair_run', {**args, 'lead': 'muse', 'cycles': 1, 'approved': True})['ok'])
        self._finish()
        self.assertEqual(len(self.codex_calls), 1)
        self.assertIn('Chỉ dẫn bàn giao trực tiếp từ vòng trước', self.codex_calls[0][2])
        self.assertIn('Tập trung sửa hàm parse_header', self.codex_calls[0][2])

    def test_codex_quota_falls_back_to_claude_never_spark(self):
        args = dict(id=self.board['id'], index=0)
        self.codex_replies = [Result('quota', 'Hết hạn mức'), Result('ok', 'Claude đã hoàn thành lượt code.')]
        self.assertTrue(self.bridge.request('codex_step', {**args, 'approved': True, 'workerFallback': True})['ok'])
        events = self._finish()
        self.assertNotIn('plan_error', [e['kind'] for e in events])
        self.assertEqual([c[0] for c in self.codex_calls], ['codex', 'claude'])
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertIn('[Dự phòng từ Codex → Claude]', task['rounds'][0]['text'])
        self.spark.run.assert_not_called()
        # Non-quota error must NOT fall back.
        self.codex_calls.clear()
        self.codex_replies = [Result('error', '403 Forbidden')]
        self.assertTrue(self.bridge.request('codex_step', {**args, 'approved': True, 'workerFallback': True})['ok'])
        events = self._finish()
        self.assertIn('plan_error', [e['kind'] for e in events])
        self.assertEqual([c[0] for c in self.codex_calls], ['codex'])

    def test_human_guidance_clears_human_gate_and_feeds_next_round(self):
        args = dict(id=self.board['id'], index=0)
        self.muse_replies = ['[CẦN NGƯỜI DÙNG: Chọn JWT hay Cookie?]']
        self.assertTrue(self.bridge.request('pair_run', {**args, 'lead': 'muse', 'cycles': 2, 'approved': True})['ok'])
        self._finish()
        self.assertEqual(self.app.board.get(self.app.path)['tasks'][0]['handoff']['verdict'], 'needs_human')
        reply = self.bridge.request('task', {**args, 'operation': 'round',
                                             'fields': {'actor': 'human', 'role': 'guidance', 'text': 'Dùng HttpOnly Cookie.'}})
        self.assertTrue(reply['ok'], reply.get('error'))
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual(task['handoff']['verdict'], 'refine')
        self.assertIn('HttpOnly Cookie', task['handoff']['note'])
        self.codex_replies = [Result('ok', 'Đã triển khai HttpOnly Cookie.')]
        self.assertTrue(self.bridge.request('codex_step', {**args, 'approved': True})['ok'])
        self._finish()
        self.assertIn('HttpOnly Cookie', self.codex_calls[-1][2])

    def test_orchestrator_auto_activates_matching_skill_by_context(self):
        fake_home = self.root / 'skillhome'
        skill_path = fake_home / '.gemini/config/skills/sql-audit/SKILL.md'
        skill_path.parent.mkdir(parents=True, exist_ok=True)
        skill_path.write_text(
            '---\nname: sql-audit\ndescription: Use when auditing PostgreSQL query plans or slow SQL indexes.\n---\n'
            'ORCH_SQL_CHECKLIST_MARKER\n',
            encoding='utf-8',
        )
        args = dict(id=self.board['id'], index=0)
        self.board = self.bridge.request('task', {**args, 'operation': 'edit', 'fields': {
            'title': 'Tối ưu truy vấn PostgreSQL',
            'instructions': 'Kiểm tra slow SQL indexes và PostgreSQL query plans cho bảng orders.',
            'acceptance': 'Giảm thời gian truy vấn.',
        }})['data']
        self.codex_replies = [Result('ok', 'Đã tối ưu index thành công.')]
        with patch('gemini_skills.Path.home', return_value=fake_home):
            self.assertTrue(self.bridge.request('codex_step', {**args, 'approved': True, 'autoSkills': False})['ok'])
            self._finish()
        self.assertIn('ORCH_SQL_CHECKLIST_MARKER', self.codex_calls[-1][2])
        task = self.app.board.get(self.app.path)['tasks'][0]
        self.assertEqual(task['handoff'].get('autoSkills'), ['sql-audit'])


if __name__ == '__main__':
    unittest.main()
