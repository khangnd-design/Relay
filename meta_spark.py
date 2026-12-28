"""Opt-in, text-only Muse Spark via the official Meta Model API.

The local monthly ledger is independent of the provider's invoice and other clients.
No browser cookies, prompts, responses or credentials are stored in this ledger.
"""
from contextlib import closing, contextmanager
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
import socket
import sqlite3
import threading
import time
from urllib.parse import urlsplit

from memory import redact
from providers import Result


MODEL = 'muse-spark-1.3'
CONTEXT = 1_048_576
FALLBACK_PRIORITY = 4
PROVIDER = {
    'id': 'meta-muse-spark',
    'type': 'openai-compatible',
    'baseUrl': 'https://api.meta.ai/v1',
    'apiKeyEnv': 'META_MODEL_API_KEY',
    'model': MODEL,
    'contextWindow': CONTEXT,
    'fallbackPriority': FALLBACK_PRIORITY,
}
_BASE = urlsplit(PROVIDER['baseUrl'])
_RESPONSES = _BASE.path + '/responses'
_INSTRUCTIONS = (
    'You are a text-only adviser in Relay. You have no tools, web access or file access. '
    'Do not claim to have inspected or changed any files, run commands or used tools. '
    'Provide analysis, instructions or proposed code based only on the supplied text. '
    'Use the language of the latest user request.'
)
# https://dev.meta.ai/docs/pricing-rate-limits — standard USD per million tokens,
# expressed as hundredths of one microdollar per token. Round up once per call.
_INPUT, _CACHED, _OUTPUT = 125, 15, 425
_MIN_OUTPUT, _MAX_OUTPUT = 16, 4096
_BUDGET = 'Ngân sách Muse Spark còn lại không đủ cho yêu cầu này.'
_UNCERTAIN = 'Chưa xác nhận được chi phí Muse Spark. Relay vẫn giữ khoản dự phòng.'


def _month():
    return time.strftime('%Y-%m')


def _cost(inputs, outputs, cached=0):
    return ((inputs - cached) * _INPUT + cached * _CACHED + outputs * _OUTPUT + 99) // 100


def _usage_cost(usage):
    inputs, outputs = usage['input_tokens'], usage['output_tokens']
    cached = (usage.get('input_tokens_details') or {}).get('cached_tokens', 0)
    if (any(type(n) is not int or n < 0 for n in (inputs, outputs, cached))
            or inputs == 0 or cached > inputs or inputs + outputs > CONTEXT):
        raise ValueError('Invalid token counts')
    if 'total_tokens' in usage and usage['total_tokens'] != inputs + outputs:
        raise ValueError('Inconsistent token counts')
    # Reasoning tokens are already included in output_tokens.
    return _cost(inputs, outputs, cached)


def _post(body, key, cancel):
    """One HTTPS POST, never following redirects or retrying a paid request."""
    timeout = 120
    conn = HTTPSConnection(_BASE.hostname, timeout=timeout)
    finished, abandoned = threading.Event(), threading.Event()
    result = None

    def exchange():
        nonlocal result
        try:
            with closing(conn):
                data = json.dumps(body, ensure_ascii=False).encode('utf-8')
                conn.connect()
                if abandoned.is_set() or cancel.is_set():
                    return
                conn.request('POST', _RESPONSES, body=data, headers={
                    'Authorization': 'Bearer ' + key, 'Content-Type': 'application/json',
                })
                with conn.getresponse() as response:
                    raw = response.read(2_000_001)
                    try:
                        value = json.loads(raw) if len(raw) <= 2_000_000 else None
                    except (ValueError, RecursionError):
                        value = None
                    result = response.status, value
        except Exception:
            # Transport exceptions can include credentials. Never forward their text.
            pass
        finally:
            finished.set()

    # Neither DNS nor a pending TLS read may keep Relay open after cancellation.
    deadline = time.monotonic() + timeout
    threading.Thread(target=exchange, daemon=True).start()
    while not finished.wait(.05):
        if cancel.is_set() or time.monotonic() >= deadline:
            abandoned.set()
            sock = conn.sock
            if sock is not None:
                try:
                    sock.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
            break
    if not result:
        raise OSError('Meta Model API unavailable')
    return result


def _http_error(status, data):
    # Only inspect the server error for classification. Never echo its payload.
    if status == 429:
        reason = str(data).lower().replace('_', ' ')
        denial = ('authenticat', 'unauthor', 'forbidden', 'denied', 'permission', 'invalid api key',
                  'invalid key', 'api key is invalid', 'access denial', 'access restricted', 'not allowed',
                  'policy', 'safety', 'blocked', 'suspend', 'restricted', 'disabled', 'revoked',
                  'billing', 'payment', 'spending limit', 'deactivated', 'abuse')
        if not any(word in reason for word in denial):
            return Result('quota', 'Meta Model API đã đạt giới hạn yêu cầu.')
    if status in (401, 403, 429):
        return Result('error', 'Hãy kiểm tra khóa API và quyền sử dụng Muse Spark trên tài khoản Meta.')
    return Result('error', f'Meta Model API không chấp nhận yêu cầu (HTTP {status}).')


class Spark:
    def __init__(self, base):
        self._key = os.environ.get(PROVIDER['apiKeyEnv'], '').strip()
        self._db = Path(base) / 'meta_spark.sqlite3'
        self._db.parent.mkdir(parents=True, exist_ok=True)
        with self._connect() as db:
            db.executescript('''
                CREATE TABLE IF NOT EXISTS settings (
                    id INTEGER PRIMARY KEY CHECK (id=1), enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
                    cents INTEGER NOT NULL CHECK (cents>=0));
                INSERT OR IGNORE INTO settings VALUES (1,0,0);
                CREATE TABLE IF NOT EXISTS monthly (
                    month TEXT PRIMARY KEY, used INTEGER NOT NULL CHECK (used>=0),
                    held INTEGER NOT NULL CHECK (held>=0));
            ''')

    @contextmanager
    def _connect(self):
        with closing(sqlite3.connect(self._db, timeout=2)) as db, db:
            yield db

    def _status(self, db):
        month = _month()
        enabled, cents, used, held = db.execute('''
            SELECT enabled,cents,coalesce(used,0),coalesce(held,0)
            FROM settings LEFT JOIN monthly ON monthly.month=? WHERE settings.id=1
        ''', (month,)).fetchone()
        return dict(enabled=bool(enabled), hasKey=bool(self._key), limitCents=cents,
                    usedMicros=used, heldMicros=held, month=month)

    def status(self):
        with self._connect() as db:
            return self._status(db)

    def configure(self, enabled, limitCents):
        # Keep balances exact when the web UI receives them as JS numbers.
        if (type(enabled) is not bool or type(limitCents) is not int
                or not 0 <= limitCents <= (2**53 - 1) // 10_000):
            raise ValueError('Ngân sách Muse Spark phải là số xu USD nguyên không âm.')
        if enabled and not limitCents:
            raise ValueError('Hãy đặt ngân sách tháng lớn hơn 0 USD để bật Muse Spark.')
        if enabled and not self._key:
            raise ValueError('Hãy đặt META_MODEL_API_KEY và mở lại Relay.')
        with self._connect() as db:
            db.execute('UPDATE settings SET enabled=?, cents=? WHERE id=1', (enabled, limitCents))
            return self._status(db)

    @staticmethod
    def _remaining(state):
        return state['limitCents'] * 10_000 - state['usedMicros'] - state['heldMicros']

    def _reserve(self, inputs):
        # Serialize the check and debit across all connections. Never rely on the UI balance.
        with self._connect() as db:
            db.execute('BEGIN IMMEDIATE')
            state = self._status(db)
            if not state['enabled'] or not self._key:
                return None
            affordable = (100 * self._remaining(state) - inputs * _INPUT) // _OUTPUT
            outputs = min(_MAX_OUTPUT, CONTEXT - inputs, affordable)
            if outputs < _MIN_OUTPUT:
                return None
            amount = _cost(inputs, outputs)
            db.execute('''INSERT INTO monthly VALUES (?,0,?)
                          ON CONFLICT(month) DO UPDATE SET held=held+excluded.held''',
                       (state['month'], amount))
            return state['month'], amount, outputs

    def _settle(self, reservation, actual):
        month, amount, _ = reservation
        with self._connect() as db:
            changed = db.execute('UPDATE monthly SET held=held-?, used=used+? WHERE month=? AND held>=?',
                                 (amount, actual, month, amount))
            if changed.rowcount != 1:
                raise ValueError('Missing reservation')

    def run(self, prompt, cancel, emit):
        reservation = None
        try:
            if cancel.is_set():
                return Result('cancelled')
            state = self.status()
            if not state['enabled'] or not self._key:
                return Result('error', 'Muse Spark chưa được bật hoặc thiếu khóa Meta Model API.')
            if self._remaining(state) < _cost(1, _MIN_OUTPUT):
                return Result('quota', _BUDGET)
            emit('activity', 'Đang kiểm tra ngân sách Muse Spark…')
            body = dict(model=MODEL, instructions=_INSTRUCTIONS, tools=[], store=False,
                        service_tier='default', input=redact(prompt.replace(self._key, '[đã ẩn]')))
            # Count locally before sending anything. Preflight billing isn't specified,
            # and Meta's context count can differ from invoiced input. Allow one token
            # per UTF-8 byte plus a margin for framing; assume no cache hits.
            inputs = len(_INSTRUCTIONS.encode()) + len(body['input'].encode()) + 256
            if inputs > CONTEXT - _MIN_OUTPUT:
                return Result('error', 'Yêu cầu vượt cửa sổ ngữ cảnh Muse Spark.')
            if cancel.is_set():
                return Result('cancelled')
            reservation = self._reserve(inputs)
            if not reservation:
                return Result('quota', _BUDGET)
            if cancel.is_set():
                self._settle(reservation, 0)  # No generation has been submitted.
                return Result('cancelled')
            status, data = _post(dict(body, max_output_tokens=reservation[2]), self._key, cancel)
            if status != 200:
                if status in (400, 401, 403, 404, 405, 413, 415, 422, 429):
                    self._settle(reservation, 0)  # Explicit rejection before inference.
                    return _http_error(status, data)
                return Result('error', _UNCERTAIN)
            if data.get('status') not in ('completed', 'incomplete', 'failed', 'cancelled'):
                return Result('error', _UNCERTAIN)
            self._settle(reservation, _usage_cost(data['usage']))
            reservation = None
            if cancel.is_set() or data['status'] == 'cancelled':
                return Result('cancelled')
            if data['status'] not in ('completed', 'incomplete') or data.get('error'):
                return Result('error', 'Muse Spark chưa hoàn thành yêu cầu.')
            text = '\n'.join(part['text'] for item in data['output']
                             if item.get('type') == 'message' and item.get('role') == 'assistant'
                             for part in item['content'] if part.get('type') == 'output_text').strip()
            if not text:
                return Result('error', 'Muse Spark không trả về văn bản. Hãy kiểm tra ngân sách và tài khoản.')
            if data['status'] == 'incomplete':
                text += '\n\n[Phản hồi chưa hoàn tất.]'
            return Result('ok', text.replace(self._key, '[đã ẩn]'))
        except Exception:
            if cancel.is_set():
                return Result('cancelled')
            return Result('error', _UNCERTAIN if reservation else 'Không thể xác thực dữ liệu hoặc kết nối Muse Spark.')
