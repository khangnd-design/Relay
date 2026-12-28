"""One local planning board per Relay project. No provider or workspace writes."""
from contextlib import closing, contextmanager
from datetime import datetime
import json
import os
from pathlib import Path
import re
import sqlite3
from uuid import uuid4

from memory import _key


MAX_ROUNDS = 12
_FIELDS = {
    'title': ('Tên công việc', 150),
    'instructions': ('Hướng dẫn', 12000),
    'acceptance': ('Tiêu chí nghiệm thu', 3000),
}
_FENCE = re.compile(r'^(\x60{3,}|~{3,})[ \t]*(json|text|markdown|md)?[ \t]*\r?\n(.*?)\r?\n\1$',
                    re.IGNORECASE | re.DOTALL)
_STALE = 'Kế hoạch đã thay đổi. Hãy mở lại kế hoạch hiện tại.'
BUILTIN_RECIPES = (
    {
        'id': 'builtin:feature',
        'name': 'Triển khai tính năng mới',
        'goal': 'Thiết kế và triển khai tính năng: [mô tả tính năng].\nRàng buộc: giữ tương thích ngược, xử lý đủ edge-case, viết unit test và chạy kiểm chứng.',
        'level': 'high',
        'lead': 'muse',
        'cycles': 2,
        'builtin': True,
    },
    {
        'id': 'builtin:bugfix',
        'name': 'Sửa lỗi + Regression Test',
        'goal': 'Tái hiện và sửa triệt để lỗi: [mô tả triệu chứng / log].\nYêu cầu: tìm nguyên nhân gốc, sửa gọn không phá logic cũ, thêm regression test chứng minh đã hết lỗi.',
        'level': 'high',
        'lead': 'codex',
        'cycles': 2,
        'builtin': True,
    },
    {
        'id': 'builtin:refactor',
        'name': 'Rà soát & tối ưu kiến trúc',
        'goal': 'Rà soát và tái cấu trúc mô-đun: [tên mô-đun / phạm vi].\nMục tiêu: giảm độ phức tạp, loại bỏ lặp mã, tối ưu hiệu năng nhưng giữ nguyên hành vi và toàn bộ test đạt.',
        'level': 'medium',
        'lead': 'muse',
        'cycles': 2,
        'builtin': True,
    },
    {
        'id': 'builtin:security',
        'name': 'Kiểm toán bảo mật & lỗi ẩn',
        'goal': 'Kiểm toán bảo mật, rò rỉ dữ liệu nhạy cảm, xử lý lỗi và các điểm biên trong: [phạm vi kiểm tra].\nYêu cầu: liệt kê phát hiện kèm vị trí tệp/dòng mã, đề xuất bản vá tối giản và test kiểm chứng.',
        'level': 'high',
        'lead': 'codex',
        'cycles': 1,
        'builtin': True,
    },
)


def _project(path):
    if not isinstance(path, (str, Path)) or not os.fspath(path).strip():
        raise ValueError('Hãy chọn thư mục dự án trước.')
    return _key(path)


def _required(value, label, limit):
    if not isinstance(value, str) or not value.strip() or '\x00' in value:
        raise ValueError(f'{label} phải là văn bản có nội dung.')
    if len(value) > limit:
        raise ValueError(f'{label} không được vượt quá {limit} ký tự.')
    try:
        value.encode('utf-8')
    except UnicodeError:
        raise ValueError(f'{label} chứa ký tự không hợp lệ.') from None
    return value


def _parse_tasks(raw):
    # Allow escaped Unicode in a full 12-task JSON response, but bound parser work.
    raw = _required(raw, 'Kế hoạch', 2_300_000).strip().lstrip('\ufeff').strip()
    fence = _FENCE.fullmatch(raw)
    if fence:
        raw = fence[3].strip()
    elif raw.startswith((chr(96) * 3, '~~~')):
        raise ValueError('Khối văn bản kế hoạch chưa đúng định dạng.')
    try:
        value = json.loads(raw)
    except (ValueError, RecursionError):
        if ((fence and (fence[2] or '').lower() == 'json') or raw.startswith(('{', '[', '"'))
                or re.search(r'"tasks"\s*:', raw)):
            raise ValueError('Kế hoạch JSON không hợp lệ. Hãy tạo lại kế hoạch.') from None
        # A prose plan stays intact for review, without inferring artificial task boundaries.
        value = {'tasks': [{'title': 'Thực hiện kế hoạch', 'instructions': raw,
                            'acceptance': 'Kiểm tra kết quả theo mục tiêu và kế hoạch được giao.'}]}
    rows = value.get('tasks') if isinstance(value, dict) else None
    if not isinstance(rows, list) or not 1 <= len(rows) <= 12:
        raise ValueError('Kế hoạch cần có từ 1 đến 12 công việc.')
    tasks = []
    for row in rows:
        if not isinstance(row, dict):
            raise ValueError('Mỗi công việc cần có tên, hướng dẫn và tiêu chí nghiệm thu.')
        task = {key: _required(row.get(key), *spec) for key, spec in _FIELDS.items()}
        # The planner never sets workflow state, even if it provided extra fields.
        tasks.append(dict(task, status='pending', result='', channel=''))
    return tasks


def _transition(tasks, index, op, fields):
    if type(index) is not int or not 0 <= index < len(tasks):
        raise ValueError('Công việc không tồn tại trong kế hoạch.')
    task = tasks[index]
    status = task['status']
    if op == 'edit' and status == 'pending':
        if not fields or not fields.keys() <= _FIELDS.keys():
            raise ValueError('Chỉ có thể sửa tên, hướng dẫn hoặc tiêu chí nghiệm thu.')
        task.update({k: _required(v, *_FIELDS[k]) for k, v in fields.items()})
        return
    if any(t['status'] != 'done' for t in tasks[:index]):
        raise ValueError('Hãy hoàn thành các công việc trước đó theo thứ tự.')
    if op == 'dispatch' and status in ('pending', 'sent'):
        if fields.keys() != {'channel'} or fields['channel'] not in ('web', 'code', 'codex', 'pair'):
            raise ValueError('Hãy chọn kênh giao việc hợp lệ.')
        task.update(status='sent', channel=fields['channel'])
    elif op == 'round' and status in ('pending', 'sent'):
        if fields.keys() != {'actor', 'role', 'text'}:
            raise ValueError('Thông tin vòng đồng luyện không hợp lệ.')
        actor, role = fields['actor'], fields['role']
        if actor not in ('muse', 'codex', 'human') or role not in ('propose', 'implement', 'critique', 'refine', 'guidance'):
            raise ValueError('Vai trò đồng luyện Muse ↔ Codex không hợp lệ.')
        text = _required(fields['text'], 'Nội dung vòng đồng luyện', 30000)
        rounds = task.setdefault('rounds', [])
        if len(rounds) >= MAX_ROUNDS:
            raise ValueError('Mỗi công việc tối đa 12 vòng đồng luyện.')
        rounds.append({'actor': actor, 'role': role, 'text': text,
                       'time': datetime.now().strftime('%H:%M')})
        actors = {entry['actor'] for entry in rounds if entry['actor'] in ('muse', 'codex')}
        if actor == 'human':
            channel = task.get('channel') or ('pair' if len(actors) > 1 else 'web')
            handoff = dict(task.get('handoff') or {})
            handoff.update(owner='codex' if actors == {'muse'} else 'muse', verdict='refine',
                           note=text[:1200].strip())
            task['handoff'] = handoff
        else:
            channel = 'pair' if len(actors) > 1 else ('codex' if actor == 'codex' else 'web')
        task.update(status='sent', channel=channel)
    elif op == 'result' and status == 'sent':
        if fields.keys() != {'result'}:
            raise ValueError('Hãy nhập kết quả của công việc đã giao.')
        task.update(status='review', result=_required(fields['result'], 'Kết quả', 50000))
        task.pop('feedback', None)
    elif op == 'feedback' and status == 'review':
        if fields.keys() != {'feedback'}:
            raise ValueError('Hãy nhập nhận xét cho kết quả hiện tại.')
        task['feedback'] = _required(fields['feedback'], 'Nhận xét', 20000)
    elif op == 'handoff' and status == 'done' and fields == {'worktree': None}:
        # A completed task may still have a checkout awaiting integration.
        (task.get('handoff') or {}).pop('worktree', None)
    elif op == 'handoff' and status in ('pending', 'sent', 'review'):
        allowed = {'owner', 'verdict', 'note', 'changedFiles', 'worktree', 'autoSkills'}
        if not fields or not fields.keys() <= allowed:
            raise ValueError('Thông tin bàn giao không hợp lệ.')
        handoff = dict(task.get('handoff') or {})
        if 'owner' in fields:
            if fields['owner'] not in ('neon', 'muse', 'codex', 'human', ''):
                raise ValueError('Chủ sở hữu bàn giao không hợp lệ.')
            handoff['owner'] = fields['owner']
        if 'verdict' in fields:
            if fields['verdict'] not in ('', 'pass', 'refine', 'needs_human', 'stalled'):
                raise ValueError('Trạng thái bàn giao không hợp lệ.')
            handoff['verdict'] = fields['verdict']
        for key in ('note', 'changedFiles'):
            if key in fields:
                val = fields[key]
                if not isinstance(val, str) or len(val) > 4000 or '\x00' in val:
                    raise ValueError('Nội dung bàn giao không hợp lệ.')
                handoff[key] = val.strip()
        if 'autoSkills' in fields:
            items = fields['autoSkills']
            if (not isinstance(items, list) or len(items) > 8
                    or any(not isinstance(s, str) or not s.strip() or len(s) > 160 or '\x00' in s for s in items)):
                raise ValueError('Danh sách skill tự động không hợp lệ.')
            if items:
                handoff['autoSkills'] = [s.strip() for s in items]
            else:
                handoff.pop('autoSkills', None)
        if 'worktree' in fields:
            wt = fields['worktree']
            if wt is None:
                handoff.pop('worktree', None)
            elif (isinstance(wt, dict) and wt.keys() == {'path', 'branch'}
                  and all(isinstance(v, str) and 0 < len(v) <= 500 for v in wt.values())):
                handoff['worktree'] = dict(wt)
            else:
                raise ValueError('Thông tin Worktree không hợp lệ.')
        task['handoff'] = handoff
    elif not fields and op == 'approve' and status == 'review':
        task['status'] = 'done'
    elif not fields and op == 'rework' and status in ('review', 'sent'):
        task.update(status='pending', channel='')
    elif not fields and op == 'reopen' and status == 'done':
        if any(t['status'] != 'pending' for t in tasks[index + 1:]):
            raise ValueError('Chỉ mở lại công việc vừa hoàn thành khi chưa giao việc tiếp theo.')
        task.update(status='pending', channel='')
    else:
        raise ValueError('Thao tác không phù hợp với trạng thái hiện tại của công việc.')


class Board:
    def __init__(self, base):
        self.db = Path(base).resolve() / 'orchestrator.sqlite3'
        self.db.parent.mkdir(parents=True, exist_ok=True)
        with self._connect() as db:
            db.execute('CREATE TABLE IF NOT EXISTS boards (project TEXT PRIMARY KEY, data TEXT NOT NULL)')
            db.execute('CREATE TABLE IF NOT EXISTS recipes (id TEXT PRIMARY KEY, data TEXT NOT NULL)')

    @contextmanager
    def _connect(self):
        try:
            with closing(sqlite3.connect(self.db, timeout=10)) as db, db:
                yield db
        except sqlite3.Error as exc:
            raise ValueError('Không thể truy cập kế hoạch đã lưu trên máy.') from exc

    @staticmethod
    def _read(db, key):
        row = db.execute('SELECT data FROM boards WHERE project=?', (key,)).fetchone()
        return json.loads(row[0]) if row else None

    @staticmethod
    def _write(db, key, board):
        db.execute('''INSERT INTO boards(project,data) VALUES (?,?)
                      ON CONFLICT(project) DO UPDATE SET data=excluded.data''',
                   (key, json.dumps(board, ensure_ascii=False)))

    def get(self, path):
        if not path:
            return None
        with self._connect() as db:
            return self._read(db, _project(path))

    def create(self, path, goal, level, raw):
        key = _project(path)
        if level not in ('high', 'medium'):
            raise ValueError('Hãy chọn mức lập kế hoạch cao hoặc trung bình.')
        board = dict(id=uuid4().hex, goal=_required(goal, 'Mục tiêu', 20000),
                     level=level, tasks=_parse_tasks(raw))
        with self._connect() as db:
            self._write(db, key, board)
        return board

    @contextmanager
    def _current(self, path, board_id):
        # Acquire the writer lock before reading so a second window cannot overwrite
        # a replacement board or approve a result that was just sent back for revision.
        key = _project(path)
        with self._connect() as db:
            db.execute('BEGIN IMMEDIATE')
            board = self._read(db, key)
            if not board or board['id'] != board_id:
                raise ValueError(_STALE)
            yield db, key, board

    def update(self, path, board_id, index, operation, **fields):
        with self._current(path, board_id) as (db, key, board):
            _transition(board['tasks'], index, operation, fields)
            self._write(db, key, board)
        return board

    def clear(self, path, board_id):
        with self._current(path, board_id) as (db, key, _):
            db.execute('DELETE FROM boards WHERE project=?', (key,))

    def recipes(self):
        with self._connect() as db:
            rows = [json.loads(r[0]) for r in db.execute('SELECT data FROM recipes').fetchall()]
        rows.sort(key=lambda item: item.get('name', '').casefold())
        return [dict(r) for r in BUILTIN_RECIPES] + rows

    def save_recipe(self, payload):
        if not isinstance(payload, dict):
            raise ValueError('Dữ liệu mẫu quy trình không hợp lệ.')
        name = _required(payload.get('name'), 'Tên mẫu quy trình', 80).strip()
        goal = _required(payload.get('goal'), 'Nội dung mục tiêu mẫu', 10000).strip()
        level = payload.get('level', 'high')
        lead = payload.get('lead', 'muse')
        cycles = payload.get('cycles', 2)
        if level not in ('high', 'medium') or lead not in ('muse', 'codex') or type(cycles) is not int or not 1 <= cycles <= 3:
            raise ValueError('Cấu hình mức Neon hoặc đồng luyện của mẫu không hợp lệ.')
        with self._connect() as db:
            count = db.execute('SELECT COUNT(*) FROM recipes').fetchone()[0]
            if count >= 30:
                raise ValueError('Tối đa 30 mẫu quy trình tùy chỉnh.')
            recipe_id = 'custom:' + uuid4().hex[:12]
            record = dict(id=recipe_id, name=name, goal=goal, level=level, lead=lead, cycles=cycles, builtin=False)
            db.execute('INSERT INTO recipes(id, data) VALUES (?, ?)',
                       (recipe_id, json.dumps(record, ensure_ascii=False)))
        return self.recipes()

    def delete_recipe(self, recipe_id):
        if not isinstance(recipe_id, str) or not recipe_id.startswith('custom:'):
            raise ValueError('Không thể xóa mẫu quy trình mặc định.')
        with self._connect() as db:
            if not db.execute('DELETE FROM recipes WHERE id=?', (recipe_id,)).rowcount:
                raise ValueError('Không tìm thấy mẫu quy trình cần xóa.')
        return self.recipes()
