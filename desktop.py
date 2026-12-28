"""Narrow pywebview interface to the Relay desktop controller."""

import os
from pathlib import Path
from queue import Empty
import re
import shutil
import subprocess
from threading import Lock
import time

from webview import FileDialog

from memory import MASK, _short, redact
from providers import environment
import gemini_skills
import muse_mcp
import project_state
import relay_workflow as workflow

NEW_CONSOLE = getattr(subprocess, 'CREATE_NEW_CONSOLE', 0)


def _muse_cli():
    # Only the standalone interactive CLI. Never inspect its account or configuration.
    home = Path(os.environ.get('LOCALAPPDATA', Path.home())) / 'Programs' / 'muse'
    for name in ('muse.exe', 'muse.cmd'):
        if (home / name).is_file():
            return home / name
        found = shutil.which(name, path=os.environ.get('PATH', ''))
        if found and Path(found).is_absolute() and Path(found).parent != Path.cwd():
            return Path(found)
    return None


def _muse_bridge_launcher():
    local = os.environ.get('LOCALAPPDATA', '')
    if not local:
        return None
    candidate = Path(local) / 'RelayMuseBridge' / 'Start-MuseBridge.cmd'
    return candidate if candidate.is_file() else None


_SKIP_DIRS = frozenset({'.git', 'node_modules', '.venv', 'venv', '__pycache__', 'dist', 'build', '.preview', '.pytest_cache'})


def _mention_items(path, query=''):
    if not isinstance(query, str):
        raise ValueError('Từ khóa nhắc không hợp lệ.')
    term = query.strip().lower()
    items = []
    try:
        for s in gemini_skills.catalog(path, query):
            if s['id'] == 'global:rules':
                continue
            slug = s['id'].split(':')[-1]
            if not term or term in slug.lower() or term in s['name'].lower() or term in s['description'].lower():
                items.append(dict(kind='skill', value=slug, label=s['name'], sub=s['description'][:90]))
            if len(items) >= 10:
                break
    except Exception:
        pass
    if path and os.path.isdir(path):
        root = Path(path)
        files = []
        try:
            for entry in sorted(root.iterdir(), key=lambda p: (not p.is_dir(), p.name.casefold())):
                if entry.name in _SKIP_DIRS or entry.is_symlink():
                    continue
                rel = entry.name
                if not term or term in rel.lower():
                    files.append(dict(kind='dir' if entry.is_dir() else 'file', value=rel, label=rel,
                                      sub='Thư mục dự án' if entry.is_dir() else 'Tệp dự án'))
                if entry.is_dir():
                    try:
                        for sub in sorted(entry.iterdir(), key=lambda p: p.name.casefold()):
                            if sub.name in _SKIP_DIRS or sub.is_symlink():
                                continue
                            srel = f'{rel}/{sub.name}'
                            if not term or term in srel.lower():
                                files.append(dict(kind='dir' if sub.is_dir() else 'file', value=srel, label=srel,
                                                  sub='Thư mục' if sub.is_dir() else 'Tệp'))
                            if len(files) >= 15:
                                break
                    except OSError:
                        pass
                if len(files) >= 15:
                    break
        except OSError:
            pass
        items.extend(files[:15])
    return items


def _text(payload, key='text'):
    value = payload.get(key)
    if not isinstance(value, str):
        raise ValueError('Dữ liệu văn bản không hợp lệ.')
    return value


def _on_ui(window, callback):
    # The bridge runs on worker threads. WinForms dialogs and clipboard require STA.
    native = window.native
    if not native.InvokeRequired:
        return callback()
    from System import Action

    result = None
    error = None

    def invoke():
        nonlocal result, error
        try:
            result = callback()
        except Exception as exc:
            error = exc

    native.Invoke(Action(invoke))
    if error is not None:
        raise error
    return result


def _copy(text):
    from System.Windows.Forms import Clipboard

    Clipboard.SetText(text)
    return True


def _muse_preview(app, payload):
    # Never build this via Memory.prompt(), which also reads Git and other history.
    def clean(text):
        text = redact(text)
        for path in (app.path, str(Path.home())):
            if path and len(path) > 3:
                pattern = re.escape(path).replace(r'\\', r'[\\/]')
                text = re.sub(pattern, MASK, text, flags=re.IGNORECASE)
        return text

    prompt = clean(_text(payload))
    notes = clean(app.notes()) if app.path and payload.get('notes') is True else ''
    recent = app.history()[-6:] if payload.get('recent') is True else []
    if not notes and not recent:
        return prompt

    # Reserve room for headings and give every selected message a share of the budget.
    sections = ['## Ngữ cảnh tham khảo']
    budget = 11500
    if notes:
        notes = _short(notes, 5500 if recent else budget)
        sections.append('### Ghi chú dự án\n' + notes)
        budget -= len(notes)
    if recent:
        sections.append('### Hội thoại gần đây')
        for index, row in enumerate(recent):
            author = {'user': 'Bạn', 'system': 'Relay'}.get(row['role'], row['provider'] or 'Trợ lý')
            block = clean(f"[{author}]\n{row['text']}")
            block = _short(block, budget // (len(recent) - index))
            sections.append(block)
            budget -= len(block)
    sections.append('## Yêu cầu hiện tại\n' + prompt)
    return '\n\n'.join(sections)


class Bridge:
    """Only request and poll are exposed to the bundled page."""

    def __init__(self, app):
        self._app = app
        self._window = None
        self._lock = Lock()
        self._exchange = None
        self._waiting = False
        self._theme_path = app.base / 'theme.txt'
        self._theme = 'dark'
        try:
            if self._theme_path.read_text(encoding='utf-8').strip() == 'light':
                self._theme = 'light'
        except (OSError, UnicodeError):
            pass

    def _busy(self):
        # A very short task can finish before the browser receives its first reply.
        return self._exchange is not None or self._waiting or self._app.busy()

    def _state(self):
        app = self._app
        return dict(path=app.path, projects=app.projects(), messages=app.history(),
                    notes=app.notes(), settings=app.settings(), models=app.models(),
                    quotas=app.quotas(), busy=self._busy(), theme=self._theme,
                    readOnly=app.read_only(), leadWorker=app.lead_worker(),
                    autoSkills=app.auto_skills(), conversation=app.conversation(),
                    conversations=app.conversations(), execMode=app.exec_mode(),
                    hasGit=project_state.is_git_repo(app.path) if app.path else False)

    def _dialog(self, kind, **options):
        directory = self._app.path or str(Path.home())
        selected = _on_ui(self._window, lambda: self._window.create_file_dialog(
            kind, directory=directory, allow_multiple=False, **options))
        return selected[0] if selected else None

    def request(self, action, payload):
        try:
            if not isinstance(action, str) or not isinstance(payload, dict):
                raise ValueError('Yêu cầu không hợp lệ.')
            if action in ('mcp_send', 'mcp_status'):
                return {'ok': True, 'data': self._mcp_request(action, payload)}
            with self._lock:
                return {'ok': True, 'data': self._dispatch(action, payload)}
        except (ValueError, OSError) as exc:
            return {'ok': False, 'error': redact(str(exc))}
        except Exception as exc:
            return {'ok': False, 'error': 'Không thể thực hiện thao tác. ' + redact(str(exc))[:500]}

    def _check_conversation(self, payload):
        if ('path' in payload and payload['path'] != self._app.path) or (
                'conversation' in payload and payload['conversation'] != self._app.conversation()):
            raise ValueError('Dự án hoặc hội thoại đã thay đổi. Hãy kiểm tra lại bản nháp.')

    def _mcp_request(self, action, payload):
        with self._lock:
            if self._busy():
                raise ValueError('Đang có một tác vụ chạy.')
            if action == 'mcp_send':
                if payload.get('approved') is not True:
                    raise ValueError('Hãy xác nhận trước mỗi lần gửi sang Muse MCP.')
                if payload.get('path') != (self._app.path or ''):
                    raise ValueError('Dự án đã thay đổi. Hãy mở lại bản nháp.')
                self._check_conversation(payload)
                job = payload.get('job')
                if job is not None:
                    if not self._app.path or not isinstance(job, dict):
                        raise ValueError('Công việc không hợp lệ.')
                    _, _, task = workflow.current(self._app, job, ('sent',))
                    if task.get('channel') != 'web':
                        raise ValueError('Hãy giao công việc qua luồng Muse Bridge trước khi gửi.')
                text = _text(payload)
                if _muse_preview(self._app, {'text': text}) != text:
                    raise ValueError('Yêu cầu có đường dẫn riêng hoặc thông tin nhạy cảm. Hãy lược bỏ trước khi gửi.')
            self._exchange = exchange = muse_mcp.Exchange()
        # pywebview uses a thread per call. Leave the lock available to Stop and poll.
        started = time.monotonic()
        try:
            if action == 'mcp_status':
                res = muse_mcp.status(exchange)
                self._app.record_telemetry('muse_mcp', 'ok', (time.monotonic() - started) * 1000)
                return res
            answer = muse_mcp.send(text, exchange)
            exchange.check()
            self._app.record_telemetry('muse_mcp', 'ok', (time.monotonic() - started) * 1000)
            return {'answer': answer}
        except Exception as exc:
            self._app.record_telemetry('muse_mcp', 'error', (time.monotonic() - started) * 1000, str(exc))
            raise
        finally:
            with self._lock:
                self._exchange = None

    def _dispatch(self, action, payload):
        app = self._app
        if action in ('open', 'pick', 'direct', 'configure', 'notes', 'import', 'send', 'retry', 'muse_save',
                      'spark_config', 'save_state', 'export_state', 'export_json', 'muse_code', 'plan', 'review',
                      'codex_step', 'pair_run', 'task', 'task_web', 'task_code', 'task_export',
                      'read_only', 'lead_worker', 'auto_skills', 'exec_mode', 'compact',
                      'new_conversation', 'select_conversation', 'delete_conversation',
                      'worktree_apply', 'worktree_remove') and self._busy():
            raise ValueError('Đang có một tác vụ chạy.')
        if action in ('send', 'retry', 'muse_save', 'muse_preview', 'compact'):
            self._check_conversation(payload)
        if app.read_only() and action in ('worktree_apply', 'worktree_remove', 'task_code', 'muse_code'):
            raise ValueError('Đang ở chế độ Chỉ đọc. Hãy chọn chế độ Sửa tệp để tiếp tục.')
        if action in ('chat_worktree', 'chat_apply', 'chat_remove'):
            if self._busy():
                raise ValueError('Đang có một tác vụ chạy.')
            if not app.path or 'path' not in payload or 'conversation' not in payload:
                raise ValueError('Hãy mở hội thoại trong dự án.')
            self._check_conversation(payload)
            wt = app.chat_worktree()
            if action == 'chat_worktree':
                if not wt:
                    return None
                files, stat = project_state._git_snapshot(wt['path'])
                return dict(wt, files=files, stat=stat)
            if app.read_only():
                raise ValueError('Hãy tắt Chỉ đọc trước khi thay đổi Worktree.')
            if not wt or payload.get('branch') != wt['branch'] or payload.get('approved') is not True:
                raise ValueError('Hãy kiểm tra và xác nhận đúng nhánh của hội thoại.')
            if action == 'chat_apply':
                return project_state.apply_worktree(app.path, app.base, wt['path'])
            project_state.remove_worktree(app.path, app.base, wt['path'], wt['branch'])
            app._chat_worktrees.pop((app.path, app.conversation()), None)
            return True
        if action == 'direct':
            app.open_direct()
            return self._state()
        if not app.path and action in ('notes', 'import', 'project_state', 'save_state', 'export_state',
                                       'export_json', 'muse_code', 'plan', 'review', 'codex_step', 'pair_run', 'task',
                                       'task_web', 'task_code', 'task_export', 'task_preview', 'skills',
                                       'skill_text', 'worktree_apply', 'worktree_remove'):
            raise ValueError('Hãy mở thư mục dự án để dùng tính năng này.')
        if action == 'mcp_cancel':
            if self._exchange:
                self._exchange.cancel()
            return True
        if action == 'init':
            app.refresh()
            return self._state()
        if action in ('open', 'pick'):
            if action == 'open':
                path = _text(payload, 'path')
                if path not in app.projects():
                    raise ValueError('Hãy chọn thư mục bằng hộp thoại mở dự án.')
            else:
                path = self._dialog(FileDialog.FOLDER)
                if not path:
                    return None
            app.open(path)
            return self._state()
        if action == 'configure':
            app.configure(**payload)
            return app.settings()
        if action == 'read_only':
            return app.set_read_only(payload.get('enabled'))
        if action == 'lead_worker':
            return app.set_lead_worker(payload.get('enabled'))
        if action == 'auto_skills':
            return app.set_auto_skills(payload.get('enabled'))
        if action == 'match_skills':
            return gemini_skills.match(app.path, payload.get('query', ''))
        if action == 'conversations':
            return app.conversations()
        if action == 'new_conversation':
            app.new_conversation()
            return self._state()
        if action == 'select_conversation':
            app.select_conversation(_text(payload, 'id'))
            return self._state()
        if action == 'delete_conversation':
            app.delete_conversation(_text(payload, 'id'))
            return self._state()
        if action == 'exec_mode':
            app.set_exec_mode(_text(payload, 'mode'))
            return dict(execMode=app.exec_mode(), readOnly=app.read_only())
        if action == 'mentions':
            return _mention_items(app.path, payload.get('query', ''))
        if action == 'compact':
            return app.compact_context()
        if action == 'recipes':
            return app.board.recipes()
        if action == 'save_recipe':
            return app.board.save_recipe(payload)
        if action == 'delete_recipe':
            return app.board.delete_recipe(_text(payload, 'id'))
        if action == 'theme':
            theme = payload.get('theme')
            if theme not in ('dark', 'light'):
                raise ValueError('Chế độ giao diện không hợp lệ.')
            temp = self._theme_path.with_suffix('.tmp')
            temp.write_text(theme, encoding='utf-8')
            temp.replace(self._theme_path)
            self._theme = theme
            return theme
        if action == 'notes':
            app.save_notes(_text(payload))
            return app.notes()
        if action == 'import':
            path = self._dialog(FileDialog.OPEN, file_types=('Văn bản (*.md;*.txt)',))
            if not path:
                return None
            if Path(path).suffix.lower() not in ('.md', '.txt'):
                raise ValueError('Hãy chọn tệp .md hoặc .txt.')
            try:
                with open(path, encoding='utf-8-sig') as file:
                    text = file.read(12001)
            except UnicodeError:
                raise ValueError('Hãy chọn tệp văn bản mã hóa UTF-8.') from None
            if len(text) > 12000:
                raise ValueError('Ghi chú tối đa 12.000 ký tự. Hãy dán phần quan trọng nhất.')
            return text
        if action == 'export':
            if not app.history():
                raise ValueError('Chưa có cuộc trò chuyện để xuất.')
            name = (Path(app.path).name or 'Chat') if app.path else 'Chat trực tiếp'
            path = self._dialog(FileDialog.SAVE, save_filename=f'Relay - {name}.md',
                                file_types=('Markdown (*.md)',))
            if not path:
                return False
            if Path(path).suffix.lower() != '.md':
                raise ValueError('Hãy lưu cuộc trò chuyện dưới dạng tệp .md.')
            app.export(path)
            return True
        if action == 'refresh':
            app.refresh()
            return None
        if action == 'telemetry':
            return app.telemetry()
        if action == 'reset_circuit':
            return app.reset_circuit(payload.get('key'))
        if action == 'mcp_launch':
            launcher = _muse_bridge_launcher()
            if not launcher:
                raise ValueError('Chưa tìm thấy Start-MuseBridge.cmd trong %LOCALAPPDATA%\\RelayMuseBridge.')
            subprocess.Popen(['cmd.exe', '/c', str(launcher)], cwd=str(launcher.parent),
                             creationflags=NEW_CONSOLE)
            return True
        if action == 'spark_status':
            return app.spark.status()
        if action == 'spark_config':
            return app.spark.configure(payload.get('enabled'), payload.get('limitCents'))
        if action == 'board':
            if not app.path:
                return dict(board=None, hasCLI=False)
            return dict(board=app.board.get(app.path), hasCLI=bool(_muse_cli()),
                        hasGit=project_state.is_git_repo(app.path))
        if action in ('worktree_apply', 'worktree_remove'):
            board, idx, task = workflow.current(app, payload, ('pending', 'sent', 'review', 'done'))
            wt = (task.get('handoff') or {}).get('worktree')
            if not wt or not isinstance(wt, dict) or not wt.get('path'):
                raise ValueError('Công việc này không có Git Worktree đang mở.')
            if payload.get('approved') is not True or payload.get('branch') != wt.get('branch'):
                raise ValueError('Hãy xác nhận thao tác trên đúng nhánh Worktree.')
            if action == 'worktree_apply':
                return project_state.apply_worktree(app.path, app.base, wt['path'])
            project_state.remove_worktree(app.path, app.base, wt['path'], wt.get('branch', ''))
            return app.board.update(app.path, board['id'], idx, 'handoff', worktree=None)
        if action in ('plan', 'review', 'codex_step', 'pair_run'):
            workflow.start(app, action, payload)
            self._waiting = True
            return True
        if action == 'skills':
            return gemini_skills.catalog(app.path, payload.get('query', ''))
        if action == 'skill_text':
            return gemini_skills.instructions(app.path, payload.get('skills', []))
        if action == 'task':
            op = _text(payload, 'operation')
            fields = payload.get('fields', {})
            if op not in ('edit', 'approve', 'rework', 'reopen', 'result', 'round') or not isinstance(fields, dict):
                raise ValueError('Không hỗ trợ thao tác này.')
            if op == 'round' and fields.get('actor') not in ('muse', 'human'):
                raise ValueError('Chỉ có thể lưu thủ công vòng phản hồi từ Muse hoặc chỉ dẫn của bạn.')
            if op == 'result' and fields.get('fromRounds') is True and not str(fields.get('result', '')).strip():
                _, _, task = workflow.current(app, payload, ('sent',))
                fields = {'result': workflow.summarize_rounds(task)}
            return app.board.update(app.path, payload.get('id'), payload.get('index'), op, **fields)
        if action in ('task_web', 'task_code', 'task_export', 'task_preview'):
            channel = 'code' if action in ('task_code','task_export') or (action == 'task_preview' and payload.get('channel')=='code') else 'web'
            skills = gemini_skills.instructions(app.path, payload.get('skills', []))
            board, idx, text = workflow.assignment(app, payload, channel, skills)
            text = _muse_preview(app, {'text': text})
            if action == 'task_preview':
                return text
            if payload.get('preview', text) != text:
                raise ValueError('Nội dung đã thay đổi. Hãy xem lại trước khi giao việc.')
            if channel == 'code':
                cli = _muse_cli() if action == 'task_code' else None
                if action == 'task_code' and not cli:
                    raise ValueError('Không tìm thấy Muse Code trên máy.')
                dest = self._dialog(FileDialog.SAVE, save_filename='handoff.md', file_types=('Markdown (*.md)',))
                if not dest:
                    return None
                target = Path(dest).resolve()
                if target.suffix.lower() != '.md':
                    raise ValueError('Hãy chọn một tệp .md.')
                target.write_text(text + '\n', encoding='utf-8', newline='\n')
                if cli:
                    subprocess.Popen([str(cli)], cwd=app.path, env=environment(),
                                     creationflags=NEW_CONSOLE)
            updated = app.board.update(app.path, board['id'], idx, 'dispatch', channel=channel)
            return dict(board=updated, **({'text': text} if channel == 'web' else {'path': str(target)}))
        if action == 'project_state':
            fields = app.project_state.load(app.path)
            if app.path and not self._busy() and not fields['provider']:
                history = app.history()
                if history:
                    last = history[-1]
                    reason = 'ok' if last['role'] == 'assistant' else 'Chưa xác nhận hoàn thành.'
                    fields = app.project_state.checkpoint(app.path, last['provider'] or 'Relay', reason, history)
            return dict(fields=fields, hasCLI=bool(_muse_cli()))
        if action == 'save_state':
            return app.project_state.save(app.path, payload)
        if action == 'export_json':
            if not app.path:
                raise ValueError('Chưa mở dự án.')
            dest = self._dialog(FileDialog.SAVE, save_filename='relay-handoff.json', file_types=('JSON (*.json)',))
            if not dest:
                return None
            app.project_state.export_json(app.path, dest, board=app.board.get(app.path), history=app.history())
            return dest
        if action in ('export_state', 'muse_code'):
            if not app.path:
                raise ValueError('Chưa mở dự án.')
            cli = _muse_cli() if action == 'muse_code' else None
            if action == 'muse_code' and not cli:
                raise ValueError('Chưa tìm thấy Muse Code. Bạn vẫn có thể xuất tệp bàn giao.')
            dest = self._dialog(FileDialog.SAVE, save_filename='handoff.md', file_types=('Markdown (*.md)',))
            if not dest:
                return None
            app.project_state.export(app.path, dest)
            if cli:
                # The project is a working directory, never a shell argument. No prompt is submitted.
                subprocess.Popen([str(cli)], cwd=app.path, env=environment(),
                                 creationflags=NEW_CONSOLE)
            return dest
        if action == 'muse_preview':
            return _muse_preview(app, payload)
        if action == 'muse_save':
            if (app.path != _text(payload, 'path') or
                    (not app.path and payload.get('direct') is not True) or
                    (app.path and payload.get('direct') is True)):
                raise ValueError('Hãy mở đúng dự án trước khi lưu hội thoại Muse.')
            question = _text(payload, 'question')
            answer = _text(payload, 'answer')
            if not question.strip() or len(question) > 50000:
                raise ValueError('Hãy nhập câu hỏi dài tối đa 50.000 ký tự.')
            if not answer.strip() or len(answer) > 100000:
                raise ValueError('Hãy nhập câu trả lời dài tối đa 100.000 ký tự.')
            app.chat.append_exchange(app.path, question, answer, 'Muse', conv=app.conversation())
            history = app.history()
            if not app.path:
                return history
            try:
                app.project_state.checkpoint(app.path, 'Muse', 'ok', history)
            except Exception:
                # The exchange has already been committed. Don't invite a duplicate save.
                app.events.put(('error', 'Đã lưu hội thoại Muse nhưng chưa cập nhật được bản bàn giao.'))
            return history
        if action in ('send', 'retry'):
            if app.settings()['fallback'] and payload.get('approved') is not True:
                raise ValueError('Hãy xác nhận chia sẻ ngữ cảnh giữa các model.')
            if action == 'retry':
                if payload.get('confirmed') is not True:
                    raise ValueError('Hãy xác nhận thử lại yêu cầu.')
                app.retry(paid=payload.get('paid') is True)
            else:
                app.send(_text(payload), paid=payload.get('paid') is True)
            self._waiting = True
            return app.history()
        if action == 'stop':
            app.stop()
            return None
        if action == 'copy':
            text = _text(payload)
            return _on_ui(self._window, lambda: _copy(text))
        raise ValueError('Thao tác không được hỗ trợ.')

    def poll(self):
        # Never queue bridge callers behind an open modal file picker.
        if not self._lock.acquire(blocking=False):
            return []
        try:
            return self._drain()
        except Exception as exc:
            return [{'kind': 'error', 'data': redact(str(exc))[:500]}]
        finally:
            self._lock.release()

    def _drain(self):
        app = self._app
        batch = []
        last_stream = None
        for _ in range(240):
            try:
                kind, data = app.events.get_nowait()
            except Empty:
                break
            if kind == 'stream':
                last_stream = len(batch)
            elif kind in ('history', 'done'):
                last_stream = None
                if kind == 'done':
                    self._waiting = False
            batch.append((kind, data))

        history = None
        events = []
        for index, (kind, data) in enumerate(batch):
            if kind == 'stream' and index != last_stream:
                continue  # Each preview contains the entire response so far.
            if kind in ('history', 'done'):
                if history is None:
                    history = app.history()
                data = history
            elif kind == 'quota':
                data = {'quotas': app.quotas(), 'models': app.models()}
            events.append({'kind': kind, 'data': data})
        return events
