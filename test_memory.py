"""Tests use temporary directories and synthetic project files only."""
import concurrent.futures
from contextlib import closing
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from memory import COMPACT_TAG, LIMIT, Memory, redact


class TestMemory(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.a = self.root / "Thư mục đẹp"
        self.b = self.root / "other"
        self.a.mkdir()
        self.b.mkdir()
        self.m = Memory(self.root / "local")
        self.m.open(self.a)

    def test_order_persist_and_isolation(self):
        self.m.save_notes(self.a, "Ghi nhớ riêng")
        self.m.append(self.a, "user", "Tạo phần mềm")
        rid = self.m.append(self.a, "assistant", "Đang làm", "codex")
        self.m.open(self.b)
        self.m.update(rid, "Đã làm xong")
        self.m.append(self.b, "user", "Chào")
        m = Memory(self.root / "local")
        self.assertEqual(m.projects(), [str(self.b), str(self.a)])
        m.open(self.a)
        self.assertEqual(m.projects(), [str(self.a), str(self.b)])
        self.assertEqual(m.notes(self.b), "")
        self.assertNotIn("Ghi nhớ riêng", m.prompt(self.b))
        self.assertNotIn("Tạo phần mềm", m.prompt(self.b))
        item = m.history(self.a)[-1]
        self.assertEqual(set(item), {"text", "role", "provider", "time"})
        self.assertRegex(item['time'], r'^\d\d:\d\d$')
        self.assertEqual(item['text'], "Đã làm xong")
        self.assertEqual(item['provider'], "codex")
        m.export(self.a, self.root / "file.md")
        md = (self.root / "file.md").read_text(encoding="utf-8")
        self.assertIn("Ghi nhớ riêng", md)
        self.assertNotIn("Chào", md)
        self.assertLess(md.index("Tạo phần mềm"), md.index("Đã làm xong"))
        self.assertFalse(list(self.a.iterdir()))

    def test_concurrent_writers(self):
        def insert(i):
            row = self.m.append(self.a, "assistant", "?")
            self.m.update(row, str(i))
            return row
        with concurrent.futures.ThreadPoolExecutor(8) as threads:
            rows = list(threads.map(insert, range(80)))
        self.assertEqual(len(set(rows)), 80)
        self.assertEqual(sorted(int(r['text']) for r in self.m.history(self.a)), list(range(80)))

    @patch('memory._git_status', return_value='x'*4000)
    def test_prompt_limit(self, git):
        self.m.save_notes(self.a, "Ghi nhớ " + "n"*25000)
        self.m.append(self.a, 'user', 'Mục tiêu ' + '🎂'*12000)
        for i in range(20):
            self.m.append(self.a, 'assistant', str(i)*2000)
        self.m.append(self.a, 'user', 'Mới nhất')
        latest = "Yêu cầu cuối " + "ế"*19987
        self.m.append(self.a, 'user', latest)
        self.m.append(self.a, 'assistant', 'Đã sửa ' + 'b'*20000 + ' file A', 'codex')
        self.m.append(self.a, 'system', 'Hết hạn mức')
        prompt = self.m.prompt(self.a, handoff=True)
        self.assertLessEqual(len(prompt), 60000)
        for marker in ['Đã sửa', 'file A', 'Hết hạn mức', 'Ghi nhớ', 'Mục tiêu', 'Mới nhất', 'tiếp quản']:
            self.assertIn(marker, prompt)
        self.assertTrue(prompt.endswith(latest))

    def test_redaction(self):
        api = 'sk-proj-' + 'x'*45
        self.m.save_notes(self.a, f'OPENAI_API_KEY={api}')
        self.m.append(self.a, 'user', 'password="do not share"')
        self.m.append(self.a, 'assistant', 'Bearer somethingsensitive')
        self.m.append(self.a, 'user', 'print(1)\napi_key = os.getenv("KEY")')
        prompt = self.m.prompt(self.a)
        for s in [api, 'do not share', 'somethingsensitive']:
            self.assertNotIn(s, prompt)
        self.assertIn('api_key = os.getenv("KEY")', prompt)
        self.assertIn(api, self.m.notes(self.a))
        self.assertNotIn("example", redact("-----BEGIN PRIVATE KEY-----\nexample\n-----END PRIVATE KEY-----"))

    @unittest.skipUnless(shutil.which("git"), "Git unavailable")
    def test_git(self):
        import os
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith('GIT_')
               and k.upper() != 'META_MODEL_API_KEY'}
        subprocess.run([shutil.which('git'), 'init', '-q'], cwd=self.a, check=True, env=env)
        (self.a / 'mới.py').write_text('EXAMPLE_CONTENT')
        self.m.append(self.a, 'user', 'Hello')
        prompt = self.m.prompt(self.a)
        self.assertIn('mới.py', prompt)
        self.assertNotIn('EXAMPLE_CONTENT', prompt)

    def test_invalid(self):
        with self.assertRaises(ValueError):
            self.m.prompt(self.a)
        with self.assertRaises(ValueError):
            self.m.open(self.a / 'bad')
        with self.assertRaises(ValueError):
            self.m.export(self.a, self.m.db)

    def test_compaction_resets_prompt_window_and_preserves_history(self):
        self.m.append(self.a, 'user', 'Mục tiêu đầu tiên')
        self.m.append(self.a, 'assistant', 'Trả lời 1', 'Gemini')
        with self.assertRaises(ValueError):
            self.m.compact(self.a)
        self.m.append(self.a, 'user', 'Tin cũ không cần lặp token=secretOld12345')
        self.m.append(self.a, 'assistant', 'Kết luận cũ quan trọng', 'Codex')
        before = self.m.usage(self.a)
        self.assertEqual(before['messages'], 4)
        summary = self.m.compact(self.a)
        self.assertIn('[BẢN NÉN NGỮ CẢNH]', summary)
        self.assertNotIn('secretOld12345', summary)
        self.assertEqual(len(self.m.history(self.a)), 5)
        self.m.append(self.a, 'user', 'Câu hỏi sau khi nén')
        prompt = self.m.prompt(self.a)
        self.assertIn('[BẢN NÉN NGỮ CẢNH]', prompt)
        self.assertIn('Câu hỏi sau khi nén', prompt)
        self.assertNotIn('secretOld12345', prompt)
        self.assertEqual(self.m.usage(self.a)['messages'], 2)

    def test_legacy_direct_history_and_selected_conversation_survive_restart(self):
        base = self.root / 'local'
        with closing(sqlite3.connect(base / 'direct_chat.sqlite3')) as db:
            db.executescript("""
                CREATE TABLE projects (id TEXT PRIMARY KEY,path TEXT,opened INTEGER,notes TEXT DEFAULT '');
                CREATE TABLE messages (id INTEGER PRIMARY KEY,project TEXT,role TEXT,text TEXT,
                    provider TEXT DEFAULT '',created TEXT DEFAULT CURRENT_TIMESTAMP);
                INSERT INTO projects(id,path,opened) VALUES(':direct:', '', 0);
                INSERT INTO messages(project,role,text,created) VALUES
                    (':direct:', 'user', 'Hội thoại gốc', '2026-01-01 23:59:00'),
                    (':direct:', 'assistant', 'Đã lưu', '2026-01-02 00:03:00');
            """)
        direct = Memory(base, direct=True)
        self.assertEqual(direct.conversations(''), [dict(id='', title='Hội thoại gốc', count=2, time='00:03')])
        original = direct.history('')
        named = direct.new_conversation('')
        direct.append_exchange('', 'Hỏi riêng', 'Đáp riêng', 'Muse', conv=named)
        empty = direct.new_conversation('')
        self.assertEqual(Memory(base, direct=True).latest_conversation(''), empty)
        self.assertEqual(direct.select_conversation('', named), named)
        self.assertEqual(Memory(base, direct=True).latest_conversation(''), named)
        self.assertEqual(direct.select_conversation('', ''), '')
        reopened = Memory(base, direct=True)
        self.assertEqual(reopened.latest_conversation(''), '')
        self.assertEqual(reopened.history(''), original)
        self.assertEqual([c['id'] for c in reopened.conversations('')], ['', named, empty])
        reopened.delete_conversation('', '')
        self.assertEqual(reopened.latest_conversation(''), named)
        self.assertEqual(reopened.history('', named)[-1]['text'], 'Đáp riêng')

    def test_orphaned_and_cross_project_messages_are_rolled_back(self):
        self.m.open(self.b)
        cid = self.m.new_conversation(self.a)
        self.m.append(self.a, 'user', 'Chỉ thuộc A', conv=cid)
        other = self.m.new_conversation(self.b)
        for folder in (self.b, self.a):
            if folder == self.a:
                self.m.delete_conversation(self.a, cid)
            with self.assertRaises(ValueError):
                self.m.select_conversation(folder, cid)
            with self.assertRaises(ValueError):
                self.m.append(folder, 'assistant', 'Sai phạm vi', conv=cid)
            with self.assertRaises(ValueError):
                self.m.append_exchange(folder, 'Sai', 'Cũng sai', 'Muse', conv=cid)
            self.assertEqual(self.m.history(folder, cid), [])
        self.assertEqual(self.m.latest_conversation(self.b), other)
        self.assertEqual(self.m.latest_conversation(self.a), '')

    def test_compaction_retry_and_repeated_summary_preserve_full_archive(self):
        m = Memory(self.root / 'direct', direct=True)
        cid = m.new_conversation('')
        outside = m.new_conversation('')
        m.append_exchange('', 'Hội thoại khác', 'Không xuất kèm', 'Muse', conv=outside)
        archived = 'x' * 650 + 'NỘI DUNG LƯU TRỮ' + 'y' * 650
        m.append_exchange('', 'Mục tiêu gốc', archived, 'Gemini', conv=cid)
        m.append_exchange('', 'Câu hỏi cuối', 'Chọn màu xanh', 'Muse', conv=cid)
        original = m.history('', cid)
        summary = m.compact('', cid)
        m.append('', 'system', 'Thử lại ngay sau nén', conv=cid)
        prompt = m.prompt('', handoff=True, conv=cid)
        self.assertIn(summary, prompt)
        self.assertIn('Thử lại ngay sau nén', prompt)
        self.assertNotIn('NỘI DUNG LƯU TRỮ', prompt)
        self.assertTrue(prompt.endswith('Câu hỏi cuối'))
        m.append_exchange('', 'Tinh chỉnh', 'Đã sửa API_KEY=exampletokenvalue', 'Codex', conv=cid)
        second = m.compact('', cid)
        self.assertEqual(second.count(COMPACT_TAG), 1)
        for text in ('Mục tiêu gốc', 'Chọn màu xanh', 'Tinh chỉnh', 'Đã sửa'):
            self.assertIn(text, second)
        self.assertNotIn('exampletokenvalue', second)
        self.assertEqual(m.usage('', cid)['messages'], 1)
        m = Memory(self.root / 'direct', direct=True)
        self.assertEqual(m.history('', cid)[:4], original)
        self.assertEqual(m.latest_conversation(''), cid)
        m.append('', 'user', 'Tiếp tục', conv=cid)
        prompt = m.prompt('', conv=cid)
        self.assertEqual(prompt.count(COMPACT_TAG), 1)
        self.assertIn(second, prompt)
        self.assertNotIn('Hội thoại khác', prompt)
        dest = self.root / 'thread.md'
        m.export('', dest, conv=cid)
        exported = dest.read_text(encoding='utf-8')
        self.assertIn('NỘI DUNG LƯU TRỮ', exported)
        self.assertNotIn('Không xuất kèm', exported)
        self.assertEqual(m.usage('', outside)['messages'], 2)

    @patch('memory._git_status', return_value='g' * 4000)
    def test_compacted_prompt_with_full_context_keeps_summary_and_request(self, _):
        self.m.save_notes(self.a, 'n' * 12000)
        self.m.append_exchange(self.a, 'Mục tiêu dài ' + 'a' * 4000, 'b' * 3000, 'Gemini')
        self.m.append_exchange(self.a, 'Phần sau', 'c' * 3000, 'Gemini')
        summary = self.m.compact(self.a)
        current = 'd' * 20000
        self.m.append(self.a, 'user', current)
        prompt = self.m.prompt(self.a, handoff=True, read_only=True, checkpoint='e' * 6000,
                               skill_context='f' * 16000)
        self.assertLessEqual(len(prompt), LIMIT)
        self.assertIn(summary, prompt)
        self.assertTrue(prompt.endswith(current))

    def test_multiple_conversations_isolation_auto_title_and_delete(self):
        # Legacy default conversation ('') stays accessible alongside new ones.
        self.m.append(self.a, 'user', 'Hội thoại cũ ban đầu')
        c1 = self.m.new_conversation(self.a)
        c2 = self.m.new_conversation(self.a)
        self.m.append(self.a, 'user', 'Thiết kế API thanh toán mới', conv=c1)
        self.m.append(self.a, 'assistant', 'Đã phác thảo API', 'Gemini', conv=c1)
        self.m.append(self.a, 'user', 'Viết test đơn vị cho cache', conv=c2)
        self.assertEqual(len(self.m.history(self.a)), 1)
        self.assertEqual(len(self.m.history(self.a, conv=c1)), 2)
        self.assertEqual(len(self.m.history(self.a, conv=c2)), 1)
        self.assertNotIn('thanh toán', self.m.prompt(self.a, conv=c2))
        self.assertIn('cache', self.m.prompt(self.a, conv=c2))
        convs = self.m.conversations(self.a)
        by_id = {c['id']: c for c in convs}
        self.assertEqual(set(by_id), {'', c1, c2})
        self.assertIn('Thiết kế API', by_id[c1]['title'])
        self.assertEqual(by_id[c1]['count'], 2)
        self.assertIn('Hội thoại cũ', by_id['']['title'])
        self.m.delete_conversation(self.a, c1)
        self.assertFalse(self.m.has_conversation(self.a, c1))
        self.assertEqual(self.m.history(self.a, conv=c1), [])
        self.assertEqual(len(self.m.history(self.a, conv=c2)), 1)


if __name__ == '__main__':
    unittest.main()
