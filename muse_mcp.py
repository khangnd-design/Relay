"""Opt-in, text-only client for the local Muse-Chat-MCP HTTP service."""
import http.client
import io
import json
import select
import threading
import time


HOST = '127.0.0.1'
PORT = 8787
MODEL = 'muse-spark-1.3'
_MAX_BYTES = 1024 * 1024
_INVALID = 'Phản hồi Muse MCP không hợp lệ. Kiểm tra dịch vụ trên máy.'
_CANCELLED = 'Đã ngừng chờ. Nếu đã gửi, Muse có thể vẫn xử lý yêu cầu.'


class _Reader(io.RawIOBase):
    """Wait in short slices so Stop works during both headers and response body on Windows."""
    def __init__(self, sock, check):
        self.sock = sock
        self.check = check
        self.deadline = time.monotonic() + sock.gettimeout()
        self.stream = sock.makefile('rb', buffering=0)

    def readable(self):
        return True

    def readinto(self, buffer):
        while time.monotonic() < self.deadline:
            self.check()
            if select.select([self.sock], [], [], 0.1)[0]:
                return self.stream.readinto(buffer)
        raise TimeoutError

    def close(self):
        self.stream.close()
        super().close()


class Exchange:
    """One UI action, with at most one prompt. Cancellation stops local I/O only."""
    def __init__(self, stop_event=None):
        self._cancelled = stop_event if stop_event is not None else threading.Event()

    def cancel(self):
        self._cancelled.set()

    def _response(self, sock, **kwargs):
        response = http.client.HTTPResponse(sock, **kwargs)
        response.fp.close()
        response.fp = io.BufferedReader(_Reader(sock, self.check))
        return response

    def check(self):
        if self._cancelled.is_set():
            raise ValueError(_CANCELLED)

    def request(self, body=None):
        self.check()
        # Direct loopback only. No proxy discovery, redirects, shared cookies, keys or retries.
        conn = http.client.HTTPConnection(HOST, PORT, timeout=3)
        headers = {'Accept': 'application/json', 'Connection': 'close'}
        try:
            conn.connect()
            conn.response_class = self._response
            self.check()
            conn.sock.settimeout(250 if body else 20)
            if body:
                headers.update({'Content-Type': 'application/json', 'x-muse-thread': 'new'})
                conn.request('POST', '/v1/chat/completions', json.dumps(body, ensure_ascii=False).encode('utf-8'), headers)
            else:
                conn.request('GET', '/health', headers=headers)
            with conn.getresponse() as response:
                if response.status != 200:
                    raise ValueError(f'Muse MCP trả HTTP {response.status}. Đã dừng, không tự thử lại.')
                if response.headers.get_content_type() != 'application/json':
                    raise ValueError(_INVALID)
                raw = response.read(_MAX_BYTES + 1)
                if len(raw) > _MAX_BYTES:
                    raise ValueError('Phản hồi Muse MCP quá lớn. Hãy kiểm tra trong Muse.')
            try:
                data = json.loads(raw.decode('utf-8'))
            except (ValueError, RecursionError):
                raise ValueError(_INVALID) from None
            if not isinstance(data, dict) or data.get('error'):
                raise ValueError(_INVALID)
            return data
        except TimeoutError:
            raise ValueError('Hết thời gian chờ Muse MCP. Kiểm tra cửa sổ Muse trước khi gửi lại.') from None
        except ConnectionRefusedError:
            raise ValueError('Chưa kết nối được Muse MCP. Hãy mở dịch vụ tại 127.0.0.1:8787.') from None
        except (OSError, http.client.HTTPException):
            raise ValueError('Mất kết nối Muse MCP. Kiểm tra cửa sổ Muse trước khi gửi lại.') from None
        finally:
            conn.close()
            self.check()


def status(exchange):
    health = exchange.request()
    models = health.get('models')
    if health.get('ok') is not True or not isinstance(models, list) or MODEL not in models:
        raise ValueError('Dịch vụ cục bộ không báo hỗ trợ Muse Spark 1.3.')
    if health.get('browserRunning') is False:
        raise ValueError('Trình duyệt của Muse-Chat-MCP chưa mở. Hãy khởi chạy Muse Bridge rồi kiểm tra lại.')
    if health.get('loggedIn') is not True:
        raise ValueError('Hãy đăng nhập Muse trong trình duyệt riêng của Muse-Chat-MCP rồi kiểm tra lại.')
    if health.get('composerReady') is False:
        raise ValueError('Đã đăng nhập Muse nhưng ô nhập chat chưa sẵn sàng. Hãy kiểm tra cửa sổ Chrome của Muse-Chat-MCP.')
    return {'model': MODEL, 'endpoint': f'http://{HOST}:{PORT}/v1'}


def send(text, exchange):
    if not isinstance(text, str) or not text.strip() or len(text) > 50000:
        raise ValueError('Yêu cầu Muse cần có từ 1 đến 50.000 ký tự.')
    status(exchange)
    result = exchange.request({'model': MODEL, 'stream': False,
                               'messages': [{'role': 'user', 'content': text}]})
    try:
        choice = result['choices'][0]
        message = choice['message']
        answer = message['content']
        if (choice.get('finish_reason') != 'stop' or message.get('role') != 'assistant'
                or message.get('tool_calls') or not isinstance(answer, str) or not answer.strip()
                or len(answer) > 100000 or result.get('timedOut') or result.get('needsApproval')):
            raise ValueError(_INVALID)
        answer.encode('utf-8')
    except (KeyError, IndexError, AttributeError, TypeError, UnicodeError):
        raise ValueError(_INVALID) from None
    return answer
