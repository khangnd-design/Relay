"""Offline only: no requests, credentials, provider accounts, or user database."""
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import tempfile
from threading import Event
import time
import unittest
from unittest.mock import Mock, patch

import meta_spark as meta


FAKE = 'dummy-unit-test-key'


def response(text='Đã trả lời', **extra):
    return dict({
        'status': 'completed',
        'usage': {'input_tokens': 100, 'input_tokens_details': {'cached_tokens': 25},
                  'output_tokens': 20, 'output_tokens_details': {'reasoning_tokens': 5},
                  'total_tokens': 120},
        'output': [{'type': 'reasoning', 'summary': []},
                   {'type': 'message', 'role': 'assistant',
                    'content': [{'type': 'output_text', 'text': text}]}],
    }, **extra)


class TestSpark(unittest.TestCase):
    def setUp(self):
        self.base = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.connect = self.enterContext(patch('meta_spark.HTTPSConnection'))
        self.api = self.new_spark()
        self.cancel = Event()
        self.emit = Mock()
        self.reply(200, response())

    def new_spark(self, key=FAKE):
        # Replace the environment object entirely; do not consult the operator's key.
        with patch('meta_spark.os.environ', {'META_MODEL_API_KEY': key}):
            return meta.Spark(self.base)

    def reply(self, status, data):
        res = self.connect.return_value.getresponse.return_value.__enter__.return_value
        res.status = status
        res.read.return_value = json.dumps(data).encode()

    def generate(self, prompt='Chào bạn'):
        return self.api.run(prompt, self.cancel, self.emit)

    def test_config_and_disabled(self):
        state = self.api.status()
        self.assertEqual(state, dict(enabled=False, hasKey=True, limitCents=0,
                                     usedMicros=0, heldMicros=0, month=time.strftime('%Y-%m')))
        self.assertEqual(self.generate().state, 'error')
        for enabled, limit in ((1, 10), (True, True), (True, 0), (True, 1.5), (False, -1), (True, 2**64)):
            with self.assertRaises(ValueError):
                self.api.configure(enabled, limit)
        self.api.configure(True, 5)
        self.assertEqual(self.new_spark().status()['limitCents'], 5)
        missing = self.new_spark(' ')
        self.assertFalse(missing.status()['hasKey'])
        with self.assertRaises(ValueError):
            missing.configure(True, 5)
        self.assertEqual(missing.run('Test', self.cancel, self.emit).state, 'error')
        self.assertFalse(missing.configure(False, 0)['enabled'])
        self.connect.assert_not_called()

    def test_request_and_billing(self):
        self.api.configure(True, 5)
        holds = []
        conn = self.connect.return_value
        conn.request.side_effect = lambda *a, **kw: holds.append(self.new_spark().status()['heldMicros'])
        result = self.generate('Hỏi ' + FAKE)
        self.assertEqual((result.state, result.message), ('ok', 'Đã trả lời'))
        self.connect.assert_called_once_with('api.meta.ai', timeout=120)
        conn.request.assert_called_once()
        self.assertEqual(conn.request.call_args.args, ('POST', '/v1/responses'))
        req = conn.request.call_args.kwargs
        body = json.loads(req['body'])
        self.assertNotIn(FAKE, str(body))
        self.assertFalse(body['store'])
        self.assertEqual(body['tools'], [])
        self.assertEqual(body['model'], 'muse-spark-1.3')
        self.assertIn('no tools', body['instructions'])
        self.assertEqual(body['max_output_tokens'], 4096)
        self.assertEqual(req['headers']['Authorization'], 'Bearer ' + FAKE)
        self.assertGreater(holds[0], 4096 * 4.25)
        state = self.new_spark().status()
        self.assertEqual(state['heldMicros'], 0)
        # 75 * 1.25 + 25 * 0.15 + 20 * 4.25 = 182.5 microdollars.
        self.assertEqual(state['usedMicros'], 183)
        self.assertNotIn(FAKE, repr(state) + repr(self.emit.call_args_list))
        for path in self.base.iterdir():
            self.assertNotIn(FAKE.encode(), path.read_bytes())

    def test_cap_and_month(self):
        self.api.configure(True, 1)
        self.assertEqual(self.generate('A' * 20000).state, 'quota')
        self.assertEqual(self.generate('A' * meta.CONTEXT).state, 'error')
        self.connect.assert_not_called()
        with patch('meta_spark._month', return_value='2031-10'):
            self.assertEqual(self.generate().state, 'ok')
            req = json.loads(self.connect.return_value.request.call_args.kwargs['body'])
            self.assertLess(req['max_output_tokens'], 4096)
            self.assertGreaterEqual(req['max_output_tokens'], 16)
            self.assertEqual(self.api.configure(False, 0)['usedMicros'], 183)
            self.assertEqual(self.api.configure(True, 1)['usedMicros'], 183)
        with patch('meta_spark._month', return_value='2031-11'):
            self.assertEqual(self.api.status()['usedMicros'], 0)

    def test_uncertain_outcome_stays_reserved(self):
        self.api.configure(True, 1)
        self.reply(200, response(usage={'output_tokens': 0}))
        self.assertEqual(self.generate().state, 'error')
        state = self.new_spark().status()
        self.assertGreaterEqual(state['heldMicros'], 9996)
        self.assertLessEqual(state['heldMicros'], 10000)
        self.assertEqual(state['usedMicros'], 0)
        self.assertEqual(self.generate().state, 'quota')
        self.connect.assert_called_once()

    def test_errors_and_no_redirect(self):
        self.api.configure(True, 20)
        for code, reason, expected in [(401, 'bad key', 'error'), (403, 'forbidden', 'error'),
                                       (429, 'policy denial', 'error'), (429, 'rate limit', 'quota')]:
            self.reply(code, {'error': {'message': reason + FAKE}})
            result = self.generate()
            self.assertEqual(result.state, expected)
            self.assertNotIn(FAKE, result.message)
            self.assertEqual(self.api.status()['heldMicros'], 0)
        for code in (307, 503):
            self.reply(code, {'error': {'message': FAKE}})
            result = self.generate()
            self.assertEqual(result.state, 'error')
            self.assertNotIn(FAKE, result.message)
        self.assertEqual(self.connect.call_count, 6)
        self.assertGreater(self.api.status()['heldMicros'], 0)

    def test_key_never_echoed(self):
        self.api.configure(True, 10)
        self.reply(200, response(text='No echo ' + FAKE))
        self.assertNotIn(FAKE, self.generate().message)
        self.connect.return_value.connect.side_effect = OSError(FAKE)
        result = self.generate()
        self.assertEqual(result.state, 'error')
        self.assertNotIn(FAKE, result.message)
        self.assertNotIn(FAKE, repr(self.emit.call_args_list))

    def test_cancel_and_concurrent_booking(self):
        self.api.configure(True, 1)
        self.cancel.set()
        self.assertEqual(self.generate().state, 'cancelled')
        self.connect.assert_not_called()
        self.cancel.clear()
        entered, release = Event(), Event()
        conn = self.connect.return_value
        conn.sock = None

        def block():
            entered.set()
            release.wait(3)
            raise OSError('simulated timeout')

        conn.getresponse.side_effect = block
        with ThreadPoolExecutor(max_workers=1) as pool:
            pending = pool.submit(self.generate)
            try:
                self.assertTrue(entered.wait(2))
                other = self.new_spark()
                self.assertEqual(other.run('again', Event(), self.emit).state, 'quota')
                self.cancel.set()
                self.assertEqual(pending.result(timeout=1).state, 'cancelled')
                self.assertGreater(other.status()['heldMicros'], 0)
                self.connect.assert_called_once()
            finally:
                release.set()

    def test_failed_ledger_never_sends(self):
        self.api.configure(True, 5)
        with patch.object(self.api, '_reserve', side_effect=OSError('Disk full')):
            self.assertEqual(self.generate().state, 'error')
        self.connect.assert_not_called()

    def test_invalid_usage_keeps_reservation(self):
        self.api.configure(True, 50)
        previous = 0
        for values in [dict(input_tokens=0, output_tokens=0),
                       dict(input_tokens=40, output_tokens=-1),
                       dict(input_tokens=5, output_tokens=6, total_tokens=1),
                       dict(input_tokens=1, output_tokens=1, input_tokens_details=dict(cached_tokens=2))]:
            self.reply(200, response(usage=values))
            self.assertEqual(self.generate().state, 'error')
            state = self.api.status()
            self.assertGreater(state['heldMicros'], previous)
            self.assertEqual(state['usedMicros'], 0)
            previous = state['heldMicros']
