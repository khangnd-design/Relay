"""Offline regression tests for routing, paid consent, and durable handoffs."""
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event
import time
import unittest
from unittest.mock import patch

from desktop import Bridge
from providers import Result, quota
from relay import App


CLI = ['gemini', 'codex', 'claude']
QUESTION = 'Kiểm tra bước còn dở.'


class TestPaidRouting(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(TemporaryDirectory()))
        self.folder = root / 'Mẫu'
        self.folder.mkdir()
        self.enterContext(patch('memory._git_status', return_value='M main.py'))
        self.snapshot = self.enterContext(patch('project_state._git_snapshot',
                                                return_value=('M main.py', 'test-change-stat')))
        self.spark = self.enterContext(patch('relay.Spark', autospec=True)).return_value
        self.spark.status.return_value = dict(enabled=True, hasKey=True, limitCents=100,
                                              usedMicros=0, heldMicros=0, month='2030-12')
        self.spark.run.side_effect = self.run_paid
        self.results = {}
        self.calls = []
        self.prompts = {}
        self.app = App(root / 'data', self.run_cli, online=False)
        self.app.open(self.folder)
        self.app.save_notes('Ghi chú đã ghim')
        self.state = self.app.project_state
        self.state.save(self.app.path, {'goal': 'Mục tiêu đã lưu', 'criteria': 'Đủ kiểm thử'})
        self.checkpoint = self.enterContext(patch.object(self.state, 'checkpoint', wraps=self.state.checkpoint))

    def run_cli(self, key, model, prompt, folder, cancel, emit):
        self.calls.append(key)
        self.prompts[key] = prompt
        emit('text', 'Tiến độ ' + key)
        emit('action', 'Bước đã xong ' + key)
        return self.results.get(key, Result('quota'))

    def run_paid(self, prompt, cancel, emit):
        self.calls.append('spark')
        self.prompts['spark'] = prompt
        emit('activity', 'Đang xử lý')
        return self.results.get('spark', Result('ok', 'Đề xuất bằng văn bản'))

    def wait(self):
        self.app.worker.join(4)
        self.assertFalse(self.app.worker.is_alive())
        self.assertFalse(self.app.busy())
        events = []
        while not self.app.events.empty():
            events.append(self.app.events.get_nowait())
        self.assertEqual([data for kind, data in events if kind == 'error'], [])
        self.assertEqual(sum(kind == 'done' for kind, _ in events), 1)

    def submit(self, paid=True):
        self.app.send(QUESTION, paid=paid)
        self.wait()

    def checkpoints(self):
        return [call.args[1:3] for call in self.checkpoint.call_args_list]

    def skip_all(self):
        for key in CLI:
            self.app._quotas[key] = quota([('5h', 0, time.time() + 900)])

    def test_paid_fourth_with_fresh_checkpoints(self):
        self.submit()
        self.assertEqual(self.calls, [*CLI, 'spark'])
        self.assertEqual(self.checkpoints(), [('Gemini', 'quota'), ('Codex', 'quota'),
                                              ('Claude', 'quota'), ('Muse Spark', 'ok')])
        self.spark.run.assert_called_once()
        self.assertNotIn('test-change-stat', self.prompts['gemini'])
        for previous, following in zip(CLI, self.calls[1:]):
            text = self.prompts[following]
            for fragment in ('tiếp quản', 'test-change-stat', 'Bước đã xong ' + previous,
                             QUESTION, 'Ghi chú đã ghim', 'Mục tiêu đã lưu', 'Đủ kiểm thử'):
                self.assertIn(fragment, text)
        state = self.state.load(self.app.path)
        self.assertEqual(state['provider'], 'Muse Spark')
        self.assertEqual(state['lastProgress'], 'Đề xuất bằng văn bản')
        self.assertFalse(state['lastError'])
        self.assertEqual(self.app.history()[-1]['provider'], 'Muse Spark')

    def test_paid_requires_literal_consent_each_time(self):
        self.app.send(QUESTION)
        self.wait()
        self.assertEqual(self.calls, CLI)
        for paid in (False, 1, 'true'):
            self.app.retry(paid=paid)
            self.wait()
        self.spark.run.assert_not_called()
        self.app.retry(paid=True)
        self.wait()
        self.app.retry()
        self.wait()
        self.spark.run.assert_called_once()
        self.assertEqual(self.calls, [*CLI, 'spark'])
        self.assertEqual(sum(row['role'] == 'user' for row in self.app.history()), 1)

    def test_bridge_preserves_approval_boundaries(self):
        bridge = Bridge(self.app)
        for action, payload in [('send', dict(text=QUESTION, paid=True)),
                                ('retry', dict(approved=True, paid=True, confirmed=False))]:
            self.assertFalse(bridge.request(action, payload)['ok'])
        self.assertEqual(self.app.history(), [])
        response = bridge.request('send', dict(text=QUESTION, approved=True, paid='true'))
        self.assertTrue(response['ok'], response)
        self.wait()
        self.spark.run.assert_not_called()

    def test_disabled_or_missing_key_skips_fourth_route(self):
        for enabled, has_key in ((False, True), (True, False), (False, False)):
            with self.subTest(enabled=enabled, has_key=has_key):
                self.spark.status.return_value.update(enabled=enabled, hasKey=has_key)
                self.submit()
                self.spark.run.assert_not_called()
                self.assertIn('Thử lại', self.app.history()[-1]['text'])

    def test_no_fallback_even_if_paid_flag_is_true(self):
        self.app.configure(fallback=False, first='claude')
        self.submit()
        self.assertEqual(self.calls, ['claude'])
        self.spark.run.assert_not_called()

    def test_earlier_success_respects_non_default_order(self):
        self.app.configure(first='codex')
        self.results['gemini'] = Result('ok', 'Xong')
        self.submit()
        self.assertEqual(self.calls, ['codex', 'gemini'])
        self.assertEqual(self.checkpoints(), [('Codex', 'quota'), ('Gemini', 'ok')])
        self.spark.run.assert_not_called()

    def test_error_does_not_spend(self):
        self.results['claude'] = Result('error', 'Không được phép')
        self.submit()
        self.assertEqual(self.calls, CLI)
        self.assertEqual(self.checkpoints()[-1], ('Claude', 'error'))
        self.assertIn('Không được phép', self.state.load(self.app.path)['lastError'])
        self.spark.run.assert_not_called()

    def test_halt_wins_over_zero_quota(self):
        self.skip_all()
        self.app._quotas['claude']['halt'] = True
        self.submit()
        self.assertFalse(self.calls)
        self.assertEqual(self.checkpoints()[-1], ('Claude', 'error'))
        self.spark.run.assert_not_called()

    def test_cancelled_provider_does_not_fall_through(self):
        self.results['codex'] = Result('cancelled')
        self.submit()
        self.assertEqual(self.calls, ['gemini', 'codex'])
        self.assertEqual(self.checkpoints()[-1], ('Codex', 'cancelled'))
        self.assertIn('Đã dừng', self.app.history()[-1]['text'])
        self.spark.run.assert_not_called()

    def test_stop_during_paid_generation(self):
        started = Event()

        def waiting(prompt, cancel, emit):
            started.set()
            cancel.wait(3)
            return Result('cancelled')

        self.spark.run.side_effect = waiting
        self.app.send(QUESTION, paid=True)
        try:
            self.assertTrue(started.wait(3))
        finally:
            self.app.stop()
            self.wait()
        self.assertEqual(self.checkpoints()[-1], ('Muse Spark', 'cancelled'))
        self.spark.run.assert_called_once()

    def test_paid_provider_cancelled_without_stop(self):
        self.skip_all()
        self.results['spark'] = Result('cancelled')
        self.submit()
        self.assertEqual(self.calls, ['spark'])
        self.assertEqual(self.checkpoints()[-1], ('Muse Spark', 'cancelled'))
        self.assertIn('Đã dừng', self.app.history()[-1]['text'])

    def test_paid_failure_is_terminal_and_saved(self):
        self.skip_all()
        for reason in ('error', 'quota'):
            with self.subTest(reason=reason):
                self.results['spark'] = Result(reason, 'Spark từ chối ' + reason)
                self.calls.clear()
                self.submit()
                self.assertEqual(self.calls, ['spark'])
                self.assertEqual(self.checkpoints()[-1], ('Muse Spark', reason))
                self.assertIn('Spark từ chối ' + reason, self.state.load(self.app.path)['lastError'])

    def test_all_skipped_retry_updates_checkpoint_before_paid_call(self):
        self.skip_all()
        self.submit(False)
        self.snapshot.return_value = ('M suite.py', 'new-retry-stat')
        self.checkpoint.reset_mock()
        self.app.retry(paid=True)
        self.wait()
        self.assertEqual(self.calls, ['spark'])
        self.assertIn('new-retry-stat', self.prompts['spark'])
        self.assertIn(QUESTION, self.prompts['spark'])
        self.assertEqual(self.checkpoints()[0][1], 'quota')
        self.assertEqual(self.checkpoints()[-1], ('Muse Spark', 'ok'))

    def test_checkpoint_failure_blocks_paid_handoff(self):
        self.checkpoint.side_effect = OSError('Checkpoint inaccessible')
        self.app.send(QUESTION, paid=True)
        self.app.worker.join(4)
        self.assertFalse(self.app.busy())
        self.assertEqual(self.calls, ['gemini'])
        self.spark.run.assert_not_called()
        self.assertIn('error', [kind for kind, _ in self.app.events.queue])


if __name__ == '__main__':
    unittest.main()
