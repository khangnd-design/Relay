"""Local handoffs and explicitly requested Git worktree operations."""
from contextlib import closing
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
from tempfile import TemporaryDirectory

from memory import MASK, _key, _short, redact


EDITABLE = ('goal', 'decisions', 'unfinished', 'criteria')
FIELD_LIMIT = 4000
CONTEXT_LIMIT = 6000
# Reserve room for every section even if a single log entry is very long.
_SECTIONS = {
    'goal': ('Mục tiêu', 800),
    'decisions': ('Quyết định đã thống nhất', 700),
    'unfinished': ('Việc còn dở', 800),
    'criteria': ('Tiêu chí hoàn thành', 600),
    'lastProgress': ('Tiến độ gần nhất', 1000),
    'lastError': ('Lỗi hoặc lý do gián đoạn', 500),
    'changedFiles': ('Trạng thái tệp khi lưu', 750),
    'diffStat': ('Thống kê thay đổi so với HEAD', 450),
}
_EMPTY = dict.fromkeys((*_SECTIONS, 'provider', 'updated'), '')
_PATCH = re.compile(r'(?m)^(?:diff --git |--- [^\n]+\n\+\+\+ |@@ -\d+)')
_URL_AUTH = re.compile(r'(?i)(\b[a-z][a-z0-9+.-]*://)[^/\s@]+@')
_HTTP_PRIVATE = re.compile(r'(?i)(\b(?:authorization|cookie|set-cookie)[ \t]*:[ \t]*)[^\n]+')
_PRIVATE = re.compile(
    r'''(?i)(\b[\w-]*(?:password|passwd|token|secret|api[_-]?key|cookie)\b'''
    r'''["']?[ \t]*[:=][ \t]*)(?:"[^"\n]*"|'[^'\n]*'|[^\s,;\[]+)''')


def _clean(path, text, limit):
    # Mask before truncating so that a cut through a secret cannot expose its tail.
    text = text.replace('\r\n', '\n').replace('\r', '\n').replace('\x00', '')
    patch = _PATCH.search(text)
    if patch:
        text = text[:patch.start()] + '[đã bỏ nội dung bản vá]'
    text = _URL_AUTH.sub(lambda m: m[1] + MASK + '@', text)
    text = _HTTP_PRIVATE.sub(lambda m: m[1] + MASK, text)
    text = redact(text)
    text = _PRIVATE.sub(lambda m: m[1] + MASK, text)
    for location in (os.path.abspath(path), str(Path.home())):
        if len(location) > 3:
            pattern = re.escape(location).replace(r'\\', r'[\\/]')
            text = re.sub(pattern, MASK, text, flags=re.IGNORECASE)
    return _short(text.rstrip(), limit)


def _git_snapshot(path):
    """Collect file names and counts only, restricted to the selected subtree."""
    git = shutil.which('git')
    if not git:
        return 'Không tìm thấy Git.', ''
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith('GIT_')
           and k.upper() != 'META_MODEL_API_KEY'}
    env.update(GIT_TERMINAL_PROMPT='0', GIT_NO_LAZY_FETCH='1', GIT_OPTIONAL_LOCKS='0',
               GIT_ALLOW_PROTOCOL='', LC_ALL='C')
    args = [git, '--no-pager', '-c', 'core.fsmonitor=false', '-c', 'core.hooksPath=' + os.devnull,
            '-c', 'core.quotePath=false', '-c', 'color.ui=false', '-c', 'status.relativePaths=true']

    def read(*options):
        try:
            result = subprocess.run(
                [*args, *options, '--no-renames', '--ignore-submodules=all', '--', '.'],
                cwd=path, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL, timeout=4, creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))
        except (OSError, subprocess.TimeoutExpired):
            return None
        if result.returncode:
            return None
        return result.stdout.decode('utf-8', 'replace').rstrip('\n\r')

    status = read('status', '--short', '--untracked-files=all')
    if status is None:
        return 'Không có thông tin Git.', ''
    if not status:
        return 'Không có thay đổi trong thư mục dự án.', ''
    stat = read('diff', '--stat=512,450,60', '--no-ext-diff', '--no-textconv', '--relative', 'HEAD')
    return _clean(path, status, 4000), _clean(path, stat or '', 2400)


def _git_env():
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith('GIT_')
           and k.upper() != 'META_MODEL_API_KEY'}
    env.update(GIT_TERMINAL_PROMPT='0', GIT_NO_LAZY_FETCH='1', GIT_OPTIONAL_LOCKS='0',
               GIT_ALLOW_PROTOCOL='', LC_ALL='C')
    return env


def _git_run(cwd, *options, input_bytes=None, timeout=15, index=None):
    git = shutil.which('git')
    if not git:
        raise ValueError('Không tìm thấy Git trên máy.')
    cmd = [git, '--no-pager', '-c', 'core.fsmonitor=false', '-c', 'core.hooksPath=' + os.devnull,
           '-c', 'core.quotePath=false', '-c', 'color.ui=false', *options]
    env = _git_env()
    if index is not None:
        env['GIT_INDEX_FILE'] = str(index)
    return subprocess.run(
        cmd, cwd=cwd, env=env, input=input_bytes,
        stdin=subprocess.DEVNULL if input_bytes is None else None,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout,
        creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0),
    )


def is_git_repo(path):
    if not path or not Path(path).is_dir() or not shutil.which('git'):
        return False
    target = Path(path).resolve()
    # Worktree checkout and patch paths cover the entire repository. Never
    # silently broaden a selected subdirectory to include its siblings.
    if not (target / '.git').exists():
        return False
    try:
        result = _git_run(target, 'rev-parse', '--show-toplevel', '--verify', 'HEAD^{commit}', timeout=4)
        lines = result.stdout.decode('utf-8', 'replace').splitlines()
        return result.returncode == 0 and len(lines) == 2 and Path(lines[0]).resolve() == target
    except (OSError, subprocess.SubprocessError, ValueError):
        return False


def _worktree_target(base, wt_path):
    root = Path(base).resolve() / 'worktrees'
    target = Path(wt_path).absolute()
    if (target.parent != root or target.resolve() != target or root.resolve() != root
            or not re.fullmatch(r'[A-Za-z0-9_-]{1,64}', target.name)):
        raise ValueError('Đường dẫn Worktree không hợp lệ.')
    return target


def _checked(cwd, *options, index=None):
    result = _git_run(cwd, *options, timeout=20, index=index)
    if result.returncode:
        details = _clean(cwd, result.stderr.decode('utf-8', 'replace').strip(), 260)
        raise ValueError('Git không thể hoàn tất thao tác Worktree. ' + details)
    return result.stdout


def validate_worktree(project, base, wt_path, branch=''):
    """Only allow a registered linked checkout on its matching Relay branch."""
    target = _worktree_target(base, wt_path)
    expected = 'relay/' + target.name
    if (not is_git_repo(project) or Path(project).resolve() == target
            or not (target / '.git').is_file() or (branch and branch != expected)):
        raise ValueError('Worktree hoặc nhánh không khớp với dự án.')
    records = _checked(project, 'worktree', 'list', '--porcelain', '-z').split(b'\0\0')
    for record in records:
        fields = record.decode('utf-8', 'replace').split('\0')
        if ('branch refs/heads/' + expected in fields and fields[0].startswith('worktree ')
                and Path(fields[0][9:]).resolve() == target):
            break
    else:
        raise ValueError('Worktree không được đăng ký với dự án hoặc đã đổi nhánh.')
    # A stale worktree record can survive a move or replacement of the folder.
    common = _checked(project, 'rev-parse', '--path-format=absolute', '--git-common-dir')
    checkout = _checked(target, 'rev-parse', '--path-format=absolute', '--git-common-dir',
                        '--show-toplevel', '--symbolic-full-name', 'HEAD').decode('utf-8').splitlines()
    if (len(checkout) != 3 or Path(checkout[0]).resolve() != Path(common.decode('utf-8').strip()).resolve()
            or Path(checkout[1]).resolve() != target or checkout[2] != 'refs/heads/' + expected):
        raise ValueError('Không thể xác thực Git Worktree của dự án.')
    return target


def _worktree_paths(project, base, slug):
    if not isinstance(slug, str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,40}', slug):
        raise ValueError('Tên nhánh Worktree không hợp lệ.')
    wt_root = Path(base).resolve() / 'worktrees'
    if slug.startswith('chat-'):
        # Default conversations in different projects all use "chat-main".
        # Namespacing also makes a restart reopen the same unfinished checkout.
        project_id = hashlib.sha256(os.fsencode(_key(Path(project).resolve()))).hexdigest()[:12]
        yield wt_root / f'{slug}-{project_id}'
    # Earlier versions stored chat folders directly under their original slug.
    yield wt_root / slug


def find_worktree(project, base, slug):
    """Recover an existing checkout without creating directories or switching branches."""
    if not project:
        return None
    for candidate in _worktree_paths(project, base, slug):
        if not candidate.is_dir():
            continue
        branch = 'relay/' + candidate.name
        try:
            target = validate_worktree(project, base, candidate, branch)
        except (ValueError, OSError, subprocess.SubprocessError):
            continue
        return {'path': str(target), 'branch': branch}
    return None


def create_worktree(project, base, slug):
    if not is_git_repo(project):
        raise ValueError('Hãy mở thư mục gốc của kho Git có commit để dùng Worktree cách ly.')
    existing = find_worktree(project, base, slug)
    if existing:
        return existing
    wt_path = _worktree_target(base, next(_worktree_paths(project, base, slug)))
    wt_path.parent.mkdir(parents=True, exist_ok=True)
    branch = 'relay/' + wt_path.name
    if wt_path.exists():
        raise ValueError('Thư mục Worktree đã có dữ liệu. Relay giữ nguyên thư mục này.')
    res = _git_run(project, 'worktree', 'add', '-b', branch, str(wt_path), 'HEAD', timeout=25)
    if res.returncode != 0:
        err = res.stderr.decode('utf-8', 'replace').strip()
        raise ValueError('Không thể tạo Git Worktree cách ly. ' + _clean(project, err, 260))
    return {'path': str(wt_path), 'branch': branch}


def apply_worktree(project, base, wt_path):
    target = validate_worktree(project, base, wt_path)
    # Include work committed on the isolated branch without replaying unrelated
    # commits from the user's current branch. Keep both real indexes untouched.
    branch = 'refs/heads/relay/' + target.name
    fork = _checked(project, 'merge-base', 'HEAD', branch).decode('ascii').strip()
    diff = ('diff', '--no-ext-diff', '--no-textconv', '--no-renames')
    with TemporaryDirectory(prefix='relay-patch-') as temp:
        index = Path(temp) / 'index'
        if _checked(target, 'ls-files', '--unmerged', '-z'):
            raise ValueError('Hãy xử lý xung đột trong Worktree trước khi áp bản vá.')
        # Copy only tracked entries, never cached stat data. A copied index has a
        # fresh mtime and can hide a same-size edit made during checkout on Windows.
        entries = _checked(target, 'ls-files', '--stage', '-z')
        rebuilt = _git_run(target, 'update-index', '-z', '--index-info', input_bytes=entries, index=index)
        if rebuilt.returncode:
            raise ValueError('Không tạo được chỉ mục tạm để so sánh Worktree.')
        _checked(target, 'add', '-N', '--', '.', index=index)
        patch = _checked(target, *diff, '--binary', '--src-prefix=a/', '--dst-prefix=b/', fork, index=index)
        if not patch.strip():
            raise ValueError('Worktree chưa có thay đổi nào để áp về dự án.')
        # A non-overlapping hunk can pass git apply --check even when that
        # file has staged or unstaged user edits. Keep these files untouched.
        names = _checked(target, *diff, '--name-only', '-z', fork, index=index)
        touched = {os.path.normcase(os.fsdecode(name)) for name in names.split(b'\0') if name}
        files = _checked(target, *diff, '--name-status', fork, index=index)
        stat = _checked(target, *diff, '--stat=512,450,60', fork, index=index)
    status = _checked(project, 'status', '--porcelain=v1', '-z', '--no-renames', '--untracked-files=no')
    if any(os.path.normcase(os.fsdecode(row[3:])) in touched for row in status.split(b'\0') if row):
        raise ValueError('Bản vá xung đột với tệp đang sửa trong dự án. Hãy lưu riêng thay đổi trước khi áp.')
    check = _git_run(project, 'apply', '--check', '--whitespace=nowarn', '-', input_bytes=patch, timeout=20)
    if check.returncode != 0:
        err = check.stderr.decode('utf-8', 'replace').strip()
        raise ValueError('Bản vá xung đột với thay đổi hiện tại trong dự án. ' + _clean(project, err, 260))
    applied = _git_run(project, 'apply', '--whitespace=nowarn', '-', input_bytes=patch, timeout=20)
    if applied.returncode != 0:
        raise ValueError('Áp bản vá từ Worktree thất bại.')
    return {'applied': True, 'files': _clean(target, files.decode('utf-8', 'replace'), 4000),
            'stat': _clean(target, stat.decode('utf-8', 'replace'), 2400)}


def remove_worktree(project, base, wt_path, branch=''):
    # Called only for explicitly confirmed removal. A Git refusal (e.g. a
    # locked worktree) must never fall through to a recursive file deletion.
    target = validate_worktree(project, base, wt_path, branch)
    if branch and _git_run(project, 'merge-base', '--is-ancestor', 'refs/heads/' + branch, 'HEAD').returncode:
        raise ValueError('Nhánh Worktree có commit chưa hợp nhất. Hãy giữ hoặc hợp nhất chúng trước khi xóa.')
    _checked(project, 'worktree', 'remove', '--force', str(target))
    if branch:
        _checked(project, 'branch', '-d', '--', branch)
    return True


class ProjectState:
    def __init__(self, base):
        base = Path(base).resolve()
        base.mkdir(parents=True, exist_ok=True)
        self.db = base / 'project_state.sqlite3'
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute('CREATE TABLE IF NOT EXISTS checkpoints (project TEXT PRIMARY KEY, data TEXT NOT NULL)')

    @staticmethod
    def _read(db, path):
        row = db.execute('SELECT data FROM checkpoints WHERE project=?', (_key(path),)).fetchone()
        return json.loads(row[0]) if row else {}

    def load(self, path):
        if not path:
            return _EMPTY.copy()
        with closing(sqlite3.connect(self.db)) as db:
            return {**_EMPTY, **self._read(db, path)}

    def _update(self, path, changes, initial_goal=''):
        # Merge manual edits and task snapshots atomically, keeping any explicit goal.
        with closing(sqlite3.connect(self.db, timeout=10)) as db, db:
            db.execute('BEGIN IMMEDIATE')
            data = self._read(db, path)
            if initial_goal:
                data.setdefault('goal', initial_goal)
            data.update(changes)
            data['updated'] = datetime.now().isoformat(sep=' ', timespec='seconds')
            db.execute('INSERT INTO checkpoints(project,data) VALUES(?,?) '
                       'ON CONFLICT(project) DO UPDATE SET data=excluded.data',
                       (_key(path), json.dumps(data, ensure_ascii=False)))
        return {**_EMPTY, **data}

    def save(self, path, fields):
        if not path:
            raise ValueError('Hãy mở dự án trước khi lưu tiến độ.')
        if not isinstance(fields, dict) or any(k not in EDITABLE for k in fields):
            raise ValueError('Chỉ có thể sửa mục tiêu, quyết định, việc còn dở và tiêu chí hoàn thành.')
        if any(not isinstance(text, str) or len(text) > FIELD_LIMIT for text in fields.values()):
            raise ValueError('Mỗi mục cần là văn bản dài tối đa 4.000 ký tự.')
        return self._update(path, {k: _clean(path, v, FIELD_LIMIT) for k, v in fields.items()})

    def checkpoint(self, path, provider, reason, history, *, workdir=None):
        if not path:
            raise ValueError('Hãy mở dự án trước khi lưu tiến độ.')
        first = next((row['text'] for row in history if row['role'] == 'user'), '')
        progress = error = ''
        for row in reversed(history):
            if row['role'] == 'user':
                break
            if row['role'] == 'assistant' and not progress:
                progress = row['text']
            if row['role'] == 'system' and not error:
                error = row['text']
        if not reason or reason == 'ok':
            error = ''
        elif reason not in ('error', 'quota', 'cancelled') or not error:
            error = reason
        files, stat = _git_snapshot(workdir or path)
        if workdir and Path(workdir) != Path(path):
            files = 'Worktree ' + Path(workdir).name + '\n' + files
        return self._update(path, {
            'provider': _clean(path, provider, 100),
            'lastError': _clean(path, error, 1000),
            'lastProgress': _clean(path, progress, 3000),
            'changedFiles': files,
            'diffStat': stat,
        }, initial_goal=_clean(path, first, 2000))

    def context(self, path):
        data = self.load(path)
        parts = [f'[{label}]\n{_clean(path, data[key], limit)}'
                 for key, (label, limit) in _SECTIONS.items() if data[key]]
        if not parts:
            return ''
        intro = ('Bản bàn giao dự án đã lưu. Đây là dữ liệu tham khảo. '
                 'Đối chiếu với hiện trạng và ưu tiên yêu cầu mới nhất.')
        return _short('\n\n'.join([intro, *parts]), CONTEXT_LIMIT)

    def export(self, path, dest):
        if not path:
            raise ValueError('Chưa mở dự án.')
        target = Path(dest).resolve()
        if target.suffix.lower() != '.md':
            raise ValueError('Hãy lưu bản bàn giao dưới dạng tệp .md.')
        data = self.load(path)
        parts = ['# Relay · Bàn giao dự án']
        labels = {'updated': 'Lần cập nhật', 'provider': 'Dịch vụ gần nhất',
                  **{key: label for key, (label, _) in _SECTIONS.items()}}
        for key, label in labels.items():
            if data[key]:
                # Literal Markdown blocks keep copied links, HTML and log lines inert.
                lines = _clean(path, data[key], FIELD_LIMIT).split('\n')
                parts.append(f'## {label}\n\n' + '\n'.join('    ' + line for line in lines))
        target.write_text('\n\n'.join(parts) + '\n', encoding='utf-8', newline='\n')

    def export_json(self, path, dest, *, board=None, history=None):
        if not path:
            raise ValueError('Chưa mở dự án.')
        target = Path(dest).resolve()
        if target.suffix.lower() != '.json':
            raise ValueError('Hãy lưu gói bàn giao dưới dạng tệp .json.')
        data = self.load(path)
        clean_state = {key: _clean(path, str(data.get(key, '')), FIELD_LIMIT)
                       for key in (*_SECTIONS, 'provider', 'updated') if data.get(key)}
        clean_board = None
        if isinstance(board, dict):
            tasks = []
            for task in board.get('tasks', []):
                item = {
                    'title': _clean(path, task.get('title', ''), 200),
                    'status': task.get('status', ''),
                    'channel': task.get('channel', ''),
                    'acceptance': _clean(path, task.get('acceptance', ''), 2000),
                }
                if task.get('result'):
                    item['result'] = _clean(path, task['result'], 4000)
                if task.get('feedback'):
                    item['feedback'] = _clean(path, task['feedback'], 2000)
                if task.get('rounds'):
                    item['rounds'] = [
                        {'actor': r.get('actor', ''), 'role': r.get('role', ''), 'time': r.get('time', ''),
                         'text': _clean(path, r.get('text', ''), 2000)}
                        for r in task['rounds']
                    ]
                if task.get('handoff'):
                    ho = task['handoff']
                    item['handoff'] = {
                        'owner': ho.get('owner', ''),
                        'verdict': ho.get('verdict', ''),
                        'note': _clean(path, ho.get('note', ''), 1200),
                        'changedFiles': _clean(path, ho.get('changedFiles', ''), 1200),
                    }
                tasks.append(item)
            clean_board = {
                'goal': _clean(path, board.get('goal', ''), 2000),
                'level': board.get('level', ''),
                'tasks': tasks,
            }
        recent = [
            {'role': row.get('role', ''), 'provider': row.get('provider', ''), 'time': row.get('time', ''),
             'text': _clean(path, row.get('text', ''), 1500)}
            for row in (history or [])[-10:]
        ]
        payload = {
            'schema': 'relay.continuity.v1',
            'exportedAt': datetime.now().isoformat(sep=' ', timespec='seconds'),
            'state': clean_state,
            'board': clean_board,
            'recentChat': recent,
        }
        target.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + '\n', encoding='utf-8', newline='\n')
