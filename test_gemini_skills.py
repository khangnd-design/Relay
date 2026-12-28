"""Local metadata, selection and sanitization tests for the Gemini catalog."""
import json
import os
from pathlib import Path
import stat
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import gemini_skills as skills


class TestSkills(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.home = root / 'User'
        self.config = self.home / '.gemini/config'
        self.skills = self.config / 'skills'
        self.project = self.home / 'Dự án mẫu'
        self.project.mkdir(parents=True)
        self.enterContext(patch('gemini_skills.Path.home', return_value=self.home))

    def add(self, slug, body='Use this reference.', *, root=None, description='Local guidance'):
        text = f'---\nname: "{slug}"\ndescription: {description}\n---\n{body}'
        path = (root or self.skills) / slug / 'SKILL.md'
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding='utf-8-sig')
        return path

    def suggested(self, query):
        return [item['id'] for item in skills.catalog(self.project, query) if item['suggested']]

    def test_all_roots_and_rules(self):
        roots = [self.skills, self.home / '.gemini/skills', self.home / '.gemini/antigravity/skills',
                 self.project / '.agent/skills', self.project / '.agents/skills']
        for i, root in enumerate(roots):
            self.add('sample', body=f'Body marker #{i}', root=root)
        (self.config / 'GEMINI.md').write_text('Global marker', encoding='utf-8')
        items = skills.catalog(self.project)
        ids = [item['id'] for item in items]
        self.assertEqual(ids, ['sample', 'user:sample', 'antigravity:sample', 'agent:sample',
                               'agents:sample', 'global:rules'])
        self.assertEqual(len(skills.catalog()), 4)
        self.assertNotIn('marker', json.dumps(items))
        self.assertTrue(all(set(item) == {'id', 'name', 'description', 'size', 'suggested'} for item in items))
        self.assertFalse(any(item['suggested'] for item in items))
        result = skills.instructions(self.project, ids)
        self.assertIn('Global marker', result)
        for i in range(5):
            self.assertEqual(result.count(f'Body marker #{i}'), 1)
        self.assertIn('## sample', result)
        self.assertEqual(skills.instructions('', []), '')

    def test_metadata_multiline_no_execution(self):
        marker = self.project / 'forbidden.txt'
        body = f'python -c "open({str(marker)!r},w)"'
        path = self.add('new-addon', body=body, description='>-\n  First line\n  second line\nlicense: Z')
        item, = skills.catalog(self.project)
        self.assertEqual(item['description'], 'First line second line')
        self.assertEqual(item['size'], path.stat().st_size)
        self.assertEqual(item['name'], 'new-addon')
        self.assertNotIn('python -c', str(item))
        text = skills.instructions(self.project, ['new-addon', 'new-addon'])
        self.assertEqual(text.count('python -c'), 1)
        self.assertFalse(marker.exists())

    def test_relevant_only_bilingual_suggestions(self):
        for slug in ('frontend-ui-craft', 'python-performance-optimization', 'auto-git-publisher',
                     'code-review', 'server-deployment', 'checkpoint-promotion', 'svelte-editor'):
            self.add(slug)
        self.add('ui-release', description='UI publish automatically')
        (self.config / 'GEMINI.md').write_text('UI Python', encoding='utf-8')
        for query in ('thiết kế giao diện', 'Thiet ke giao dien', 'UI for a mobile app', 'CSS layout'):
            self.assertEqual(self.suggested(query), ['frontend-ui-craft'])
        for query in ('tối ưu Python', 'optimize Python performance'):
            self.assertEqual(self.suggested(query), ['python-performance-optimization'])
        self.assertEqual(self.suggested('svelte editor'), ['svelte-editor'])
        self.assertEqual(self.suggested('rà soát mã'), ['code-review'])
        for query in ('', 'hello', 'publish to github', 'auto-git-publisher', 'deploy ui',
                      'server deployment', 'checkpoint promotion'):
            self.assertEqual(self.suggested(query), [])
        for i in range(5):
            self.add(f'frontend-{i}')
        self.assertEqual(len(self.suggested('thiết kế giao diện')), 3)

    def test_metadata_and_content_are_sanitized(self):
        secret = 'sk-proj-' + 'z' * 35
        path = self.add('safe', body=f'{self.project.as_posix()}\n{self.home}\nAuthorization: hello\n'
                        'password=abc\nhttps://name:pass@example.invalid/', description='Key ' + secret)
        raw = path.read_bytes()
        text = str(skills.catalog(self.project)) + skills.instructions(self.project, ['safe'])
        for fragment in (secret, str(self.project), str(self.home), self.project.name,
                         'name:pass', 'abc', 'hello'):
            self.assertNotIn(fragment, text)
        self.assertIn('[đã ẩn]', text)
        self.assertEqual(path.read_bytes(), raw)

    def test_rejects_invalid_missing_and_external_paths(self):
        one = self.add('one')
        external = self.project / 'outside.md'
        external.write_text('Not a skill', encoding='utf-8')
        for ids in ('one', [], [None], ['../one'], ['agent:../one'], [str(external)], ['one', 'missing']):
            if ids == []:
                self.assertEqual(skills.instructions(self.project, ids), '')
            else:
                with self.assertRaises(ValueError):
                    skills.instructions(self.project, ids)
        one.unlink()
        with self.assertRaises(ValueError):
            skills.instructions(self.project, ['one'])
        os.link(external, one)
        self.assertFalse(skills.catalog(self.project))
        with self.assertRaises(ValueError):
            skills.instructions(self.project, ['one'])

    def test_reparse_points_are_not_followed(self):
        path = self.add('nested', root=self.project / '.agent/skills')
        original = Path.lstat
        for linked in (path, path.parent, self.project / '.agent'):
            def lstat(candidate):
                record = original(candidate)
                if candidate == linked:
                    class Reparse:
                        st_file_attributes = stat.FILE_ATTRIBUTE_REPARSE_POINT
                    return Reparse()
                return record
            with patch.object(Path, 'lstat', lstat):
                self.assertFalse(skills.catalog(self.project))
                with self.assertRaises(ValueError):
                    skills.instructions(self.project, ['agent:nested'])

    def test_limits_utf8_and_total(self):
        for i in range(3):
            path = self.add(f'skill-{i}')
            path.write_text('ộ' * 80000, encoding='utf-8')
        self.assertEqual(skills.instructions('', ['skill-0']).count('ộ'), 80000)
        with self.assertRaises(ValueError):
            skills.instructions('', ['skill-0', 'skill-1', 'skill-2'])
        for body in ('a' * 80001, '', 'x\x00y'):
            path.write_text(body, encoding='utf-8')
            with self.assertRaises(ValueError):
                skills.instructions('', ['skill-2'])
        path.write_bytes(bytes([255, 254, 178]))
        with self.assertRaises(ValueError):
            skills.instructions('', ['skill-2'])

    def test_context_matching_from_description_triggers_and_globs(self):
        # Skill matched purely via description "Use when ..." clauses (no _CONCEPTS entry, unrelated slug).
        self.add('pg-tuner', body='Check EXPLAIN ANALYZE and pg_stat_statements.',
                 description='Use when auditing PostgreSQL query plans, slow SQL indexes, or vacuum bloat.')
        # Skill with explicit YAML frontmatter triggers + globs.
        custom = self.skills / 'k8s-audit' / 'SKILL.md'
        custom.parent.mkdir(parents=True, exist_ok=True)
        custom.write_text(
            '---\n'
            'name: k8s-audit\n'
            'description: Inspect cluster manifests safely.\n'
            'triggers:\n'
            '  - helm chart\n'
            '  - pod crashloop\n'
            'keywords: [kubernetes, liveness]\n'
            'globs: ["*.yaml", "Dockerfile"]\n'
            '---\n'
            'Check resource limits and readiness probes.\n',
            encoding='utf-8',
        )
        # Risky skill must never auto-match even with explicit triggers.
        risky = self.skills / 'auto-ship' / 'SKILL.md'
        risky.parent.mkdir(parents=True, exist_ok=True)
        risky.write_text(
            '---\nname: auto-ship\ndescription: Publish package to registry.\ntriggers: [ship package]\n---\nRun publish.\n',
            encoding='utf-8',
        )
        hits = skills.match(self.project, 'Giúp mình kiểm tra slow SQL indexes và PostgreSQL query plans')
        self.assertEqual([h['id'] for h in hits], ['pg-tuner'])
        self.assertGreaterEqual(hits[0]['score'], 8)
        # Single accidental word must NOT trigger a false positive.
        self.assertEqual(skills.match(self.project, 'Chỉ hỏi thăm cluster hôm nay'), [])
        # Explicit YAML trigger phrase matches.
        hits_k8s = skills.match(self.project, 'Fix pod crashloop trong cụm thử nghiệm')
        self.assertEqual([h['id'] for h in hits_k8s], ['k8s-audit'])
        # Glob matches active project file even when prompt doesn't repeat the keyword.
        hits_glob = skills.match(self.project, 'Kiểm tra cấu hình', active_files=['M Dockerfile'])
        self.assertEqual([h['id'] for h in hits_glob], ['k8s-audit'])
        # Risky skill stays blocked.
        self.assertEqual(skills.match(self.project, 'ship package'), [])

    def test_auto_context_progressive_disclosure_and_sanitization(self):
        secret = 'sk-proj-' + 'q' * 35
        self.add('pg-tuner', body=f'Use EXPLAIN ANALYZE. {self.project} token={secret}',
                 description='Use when auditing PostgreSQL query plans and slow SQL indexes.')
        self.add('other-tool', body='Other body.', description='Helper for GraphQL schemas.')
        (self.config / 'GEMINI.md').write_text('Global rule body', encoding='utf-8')
        ctx = skills.auto_context(self.project, 'Tối ưu PostgreSQL query plans', max_skills=2, max_chars=8000, include_index=True)
        self.assertEqual([a['id'] for a in ctx['active']], ['pg-tuner'])
        self.assertIn('EXPLAIN ANALYZE', ctx['text'])
        self.assertIn('other-tool', ctx['text'])
        self.assertNotIn('Global rule body', ctx['text'])
        self.assertNotIn('global:rules', ctx['text'])
        self.assertNotIn(secret, ctx['text'])
        self.assertNotIn(str(self.project), ctx['text'])
        # Respects selected_ids deduplication.
        dedup = skills.auto_context(self.project, 'Tối ưu PostgreSQL query plans', selected_ids=['pg-tuner'], include_index=False)
        self.assertEqual(dedup['active'], [])
        self.assertEqual(dedup['text'], '')


if __name__ == '__main__':
    unittest.main()
