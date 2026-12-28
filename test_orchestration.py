"""Isolated planner parsing, project separation and atomic review transitions."""
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Barrier
import unittest

from orchestration import Board


GOAL = 'Hoàn thành tính năng 🧭'
TASK = dict(title='Mở dự án', instructions='Đọc mã.', acceptance='Nêu được điểm bắt đầu.')


def plan(count=2, **fields):
    return json.dumps({'tasks': [{**TASK, **fields}] * count}, ensure_ascii=False)


class TestBoard(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(TemporaryDirectory()))
        self.a, self.b = root / 'Dự án', root / 'Thử nghiệm'
        self.a.mkdir()
        self.b.mkdir()
        self.base = root / 'local'
        self.board = Board(self.base)
        self.first = self.board.create(self.a, GOAL, 'high', plan())
        self.id = self.first['id']

    def step(self, operation, index=0, **fields):
        return self.board.update(self.a, self.id, index, operation, **fields)['tasks'][index]

    def reject(self, operation, index=0, **fields):
        before = self.board.get(self.a)
        with self.assertRaises(ValueError):
            self.step(operation, index, **fields)
        self.assertEqual(self.board.get(self.a), before)

    def advance(self, index=0):
        self.step('dispatch', index, channel='web')
        self.step('result', index, result='Đã thực hiện.')
        self.step('approve', index)

    def test_persistence_and_isolation(self):
        self.assertIsNone(self.board.get(''))
        self.assertIsNone(self.board.get(self.b))
        self.assertTrue((self.base / 'orchestrator.sqlite3').is_file())
        self.assertEqual(Board(self.base).get(str(self.a)), self.first)
        second = self.board.create(self.b, 'Mục tiêu khác', 'medium', 'Làm riêng.')
        self.assertNotEqual(self.id, second['id'])
        self.assertEqual(second['level'], 'medium')
        self.assertEqual(second['tasks'][0]['instructions'], 'Làm riêng.')
        with self.assertRaises(ValueError):
            self.board.update(self.b, self.id, 0, 'dispatch', channel='web')
        with self.assertRaises(ValueError):
            self.board.clear(self.b, self.id)
        self.assertEqual(self.board.get(self.a), self.first)
        self.assertEqual(self.board.get(self.b), second)
        self.assertFalse(list(self.a.iterdir()) + list(self.b.iterdir()))

    def test_id_guards_replace_and_clear(self):
        new = self.board.create(self.a, GOAL, 'medium', plan(1))
        self.assertNotEqual(new['id'], self.id)
        self.reject('dispatch', channel='web')
        with self.assertRaises(ValueError):
            self.board.clear(self.a, self.id)
        self.assertEqual(self.board.get(self.a), new)
        self.board.clear(self.a, new['id'])
        self.assertIsNone(Board(self.base).get(self.a))
        with self.assertRaises(ValueError):
            self.board.clear(self.a, new['id'])
        with self.assertRaises(ValueError):
            self.board.create('', GOAL, 'high', plan())

    def test_fenced_plans_and_untrusted_fields(self):
        fenced = chr(96) * 3
        for fence, language in ((fenced, 'JSON'), ('~~~', 'json'), (fenced, '')):
            raw = plan(12, status='done', channel='web', result='Fabricated')
            saved = self.board.create(self.a, GOAL, 'high', f'{fence}{language}\r\n{raw}\r\n{fence}\n')
            self.assertEqual(saved['tasks'], [dict(TASK, status='pending', channel='', result='')] * 12)
        prose = '# Đề xuất\n\n1. Đọc mã.\n2. Kiểm tra giao diện.'
        for text in (prose, '~~~markdown\n' + prose + '\n~~~'):
            saved = self.board.create(self.a, GOAL, 'medium', text)
            self.assertEqual(len(saved['tasks']), 1)
            self.assertEqual(saved['tasks'][0]['instructions'], prose)
            self.assertTrue(saved['tasks'][0]['acceptance'])

    def test_bad_replacement_preserves_existing_plan(self):
        invalid = [None, '', ' ', 'x' * 12001, 'null', 'false', '1', '{}', '[]', '{"tasks": [',
                   '~~~json\nbroken\n~~~', '~~~json\n{}', '~~~\n\n~~~', '{"tasks":{}}',
                   '{"tasks":[1]}', '{"tasks":[{}]}', 'Plan\n{"tasks":[]}', plan(0), plan(13)]
        for key, length in [('title', 150), ('instructions', 12000), ('acceptance', 3000)]:
            invalid.extend(plan(1, **{key: value}) for value in (' ', None, False, 'a' * (length + 1)))
        for i, raw in enumerate(invalid):
            with self.subTest(i=i), self.assertRaises(ValueError):
                self.board.create(self.a, GOAL, 'high', raw)
        for goal, level in [('', 'high'), ('a' * 20001, 'medium'), (GOAL, 'low'), (GOAL, True)]:
            with self.assertRaises(ValueError):
                self.board.create(self.a, goal, level, plan())
        self.assertEqual(self.board.get(self.a), self.first)

    def test_validation_at_exact_limits(self):
        saved = self.board.create(self.a, 'g' * 20000, 'medium', plan(1, title='t' * 150,
                                 instructions='i' * 12000, acceptance='a' * 3000))
        self.id = saved['id']
        self.step('dispatch', channel='code')
        self.reject('result', result='x' * 50001)
        self.assertEqual(len(self.step('result', result='x' * 50000)['result']), 50000)

    def test_edit_and_invalid_operations(self):
        for index in (-1, 2, True, 0.0, None, '0'):
            self.reject('dispatch', index, channel='web')
        for fields in ({}, {'status': 'done'}, {'title': 'A', 'instructions': ''}, {'title': 'x' * 151}):
            self.reject('edit', **fields)
        self.reject('unknown')
        self.reject('dispatch', channel='invalid')
        self.reject('dispatch', channel='web', result='Shortcut')
        self.reject('result', result='Unauthorized')
        self.reject('approve')
        self.reject('reopen')
        self.reject('rework')
        edited = self.step('edit', title='Tên mới')
        self.assertEqual(edited['title'], 'Tên mới')
        self.assertEqual(edited['acceptance'], TASK['acceptance'])

    def test_dispatch_review_rework_and_reopen(self):
        self.reject('dispatch', 1, channel='code')
        self.assertEqual(self.step('dispatch', channel='web')['status'], 'sent')
        self.assertEqual(self.step('dispatch', channel='code')['channel'], 'code')
        self.reject('approve')
        self.reject('edit', title='Tên khác')
        self.reject('dispatch', 1, channel='web')
        self.assertEqual(self.step('rework')['status'], 'pending')
        self.step('dispatch', channel='web')
        for value in ('', '  ', 42):
            self.reject('result', result=value)
        self.assertEqual(self.step('result', result='Nháp 1')['status'], 'review')
        self.reject('result', result='Ghi đè')
        self.reject('dispatch', channel='code')
        self.reject('dispatch', 1, channel='web')
        pending = self.step('rework')
        self.assertEqual((pending['status'], pending['result'], pending['channel']), ('pending', 'Nháp 1', ''))
        self.advance()
        self.assertEqual(self.step('reopen')['result'], 'Đã thực hiện.')
        self.advance()
        self.step('dispatch', 1, channel='code')
        self.reject('reopen')
        self.step('result', 1, result='Hoàn tất')
        self.reject('reopen')
        self.assertEqual(self.step('approve', 1)['status'], 'done')
        self.reject('reopen')
        self.assertEqual(self.step('reopen', 1)['status'], 'pending')
        self.assertEqual(self.step('reopen')['status'], 'pending')

    def test_feedback_stays_with_the_reviewed_result(self):
        self.assertNotIn('feedback', self.first['tasks'][0])
        self.reject('feedback', feedback='Quá sớm')
        self.step('dispatch', channel='web')
        self.reject('feedback', feedback='Quá sớm')
        self.step('result', result='Bản đầu')
        for fields in ({}, {'feedback': ' '}, {'feedback': 1}, {'feedback': 'a' * 20001},
                       {'feedback': 'Thử', 'status': 'done'}):
            self.reject('feedback', **fields)
        feedback = 'a' * 20000
        reviewed = self.step('feedback', feedback=feedback)
        self.assertEqual(reviewed['status'], 'review')
        self.assertEqual(reviewed['feedback'], feedback)
        self.step('rework')
        pending = Board(self.base).get(self.a)['tasks'][0]
        self.assertEqual(pending['feedback'], feedback)
        self.assertEqual(pending['result'], 'Bản đầu')
        self.assertEqual(self.step('dispatch', channel='code')['feedback'], feedback)
        self.assertNotIn('feedback', self.step('result', result='Bản đã sửa'))
        self.step('approve')
        self.reject('feedback', feedback='Quá muộn')

    def test_only_one_concurrent_result_is_accepted(self):
        self.step('dispatch', channel='web')
        start = Barrier(2)

        def submit(text):
            second = Board(self.base)
            start.wait(timeout=3)
            try:
                second.update(self.a, self.id, 0, 'result', result=text)
                return text
            except ValueError:
                return None

        with ThreadPoolExecutor(max_workers=2) as pool:
            submitted = list(pool.map(submit, ['Kết quả A', 'Kết quả B']))
        saved = self.board.get(self.a)['tasks'][0]
        self.assertEqual(saved['status'], 'review')
        self.assertEqual([t for t in submitted if t is not None], [saved['result']])

    def test_rounds_append_limits_and_preserve(self):
        for bad in (
            {},
            {'actor': 'gemini', 'role': 'propose', 'text': 'hi'},
            {'actor': 'muse', 'role': 'unknown', 'text': 'hi'},
            {'actor': 'muse', 'role': 'propose', 'text': '   '},
            {'actor': 'codex', 'role': 'implement', 'text': 'x' * 30001},
        ):
            self.reject('round', **bad)
        r1 = self.step('round', actor='muse', role='propose', text='Đề xuất kiến trúc')
        self.assertEqual((r1['status'], r1['channel']), ('sent', 'web'))
        self.assertEqual(len(r1['rounds']), 1)
        r2 = self.step('round', actor='codex', role='implement', text='Đã sửa mã và chạy test')
        self.assertEqual((r2['status'], r2['channel']), ('sent', 'pair'))
        self.assertEqual(len(r2['rounds']), 2)
        for i in range(10):
            self.step('round', actor='muse' if i % 2 == 0 else 'codex', role='critique' if i % 2 == 0 else 'refine',
                      text=f'Vòng {i + 3}')
        self.reject('round', actor='muse', role='critique', text='Quá giới hạn 12 vòng')
        reviewed = self.step('result', result='Tổng hợp 12 vòng')
        self.assertEqual(reviewed['status'], 'review')
        self.assertEqual(len(reviewed['rounds']), 12)
        reworked = self.step('rework')
        self.assertEqual(len(reworked['rounds']), 12)

    def test_recipes_builtin_save_and_delete(self):
        initial = self.board.recipes()
        self.assertEqual(len(initial), 4)
        self.assertTrue(all(r['builtin'] for r in initial))
        with self.assertRaises(ValueError):
            self.board.delete_recipe(initial[0]['id'])
        with self.assertRaises(ValueError):
            self.board.save_recipe({'name': ' ', 'goal': 'x'})
        updated = self.board.save_recipe({
            'name': 'Mẫu kiểm thử nhanh',
            'goal': 'Chạy test toàn bộ API.',
            'level': 'medium',
            'lead': 'codex',
            'cycles': 1,
        })
        self.assertEqual(len(updated), 5)
        custom = [r for r in updated if not r['builtin']]
        self.assertEqual(len(custom), 1)
        self.assertEqual(Board(self.base).recipes(), updated)
        after_delete = self.board.delete_recipe(custom[0]['id'])
        self.assertEqual(len(after_delete), 4)


if __name__ == '__main__':
    unittest.main()
