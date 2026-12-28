"""Synthetic fixtures only. No live providers or real projects."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import project_state as ps
from project_state import EDITABLE, FIELD_LIMIT, ProjectState


class TestProjectState(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.base = self.root / 'store'
        self.a = self.root / 'Dự án thứ nhất'
        self.b = self.root / 'other'
        self.a.mkdir()
        self.b.mkdir()
        self.state = ProjectState(self.base)

    def test_isolation_persistence_and_validation(self):
        self.assertEqual(self.state.context(''), '')
        self.assertEqual(self.state.context(self.b), '')
        self.assertTrue(all(v == '' for v in self.state.load('').values()))
        self.state.save(self.a, dict(goal='Cải thiện tốc độ', decisions='Giữ API cũ'))
        data = self.state.save(self.a, dict(unfinished='Đo hiệu năng', criteria='Nhanh gấp đôi'))
        self.assertEqual(data['goal'], 'Cải thiện tốc độ')
        self.assertEqual(data, ProjectState(self.base).load(self.a))
        self.assertEqual(self.state.load(self.b)['goal'], '')
        self.assertNotIn('hiệu năng', self.state.context(self.b))
        self.assertFalse(list(self.a.iterdir()))
        for bad in [dict(provider='X'), dict(goal=5), dict(lastError='Y'), None,
                    dict(criteria='a' * (FIELD_LIMIT+1)), dict(goal='new', updated='')]:
            with self.assertRaises(ValueError):
                self.state.save(self.a, bad)
        self.assertEqual(data, self.state.load(self.a))
        with self.assertRaises(ValueError):
            self.state.save('', dict(goal='x'))

    @patch('project_state.shutil.which', return_value=None)
    def test_checkpoint_progress_and_task_boundaries(self, _):
        history = [{'role': 'user', 'text': 'Xây ứng dụng'},
                   {'role': 'assistant', 'text': 'Xong bước cũ'},
                   {'role': 'user', 'text': 'Thêm tính năng'},
                   {'role': 'assistant', 'text': 'Vừa thêm tệp A'},
                   {'role': 'system', 'text': 'Đã hết hạn mức'}]
        data = self.state.checkpoint(self.a, 'First', 'quota', history)
        self.assertEqual(data['goal'], 'Xây ứng dụng')
        self.assertEqual(data['lastProgress'], 'Vừa thêm tệp A')
        self.assertEqual(data['lastError'], 'Đã hết hạn mức')
        self.assertTrue(data['updated'])
        self.assertEqual(data['provider'], 'First')
        self.assertNotIn('Xong bước cũ', self.state.context(self.a))
        self.state.save(self.a, {'goal': 'Mục tiêu khác', 'criteria': 'Đo hiệu năng'})
        history.append({'role':'user','text':'Nhiệm vụ mới'})
        data = self.state.checkpoint(self.a, 'Next', 'ok', history)
        self.assertEqual(data['goal'], 'Mục tiêu khác')
        self.assertEqual(data['criteria'], 'Đo hiệu năng')
        self.assertEqual(data['lastError'], '')
        self.assertEqual(data['lastProgress'], '')
        self.assertEqual(data['provider'], 'Next')
        self.assertFalse(list(self.a.iterdir()))

    def test_redaction_export_and_non_git(self):
        api = 'sk-proj-' + 'X'*34
        text = ('Tác vụ\n' + api + '\npassword="private sample"\nAuthorization: Bearer sensitive123\n'
                'Cookie: privateSession=xyz; prefs=privateCode\nhttps://fixture:privatePass@example.org\n'
                'token=zq9\n' + str(self.a) + '\n-----BEGIN PRIVATE KEY-----\nprivateBody\n'
                '-----END PRIVATE KEY-----\ndiff --git a/a b/a\n+privatePatch')
        self.state.save(self.a, {'decisions': text, 'unfinished': '<img src="example">'})
        history = [{'role':'user', 'text':text}, {'role':'assistant', 'text':text}]
        data = self.state.checkpoint(self.a, 'Provider', 'password="errorText"', history)
        self.assertIn('Git', data['changedFiles'])
        self.assertFalse(data['diffStat'])
        dest = self.root / 'Bàn giao.md'
        with patch('project_state.subprocess.run', side_effect=AssertionError('unexpected command')):
            self.state.export(self.a, dest)
            context = self.state.context(self.a)
        md = dest.read_text(encoding='utf-8')
        self.assertIn('    <img', md)
        for result in [md, context, str(self.state.load(self.a))]:
            self.assertIn('Tác vụ', result)
            self.assertIn('[đã ẩn]', result)
            for secret in [api, 'private sample', 'sensitive123', 'privateSession', 'privateCode',
                           'privatePass', 'zq9', self.a.name, 'privateBody', 'privatePatch', 'errorText']:
                self.assertNotIn(secret, result)
        with self.assertRaises(ValueError):
            self.state.export(self.a, self.state.db)
        self.assertEqual(self.state.load(self.a), data)
        self.assertFalse(list(self.a.iterdir()))

    @patch('project_state._git_snapshot', return_value=('M a.py\n'*500, ' b.py | 10 +\n'*180))
    def test_size_budget(self, _):
        fields = {name: name + ('x' * 3950) + 'end_' + name for name in EDITABLE}
        self.state.save(self.a, fields)
        history = [{'role':'user', 'text':'task' * 8000},
                   {'role':'assistant', 'text': 'Làm ' + 'y'*50000 + ' cuối'}]
        data = self.state.checkpoint(self.a, 'Other', 'Lỗi ' + 'z'*2000, history)
        self.assertLessEqual(len(data['lastProgress']), 3000)
        self.assertLessEqual(len(data['lastError']), 1000)
        text = self.state.context(self.a)
        self.assertLessEqual(len(text), 6000)
        for marker in (*EDITABLE, 'Làm ', ' cuối', 'Lỗi ', 'M a.py', 'b.py | 10 +'):
            self.assertIn(marker, text)

    @unittest.skipUnless(shutil.which('git'), 'Git unavailable')
    def test_scoped_git_snapshot(self):
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith('GIT_')}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM='1')
        def git(*args):
            subprocess.run([shutil.which('git'), '-c', 'core.hooksPath=' + os.devnull,
                            '-c', 'user.name=Fixture', '-c', 'user.email=test@example.org', *args],
                           check=True, cwd=self.a, env=env, capture_output=True)
        git('init', '-q')
        sub = self.a / 'inside'
        sub.mkdir()
        (sub / 'app.py').write_text('BEFORE\n', encoding='utf-8')
        git('add', '.')
        git('commit', '-qm', 'fixture')
        (sub / 'app.py').write_text('NEVER_COPY_PATCH\n', encoding='utf-8')
        (sub / 'new.txt').write_text('NEVER_COPY_STAGED\n', encoding='utf-8')
        git('add', 'inside/new.txt')
        (self.a / 'outside.txt').write_text('OUTSIDE', encoding='utf-8')
        (sub / 'folder').mkdir()
        (sub / 'folder' / 'mới.py').write_text('NEVER_COPY_UNTRACKED', encoding='utf-8')
        private = 'sk-' + 'X'*40
        (sub / private).touch()
        index = self.a / '.git' / 'index'
        initial = index.read_bytes()
        with patch.dict(os.environ, {'GIT_DIR': str(self.b)}):
            data = self.state.checkpoint(sub, 'Local', '', [])
        self.assertEqual(initial, index.read_bytes())
        self.assertIn('app.py', data['changedFiles'])
        self.assertIn('new.txt', data['changedFiles'])
        self.assertIn('folder/mới.py', data['changedFiles'])
        self.assertIn('[đã ẩn]', data['changedFiles'])
        for name in ('app.py', 'new.txt'):
            self.assertIn(name, data['diffStat'])
        self.assertNotIn('mới.py', data['diffStat'])
        for forbidden in ('NEVER_COPY', 'outside.txt', 'BEFORE', private):
            self.assertNotIn(forbidden, str(data))

    @unittest.skipUnless(shutil.which('git'), 'Git unavailable')
    def test_worktree_create_apply_and_remove(self):
        git = shutil.which('git')
        env = ps._git_env()
        repo = self.root / 'wt-repo'
        repo.mkdir()
        subprocess.run([git, 'init', '-q'], cwd=repo, check=True, env=env)
        subprocess.run([git, 'config', 'user.email', 'test@example.com'], cwd=repo, check=True, env=env)
        subprocess.run([git, 'config', 'user.name', 'Test'], cwd=repo, check=True, env=env)
        (repo / 'app.py').write_text('x = 1\n', encoding='utf-8')
        subprocess.run([git, 'add', 'app.py'], cwd=repo, check=True, env=env)
        subprocess.run([git, 'commit', '-q', '-m', 'init'], cwd=repo, check=True, env=env)
        self.assertTrue(ps.is_git_repo(repo))
        wt = ps.create_worktree(str(repo), self.base, 't1-sample')
        wt_path = Path(wt['path'])
        self.assertTrue(wt_path.is_dir())
        (wt_path / 'app.py').write_text('x = 2\n', encoding='utf-8')
        (wt_path / 'extra.txt').write_text('new file\n', encoding='utf-8')
        # Main repo must remain untouched before explicit apply.
        self.assertEqual((repo / 'app.py').read_text(encoding='utf-8'), 'x = 1\n')
        self.assertFalse((repo / 'extra.txt').exists())
        applied = ps.apply_worktree(str(repo), self.base, wt['path'])
        self.assertTrue(applied['applied'])
        self.assertEqual((repo / 'app.py').read_text(encoding='utf-8'), 'x = 2\n')
        self.assertEqual((repo / 'extra.txt').read_text(encoding='utf-8'), 'new file\n')
        self.assertTrue(ps.remove_worktree(str(repo), self.base, wt['path'], wt['branch']))
        self.assertFalse(wt_path.exists())

    def test_export_continuity_json_scrubs_secrets_and_includes_board(self):
        import json
        self.state.save(self.a, {'goal': 'Mục tiêu ' + str(self.a) + ' token=secretJson12345'})
        target = self.root / 'continuity.json'
        board = {'goal': 'Kế hoạch mẫu', 'level': 'high', 'tasks': [
            {'title': 'Việc 1', 'status': 'sent', 'channel': 'pair', 'acceptance': 'Pass',
             'rounds': [{'actor': 'muse', 'role': 'propose', 'time': '10:00', 'text': 'password="hiddenSecret"'}],
             'handoff': {'owner': 'codex', 'verdict': 'refine', 'note': 'Sửa parser', 'changedFiles': 'M a.py'}},
        ]}
        self.state.export_json(self.a, target, board=board, history=[{'role': 'user', 'provider': '', 'time': '10:00', 'text': 'Hi'}])
        raw = target.read_text(encoding='utf-8')
        parsed = json.loads(raw)
        self.assertEqual(parsed['schema'], 'relay.continuity.v1')
        self.assertEqual(parsed['board']['tasks'][0]['handoff']['owner'], 'codex')
        self.assertNotIn('secretJson12345', raw)
        self.assertNotIn('hiddenSecret', raw)
        self.assertNotIn(str(self.a), raw)


@unittest.skipUnless(shutil.which('git'), 'Git unavailable')
class TestWorktreeSafety(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.base = self.root / 'store'
        self.repo = self.root / 'Dự án thử'
        self.initial = ''.join(f'line {n}\n' for n in range(20))
        self.make_repo(self.repo)

    def git(self, folder, *args):
        result = ps._git_run(folder, '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.com',
                             '-c', 'commit.gpgSign=false', *args)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout.decode('utf-8').strip()

    def make_repo(self, folder):
        folder.mkdir()
        self.git(folder, 'init', '-q')
        (folder / 'app.txt').write_text(self.initial, encoding='utf-8')
        (folder / 'other.txt').write_text('initial\n', encoding='utf-8')
        self.git(folder, 'add', '.')
        self.git(folder, 'commit', '-qm', 'baseline')

    def test_preserved_timestamp_and_same_size_edit_is_not_omitted(self):
        wt = ps.create_worktree(self.repo, self.base, 'chat-main')
        changed = Path(wt['path']) / 'other.txt'
        previous = changed.stat()
        changed.write_bytes(changed.read_bytes().replace(b'initial', b'updated'))
        os.utime(changed, ns=(previous.st_atime_ns, previous.st_mtime_ns))
        self.assertEqual(changed.stat().st_size, previous.st_size)
        (changed.parent / 'extra.txt').write_text('extra', encoding='utf-8')
        ps.apply_worktree(self.repo, self.base, wt['path'])
        self.assertEqual((self.repo / 'other.txt').read_text(encoding='utf-8'), 'updated\n')
        self.assertTrue((self.repo / 'extra.txt').is_file())

    def test_chat_switch_restart_apply_and_remove(self):
        from relay import App
        from providers import Result
        from desktop import Bridge
        calls = []
        def work(key, model, prompt, folder, cancel, emit):
            calls.append(folder)
            (Path(folder) / 'draft.txt').write_text('isolated', encoding='utf-8')
            return Result('ok', 'Xong')
        app = App(self.base, runner=work, online=False)
        app.open(self.repo)
        app.set_exec_mode('worktree')
        app.send('Thêm bản nháp')
        app.worker.join(12)
        self.assertFalse(app.busy())
        self.assertEqual(app.history()[-1]['text'], 'Xong')
        self.assertNotEqual(Path(calls[0]), self.repo)
        self.assertFalse((self.repo / 'draft.txt').exists())
        self.assertIn('draft.txt', app.project_state.load(app.path)['changedFiles'])
        app.new_conversation()
        self.assertEqual(app.exec_mode(), 'local')
        app.select_conversation('')
        reopened = App(self.base, runner=work, online=False)
        reopened.open(self.repo)
        self.assertEqual(reopened.exec_mode(), 'worktree')
        api = Bridge(reopened)
        ref = dict(path=reopened.path, conversation='')
        wt = api.request('chat_worktree', ref)['data']
        self.assertEqual(wt['path'], calls[0])
        ref.update(branch=wt['branch'])
        self.assertFalse(api.request('chat_apply', ref)['ok'])
        self.assertFalse(api.request('delete_conversation', dict(id=''))['ok'])
        ref.update(approved=True)
        reopened.set_read_only(True)
        self.assertFalse(api.request('chat_apply', ref)['ok'])
        reopened.set_read_only(False)
        self.assertTrue(api.request('chat_apply', ref)['ok'])
        self.assertEqual((self.repo / 'draft.txt').read_text(encoding='utf-8'), 'isolated')
        self.assertFalse(api.request('chat_remove', dict(ref, conversation='other'))['ok'])
        self.assertTrue(api.request('chat_remove', ref)['ok'])
        self.assertFalse(Path(wt['path']).exists())

    def test_restart_recovers_per_project_without_replacing_dirty_chat(self):
        self.assertIsNone(ps.find_worktree(self.repo, self.base, 'chat-main'))
        self.assertFalse(self.base.exists())
        one = ps.create_worktree(self.repo, self.base, 'chat-main')
        draft = Path(one['path']) / 'untracked.md'
        draft.write_text('unfinished', encoding='utf-8')
        two_repo = self.root / 'two'
        self.make_repo(two_repo)
        two = ps.create_worktree(two_repo, self.base, 'chat-main')
        self.assertNotEqual(one['path'], two['path'])
        self.assertEqual(ps.find_worktree(two_repo, self.base, 'chat-main'), two)
        self.assertEqual(ps.find_worktree(self.repo, self.base, 'chat-main'), one)
        self.assertEqual(ps.create_worktree(self.repo, self.base, 'chat-main'), one)
        self.assertEqual(draft.read_text(encoding='utf-8'), 'unfinished')

    def test_legacy_chat_and_wrong_repository(self):
        legacy = self.base / 'worktrees/chat-main'
        self.git(self.repo, 'worktree', 'add', '-b', 'relay/chat-main', str(legacy), 'HEAD')
        wanted = dict(path=str(legacy), branch='relay/chat-main')
        self.assertEqual(ps.find_worktree(self.repo, self.base, 'chat-main'), wanted)
        other = self.root / 'other'
        self.make_repo(other)
        self.assertIsNone(ps.find_worktree(other, self.base, 'chat-main'))
        with self.assertRaises(ValueError):
            ps.apply_worktree(other, self.base, legacy)
        with self.assertRaises(ValueError):
            ps.remove_worktree(other, self.base, legacy, wanted['branch'])
        self.assertTrue((legacy / 'app.txt').is_file())

    def test_unregistered_directory_and_subfolder_are_never_used(self):
        foreign = self.base / 'worktrees/task'
        foreign.mkdir(parents=True)
        doc = foreign / 'draft.txt'
        doc.write_text('user data', encoding='utf-8')
        with self.assertRaises(ValueError):
            ps.create_worktree(self.repo, self.base, 'task')
        with self.assertRaises(ValueError):
            ps.remove_worktree(self.repo, self.base, foreign, 'relay/task')
        self.assertEqual(doc.read_text(encoding='utf-8'), 'user data')
        subdir = self.repo / 'subdir'
        subdir.mkdir()
        self.assertFalse(ps.is_git_repo(subdir))
        with self.assertRaises(ValueError):
            ps.create_worktree(subdir, self.base, 'sub')

    def test_locked_worktree_and_mismatched_branch_are_not_deleted(self):
        wt = ps.create_worktree(self.repo, self.base, 'task')
        draft = Path(wt['path']) / 'unfinished.txt'
        draft.write_text('unfinished', encoding='utf-8')
        self.git(self.repo, 'branch', 'relay/other')
        with self.assertRaises(ValueError):
            ps.remove_worktree(self.repo, self.base, wt['path'], 'relay/other')
        self.git(self.repo, 'worktree', 'lock', wt['path'])
        with self.assertRaises(ValueError):
            ps.remove_worktree(self.repo, self.base, wt['path'], wt['branch'])
        self.assertEqual(draft.read_text(encoding='utf-8'), 'unfinished')
        self.assertEqual(self.git(self.repo, 'rev-parse', 'relay/other'), self.git(self.repo, 'rev-parse', 'HEAD'))

    def test_changed_branch_is_never_reused_or_removed(self):
        wt = ps.create_worktree(self.repo, self.base, 'task')
        self.git(wt['path'], 'checkout', '-qb', 'user-edits')
        self.assertIsNone(ps.find_worktree(self.repo, self.base, 'task'))
        with self.assertRaises(ValueError):
            ps.create_worktree(self.repo, self.base, 'task')
        with self.assertRaises(ValueError):
            ps.remove_worktree(self.repo, self.base, wt['path'], wt['branch'])
        self.assertEqual(self.git(wt['path'], 'branch', '--show-current'), 'user-edits')

    def test_new_file_collision_preserves_untracked_project_data(self):
        wt = ps.create_worktree(self.repo, self.base, 'task')
        work = Path(wt['path'])
        (work / 'app.txt').write_text('worker\n', encoding='utf-8')
        (work / 'new.txt').write_text('worker\n', encoding='utf-8')
        (self.repo / 'new.txt').write_text('user\n', encoding='utf-8')
        with self.assertRaisesRegex(ValueError, 'xung đột'):
            ps.apply_worktree(self.repo, self.base, work)
        self.assertEqual((self.repo / 'app.txt').read_text(encoding='utf-8'), self.initial)
        self.assertEqual((self.repo / 'new.txt').read_text(encoding='utf-8'), 'user\n')

    def test_committed_and_new_changes_survive_apply_and_indexes_are_preserved(self):
        wt = ps.create_worktree(self.repo, self.base, 'task')
        work = Path(wt['path'])
        (work / 'app.txt').write_text('committed\n', encoding='utf-8')
        self.git(work, 'commit', '-qam', 'worker commit')
        (work / 'new.bin').write_bytes(b'\x00\x01\x02')
        (self.repo / 'other.txt').write_text('user staged\n', encoding='utf-8')
        self.git(self.repo, 'add', 'other.txt')
        (self.repo / 'other.txt').write_text('user unstaged\n', encoding='utf-8')
        indexes = [Path(self.git(folder, 'rev-parse', '--path-format=absolute', '--git-path', 'index'))
                   for folder in (self.repo, work)]
        before = [path.read_bytes() for path in indexes]
        applied = ps.apply_worktree(self.repo, self.base, work)
        self.assertIn('app.txt', applied['files'])
        self.assertIn('new.bin', applied['stat'])
        self.assertEqual((self.repo / 'app.txt').read_text(encoding='utf-8'), 'committed\n')
        self.assertEqual((self.repo / 'new.bin').read_bytes(), b'\x00\x01\x02')
        self.assertEqual((self.repo / 'other.txt').read_text(encoding='utf-8'), 'user unstaged\n')
        self.assertEqual(before, [path.read_bytes() for path in indexes])
        with self.assertRaisesRegex(ValueError, 'commit'):
            ps.remove_worktree(self.repo, self.base, work, wt['branch'])
        self.assertTrue(work.is_dir())

    def test_dirty_same_file_blocks_entire_patch_even_for_separate_hunks(self):
        wt = ps.create_worktree(self.repo, self.base, 'task')
        work = Path(wt['path'])
        (work / 'app.txt').write_text(self.initial.replace('line 19', 'worker'), encoding='utf-8')
        (work / 'new.txt').write_text('worker', encoding='utf-8')
        local = self.repo / 'app.txt'
        local.write_text(self.initial.replace('line 0', 'user'), encoding='utf-8')
        for staged in (False, True):
            if staged:
                self.git(self.repo, 'add', 'app.txt')
            with self.assertRaisesRegex(ValueError, 'xung đột'):
                ps.apply_worktree(self.repo, self.base, work)
            self.assertEqual(local.read_text(encoding='utf-8'), self.initial.replace('line 0', 'user'))
            self.assertFalse((self.repo / 'new.txt').exists())


if __name__ == '__main__':
    unittest.main()
