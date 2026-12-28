"""Offline integration tests. The test server accepts only synthetic loopback requests."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event, Thread
import unittest
from unittest.mock import patch

from desktop import Bridge
import muse_mcp as mcp
from relay import App


class TestMuseHTTP(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                data = self.rfile.read(int(self.headers.get('Content-Length', '0')))
                self.server.calls.append((self.command, self.path, self.headers, data))
                status, result = self.server.replies.pop(0)
                if result is None:
                    self.server.received.set()
                    self.server.release.wait(4)
                    return
                self.send_response(status)
                self.send_header('Content-Type', 'application/json')
                self.end_headers()
                if status == 200:
                    self.wfile.write(json.dumps(result).encode())

            do_POST = do_GET
        cls.server = ThreadingHTTPServer((mcp.HOST, 0), Handler)
        cls.worker = Thread(target=cls.server.serve_forever, daemon=True)
        cls.worker.start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()
        cls.worker.join(2)

    def setUp(self):
        self.server.calls = []
        self.server.received = Event()
        self.server.release = Event()
        self.health = 200, {'ok': True, 'models': [mcp.MODEL], 'loggedIn': True}
        self.server.replies = [self.health]
        self.x = mcp.Exchange()
        self.enterContext(patch.object(mcp, 'PORT', self.server.server_port))

    def test_only_explicit_text_goes_to_loopback(self):
        self.server.replies.append((200, {'choices': [{'finish_reason': 'stop',
            'message': {'role': 'assistant', 'content': 'Trả lời'}}]}))
        with patch.dict('os.environ', {'META_MODEL_API_KEY': 'test-only', 'HTTP_PROXY': 'http://invalid.invalid'}):
            self.assertEqual(mcp.send('Tiếng Việt', self.x), 'Trả lời')
        probe, request = self.server.calls
        self.assertEqual(probe[:2], ('GET', '/health'))
        self.assertEqual(request[:2], ('POST', '/v1/chat/completions'))
        self.assertEqual(request[2]['x-muse-thread'], 'new')
        self.assertNotIn('Authorization', request[2])
        self.assertNotIn('Cookie', request[2])
        self.assertEqual(json.loads(request[3]), {'model': mcp.MODEL, 'stream': False,
            'messages': [{'role': 'user', 'content': 'Tiếng Việt'}]})

    def test_health_returns_no_private_fields(self):
        self.health[1].update(profileDir='private', viewerId='private')
        self.assertEqual(mcp.status(self.x), {'model': mcp.MODEL,
            'endpoint': f'http://127.0.0.1:{self.server.server_port}/v1'})

    def test_no_prompt_if_not_ready(self):
        for invalid in ({'loggedIn': False}, {'loggedIn': 1}, {'models': ['other']}, {'ok': False},
                        {'browserRunning': False}, {'composerReady': False}):
            with self.subTest(invalid=invalid):
                self.server.calls.clear()
                self.server.replies = [(200, {**self.health[1], **invalid})]
                with self.assertRaises(ValueError):
                    mcp.send('hello', self.x)
                self.assertEqual(len(self.server.calls), 1)

    def test_status_distinguishes_browser_and_composer_states(self):
        cases = (
            ({'browserRunning': False, 'loggedIn': False}, 'chưa mở'),
            ({'browserRunning': True, 'loggedIn': False}, 'đăng nhập'),
            ({'browserRunning': True, 'loggedIn': True, 'composerReady': False}, 'ô nhập chat'),
        )
        for override, expected in cases:
            with self.subTest(override=override):
                self.server.replies = [(200, {**self.health[1], **override})]
                with self.assertRaisesRegex(ValueError, expected):
                    mcp.status(self.x)
        self.server.replies = [self.health]
        self.assertEqual(mcp.status(self.x)['model'], mcp.MODEL)

    def test_errors_or_redirects_are_terminal(self):
        for code in (302, 429, 503):
            with self.subTest(code=code):
                self.server.calls.clear()
                self.server.replies = [self.health, (code, {})]
                with self.assertRaisesRegex(ValueError, f'HTTP {code}'):
                    mcp.send('hello', self.x)
                self.assertEqual(len(self.server.calls), 2)

    def test_reject_tool_calls_truncated_or_invalid_replies(self):
        msg = {'role': 'assistant', 'content': 'hello'}
        for error in ({'error': {'message': 'private'}}, {'choices': []},
                      {'choices': [{'finish_reason': 'length', 'message': msg}]},
                      {'choices': [{'finish_reason': 'stop', 'message': {**msg,'tool_calls': [1]}}]},
                      {'choices': [{'finish_reason': 'stop', 'message': {**msg,'content': ' '}}]}):
            self.server.replies = [self.health, (200, error)]
            with self.assertRaises(ValueError) as caught:
                mcp.send('hello', self.x)
            self.assertNotIn('private', str(caught.exception))

    def test_invalid_prompt_stops_before_network(self):
        for text in (' ', 'a' * 50001, None):
            with self.assertRaises(ValueError):
                mcp.send(text, self.x)
        self.assertEqual(self.server.calls, [])

    def test_stop_while_waiting_and_reject_duplicates(self):
        root = self.enterContext(TemporaryDirectory())
        api = Bridge(App(root, online=False))
        payload = dict(path='', text='hello', approved=True)
        self.server.replies.append((200, None))
        result = []
        worker = Thread(target=lambda: result.append(api.request('mcp_send', payload)))
        worker.start()
        try:
            self.assertTrue(self.server.received.wait(2))
            self.assertFalse(api.request('mcp_send', payload)['ok'])
            self.assertFalse(api.request('pick', {})['ok'])
            self.assertEqual(api.poll(), [])
            self.assertTrue(api.request('mcp_cancel', {})['ok'])
            worker.join(2)
            self.assertFalse(worker.is_alive())
            self.assertIn('ngừng chờ', result[0]['error'])
            self.assertFalse(api._busy())
            self.assertEqual(len(self.server.calls), 2)
        finally:
            self.server.release.set()
            worker.join(3)


class TestMuseBridge(unittest.TestCase):
    def setUp(self):
        temp = Path(self.enterContext(TemporaryDirectory()))
        self.app = App(temp / 'data', online=False)
        self.app.open(temp)
        self.api = Bridge(self.app)
        self.send = self.enterContext(patch('desktop.muse_mcp.send', return_value='Result'))
        self.payload = dict(path=self.app.path, text='Do this', approved=True)

    def test_require_consent_current_project_and_valid_job(self):
        for invalid in ({'approved': False}, {'approved': 1}, {'approved': 'yes'},
                        {'path': 'elsewhere'}, {'job': []}, {'job': {'id': 'old','index': 0}},
                        {'text': self.app.path}, {'text': 'token=privateExampleValue123'}):
            self.assertFalse(self.api.request('mcp_send', {**self.payload, **invalid})['ok'])
        self.send.assert_not_called()

    def test_reply_is_a_draft_only(self):
        result = self.api.request('mcp_send', self.payload)
        self.assertEqual(result, {'ok': True, 'data': {'answer': 'Result'}})
        self.assertEqual(self.send.call_args.args[0], 'Do this')
        self.assertEqual(self.app.history(), [])
        self.assertFalse(self.api._busy())

