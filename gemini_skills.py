"""Read-only discovery and context-aware matching of local Gemini skills."""
from contextlib import contextmanager
from fnmatch import fnmatch
import os
from pathlib import Path
import re
import stat
import unicodedata

from memory import MASK, _short, redact


_PER_SKILL = 80_000
_TOTAL = 200_000
_SLUG = re.compile(r'[\w-][\w.-]{0,127}')
_FILE_TOKEN = re.compile(r'(?:^|[\s(`"\'])([\w./\\-]+\.[a-zA-Z0-9]{1,8})(?=$|[\s)`"\',:;!?])')
# Vocabulary only. Membership in the catalog always comes from local files.
_CONCEPTS = {
    'frontend': ('giao dien', 'thiet ke web', 'front end', 'frontend', 'ui', 'ux',
                 'user interface', 'visual design', 'css', 'landing page', 'layout', 'responsive'),
    'python': ('python', 'pythonic'),
    'performance': ('hieu nang', 'toi uu', 'tang toc', 'chay cham', 'ngon ram', 'speed up',
                    'optimize', 'optimise', 'performance', 'profiling', 'bottleneck'),
    'review': ('review code', 'code review', 'review ma', 'ra soat ma', 'kiem tra code', 'danh gia ma'),
    'writing': ('viet bai', 'bien tap', 'chinh van', 'writing', 'copywriting', 'rewrite', 'proofread'),
    'cv': ('cv', 'so yeu ly lich', 'ho so xin viec', 'resume', 'curriculum vitae'),
    'profile': ('github profile', 'ho so github', 'profile github'),
    'description': ('mo ta du an', 'project description'),
    'authoring': ('tao skill', 'viet skill', 'create a skill', 'write a skill', 'skill authoring'),
    'dataset': ('dataset', 'tap du lieu', 'bo du lieu', 'data curation'),
    'eval': ('evaluation harness', 'eval harness', 'danh gia mo hinh', 'model evaluation'),
    'lora': ('lora', 'qlora', 'fine tuning', 'finetuning', 'tinh chinh mo hinh'),
    'pipeline': ('ml pipeline', 'machine learning pipeline', 'quy trinh hoc may'),
}
_RISK = re.compile(r'\b(?:publish\w*|deploy\w*|release\w*|promotion|promote|push|upload\w*|'
                   r'packaging|destructive|delet\w*|install\w*|credentials?|payments?|billing|'
                   r'trien khai|xuat ban|phat hanh|day len|xoa tep|cai dat|thanh toan)\b')
_STOP = frozenset({
    'the', 'and', 'for', 'with', 'this', 'that', 'from', 'when', 'using', 'use', 'used',
    'into', 'your', 'more', 'also', 'only', 'best', 'guide', 'guides', 'help', 'please',
    'skill', 'skills', 'craft', 'workflow', 'project', 'code', 'work', 'build', 'create',
    'make', 'review', 'model', 'write', 'github', 'file', 'files', 'tool', 'tools', 'data',
    'system', 'task', 'user', 'agent', 'agents', 'local', 'guidance', 'after', 'before',
    'over', 'under', 'about', 'onto', 'such', 'like', 'every', 'each', 'new', 'old', 'any',
    'all', 'can', 'will', 'should', 'must', 'need', 'needs', 'want', 'wants', 'based',
    'following', 'across', 'without', 'through', 'other', 'into', 'than', 'then', 'them',
    'they', 'their', 'what', 'which', 'where', 'how', 'why', 'not', 'but', 'are', 'was',
    'were', 'been', 'have', 'has', 'had', 'does', 'did', 'done', 'run', 'runs', 'running',
    'trong', 'cua', 'cho', 'voi', 'cac', 'mot', 'duoc', 'hay', 'giup', 'lam', 'tao', 'sua',
    'viet', 'xem', 'kiem', 'tra', 'dung', 'khi', 'theo', 'ban', 'nay', 'nhung', 'nguoi',
    'du', 'an', 'thuc', 'hien', 'chay', 'noi', 'cac', 'can', 'muon', 'nhu', 'the', 'nao',
    'buoc', 'con', 'cau', 'hoi', 'yeu', 'tep', 'thu', 'muc', 'phan', 'mem',
})
_TRIGGER_LEAD = re.compile(
    r'(?:use\s+this\s+skill\s+when|use\s+when|use\s+for|activate\s+for|trigger\s+when|'
    r'khi\s+duoc\s+yeu\s+cau|dung\s+khi|su\s+dung\s+khi)\s+(.+)',
    re.IGNORECASE,
)


def _fold(text):
    plain = unicodedata.normalize('NFKD', text.lower().replace('đ', 'd'))
    plain = ''.join(ch for ch in plain if not unicodedata.combining(ch))
    return ' '.join(re.findall(r'[a-z0-9]+', plain))


def _stem(word):
    if len(word) > 4 and word.endswith('ies'):
        return word[:-3] + 'y'
    if len(word) > 4 and (word.endswith(('ches', 'shes', 'xes', 'zes')) or word.endswith('ses')):
        return word[:-2]
    if len(word) > 3 and word.endswith('s') and not word.endswith(('ss', 'us', 'is')):
        return word[:-1]
    return word


def _stemmed_tokens(text):
    return [_stem(w) for w in _fold(text).split()]


def _extract_clauses(description):
    if not description:
        return [], set()
    plain = unicodedata.normalize('NFKD', description.lower().replace('đ', 'd'))
    plain = ''.join(ch for ch in plain if not unicodedata.combining(ch))
    match = _TRIGGER_LEAD.search(plain)
    focus = match.group(1) if match else plain
    bigrams = set()
    tokens = set()
    for part in re.split(r'[,.;:()/\n—–]+|\b(?:or|and|hoac|va)\b', focus):
        words = [_stem(w) for w in re.findall(r'[a-z0-9]+', part)]
        content = [w for w in words if len(w) >= 3 and w not in _STOP]
        for w in content:
            if len(w) >= 4:
                tokens.add(w)
        for a, b in zip(content, content[1:]):
            if a != b:
                bigrams.add(f'{a} {b}')
    return sorted(bigrams), tokens


def _query_files(raw_query, active_files):
    found = set()
    if raw_query:
        for m in _FILE_TOKEN.finditer(raw_query):
            found.add(m.group(1).replace('\\', '/').lower())
    if active_files:
        for item in active_files:
            if isinstance(item, str) and item.strip():
                cleaned = item.strip().split()[-1].replace('\\', '/').lower()
                found.add(cleaned)
    return found


def _score(item, query, concepts, meta=None, *, raw_query='', active_files=None):
    slug = _fold(item['id'].split(':')[-1])
    name = _fold(item['name'])
    description = _fold(item['description'])
    meta = meta or {}
    triggers = meta.get('triggers') or []
    globs = meta.get('globs') or []
    triggers_folded = ' '.join(_fold(t) for t in triggers)
    if (item['id'] == 'global:rules'
            or _RISK.search(query)
            or _RISK.search(f'{slug} {name} {description} {triggers_folded}')):
        return 0, ''

    score = 0
    reason = ''
    best_signal = 0

    def bump(points, label):
        nonlocal score, reason, best_signal
        if points <= 0:
            return
        score += points
        if points > best_signal:
            best_signal = points
            reason = label

    names = set((slug + ' ' + name).split())
    if slug and f' {slug} ' in query:
        bump(14, 'Khớp tên skill')

    # Explicit frontmatter triggers/keywords/tags/context/when.
    q_stemmed = ' ' + ' '.join(_stemmed_tokens(query)) + ' '
    q_stem_set = set(q_stemmed.split())
    for phrase in triggers:
        pf = _fold(phrase)
        if not pf:
            continue
        p_stem = ' '.join(_stemmed_tokens(pf))
        if ' ' in p_stem:
            if f' {p_stem} ' in q_stemmed:
                bump(10, 'Khớp ngữ cảnh kích hoạt')
        elif len(p_stem) >= 3 and p_stem not in _STOP and p_stem in q_stem_set:
            bump(5, 'Khớp từ khóa kích hoạt')

    # Optional file glob matching from frontmatter globs/paths/files.
    if globs:
        candidates = _query_files(raw_query, active_files)
        for pattern in globs:
            pat = pattern.strip().replace('\\', '/').lower()
            if not pat:
                continue
            if any(fnmatch(c, pat) or fnmatch(c.rsplit('/', 1)[-1], pat) for c in candidates):
                bump(9, 'Khớp loại tệp dự án')
                break

    # Bilingual concept vocabulary.
    concept_hits = len(names & concepts)
    if concept_hits:
        bump(5 * concept_hits, 'Khớp chủ đề skill')

    # Description trigger clauses (bigrams + multi-token domain overlap).
    bigrams, desc_tokens = _extract_clauses(item.get('description', ''))
    bigram_hits = sum(1 for bg in bigrams if f' {bg} ' in q_stemmed)
    if bigram_hits:
        bump(min(24, 8 * bigram_hits), 'Khớp mô tả ngữ cảnh')

    # Distinctive keywords in the skill name.
    keywords = {w for w in query.split() if len(w) >= 4} - _STOP
    name_hits = len(keywords & names)
    if name_hits:
        bump(2 * name_hits, 'Khớp tên skill')

    # Require >= 2 distinct description tokens to prevent single-word false positives.
    desc_hits = {w for w in q_stem_set if len(w) >= 4 and w not in _STOP} & desc_tokens
    if len(desc_hits) >= 2:
        bump(min(12, 3 * len(desc_hits)), 'Khớp ngữ cảnh skill')

    return score, reason


def _clean(text, project):
    text = redact(text.replace('\x00', ''))
    text = re.sub(r'(?im)^(\s*(?:authorization|cookie|set-cookie)\s*:\s*).+$',
                  lambda m: m[1] + MASK, text)
    text = re.sub(r'''(?i)(\b[\w-]*(?:password|passwd|token|secret|api[_-]?key)\b'''
                  r'''["']?[ \t]*[:=][ \t]*)(?:"[^"\n]*"|'[^'\n]*'|[^\s,;\[]+)''',
                  lambda m: m[1] + MASK, text)
    text = re.sub(r'(?i)(\b[a-z][a-z0-9+.-]*://)[^/\s@]+@', lambda m: m[1] + MASK + '@', text)
    paths = [str(Path.home())]
    if project:
        paths.append(os.path.abspath(project))
    for path in sorted(paths, key=len, reverse=True):
        if len(path) > 3:
            pattern = re.escape(path).replace(r'\\', r'[\\/]')
            text = re.sub(pattern, MASK, text, flags=re.IGNORECASE)
    return text


def _regular(path, directory=False):
    entry = path.lstat()
    if getattr(entry, 'st_file_attributes', 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        return False
    if directory:
        return stat.S_ISDIR(entry.st_mode)
    return stat.S_ISREG(entry.st_mode) and entry.st_nlink == 1


def _directory(root):
    # Includes Windows junctions and intermediary components such as .agent.
    return all(_regular(part, True) for part in (*reversed(root.parents), root))


def _sources(project):
    home = Path.home() / '.gemini'
    roots = [('', home / 'config/skills'), ('user:', home / 'skills'),
             ('antigravity:', home / 'antigravity/skills')]
    if project:
        base = Path(os.path.abspath(project))
        roots.extend([('agent:', base / '.agent/skills'), ('agents:', base / '.agents/skills')])
    for prefix, root in roots:
        try:
            if not _directory(root):
                continue
            for folder in sorted(root.iterdir(), key=lambda p: p.name.casefold()):
                try:
                    if (_SLUG.fullmatch(folder.name) and redact(folder.name) == folder.name
                            and _regular(folder, True)):
                        path = folder / 'SKILL.md'
                        if _regular(path):
                            yield prefix + folder.name, path
                except OSError:
                    continue
        except OSError:
            continue
    rules = home / 'config/GEMINI.md'
    try:
        if _directory(rules.parent) and _regular(rules):
            yield 'global:rules', rules
    except OSError:
        pass


@contextmanager
def _reader(path):
    before = path.lstat()
    if not _regular(path) or not _directory(path.parent):
        raise ValueError('Đường dẫn skill không hợp lệ.')
    with path.open('r', encoding='utf-8-sig') as source:
        # Check the opened handle against the discovered file before reading any data.
        if not os.path.samestat(before, os.fstat(source.fileno())):
            raise ValueError('Tệp skill đã thay đổi. Hãy chọn lại skill.')
        yield source


def _unquote(value):
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in ('"', "'"):
        return value[1:-1].strip()
    return value


def _parse_list_value(text, continuation_rows):
    items = []
    raw = text.strip()
    if raw.startswith('[') and raw.endswith(']'):
        for part in raw[1:-1].split(','):
            cleaned = _unquote(part)
            if cleaned:
                items.append(cleaned)
        return items
    if raw and raw not in ('>', '>-', '>+', '|', '|-', '|+'):
        for part in raw.split(','):
            cleaned = _unquote(part)
            if cleaned:
                items.append(cleaned)
        return items
    for row in continuation_rows:
        stripped = row.strip()
        if stripped.startswith('- '):
            cleaned = _unquote(stripped[2:])
            if cleaned:
                items.append(cleaned)
        elif stripped:
            cleaned = _unquote(stripped)
            if cleaned:
                items.append(cleaned)
    return items


def _metadata(source):
    # Parse only the safe scalar/list subset, never construct YAML objects.
    if source.readline(128).strip() != '---':
        return {}
    rows = []
    left = 16_384
    while left > 0:
        line = source.readline(left)
        if not line:
            return {}
        if line.strip() == '---':
            break
        rows.append(line.rstrip())
        left -= len(line)
    else:
        return {}
    result = {}
    triggers = []
    globs = []
    for i, line in enumerate(rows):
        match = re.match(r'^(name|description|triggers|keywords|tags|context|when|globs|paths|files)\s*:\s*(.*)$', line)
        if not match:
            continue
        key, text = match.groups()
        cont = []
        for continuation in rows[i + 1:]:
            if continuation and not continuation[0].isspace():
                break
            cont.append(continuation)
        if key in ('name', 'description'):
            if text in ('', '>', '>-', '>+', '|', '|-', '|+'):
                text = ' '.join(c.strip() for c in cont if c.strip())
            result[key] = _unquote(text)
        elif key in ('triggers', 'keywords', 'tags', 'context', 'when'):
            triggers.extend(_parse_list_value(text, cont))
        elif key in ('globs', 'paths', 'files'):
            globs.extend(_parse_list_value(text, cont))
    if triggers:
        result['triggers'] = triggers[:40]
    if globs:
        result['globs'] = globs[:24]
    return result


def _label(skill_id, metadata):
    if skill_id == 'global:rules':
        return 'Quy tắc chung Gemini'
    return metadata.get('name') or skill_id.split(':')[-1]


def _scan(project='', query='', *, active_files=None):
    if not isinstance(query, str):
        raise ValueError('Từ khóa tìm skill phải là văn bản.')
    raw_query = query[:20000]
    folded = ' ' + _fold(raw_query) + ' '
    concepts = {key for key, phrases in _CONCEPTS.items() if any(f' {p} ' in folded for p in phrases)}
    records = []
    for skill_id, path in _sources(project):
        try:
            with _reader(path) as source:
                size = os.fstat(source.fileno()).st_size
                metadata = _metadata(source) if skill_id != 'global:rules' else {}
            description = metadata.get('description', '')
            if skill_id == 'global:rules':
                description = 'Áp dụng hướng dẫn chung từ GEMINI.md khi bạn chọn mục này.'
            item = dict(id=skill_id, name=_clean(_label(skill_id, metadata), project)[:150],
                        description=_clean(description, project)[:1200], size=size, suggested=False)
            score, reason = (0, '')
            if folded.strip() or active_files:
                score, reason = _score(item, folded, concepts, metadata,
                                       raw_query=raw_query, active_files=active_files)
            records.append((item, score, reason, path))
        except (OSError, ValueError):
            continue
    return records


def catalog(project='', query=''):
    records = _scan(project, query)
    scored = [(score, item) for item, score, _, _ in records if score >= 2]
    for _, item in sorted(scored, key=lambda pair: -pair[0])[:3]:
        item['suggested'] = True
    return [item for item, _, _, _ in records]


def match(project='', query='', *, limit=2, min_score=5, active_files=None):
    records = _scan(project, query, active_files=active_files)
    hits = [(score, reason, item) for item, score, reason, _ in records if score >= min_score]
    hits.sort(key=lambda pair: -pair[0])
    out = []
    for score, reason, item in hits[:max(0, int(limit))]:
        out.append(dict(id=item['id'], name=item['name'], description=item['description'],
                        score=score, reason=reason or 'Khớp ngữ cảnh skill'))
    return out


def _read_skill_section(project, skill_id, path, *, max_body=_PER_SKILL):
    with _reader(path) as source:
        metadata = _metadata(source) if skill_id != 'global:rules' else {}
        source.seek(0)
        body = source.read(_PER_SKILL + 1)
    if not body.strip() or len(body) > _PER_SKILL or '\x00' in body:
        raise ValueError('Mỗi skill phải có nội dung và dài tối đa 80.000 ký tự.')
    name = _clean(_label(skill_id, metadata), project)[:150]
    safe = _clean(body, project)
    if len(safe) > _PER_SKILL:
        raise ValueError('Mỗi skill tối đa 80.000 ký tự và tổng hướng dẫn tối đa 200.000 ký tự.')
    if max_body < len(safe):
        safe = _short(safe, max_body)
    return f'## {name}\n\n{safe}'


def instructions(project, ids):
    if not isinstance(ids, (list, tuple)) or any(not isinstance(i, str) for i in ids):
        raise ValueError('Danh sách skill không hợp lệ.')
    if not ids:
        return ''
    available = dict(_sources(project))
    sections = []
    total = 0
    for skill_id in dict.fromkeys(ids):
        path = available.get(skill_id)
        if not path:
            raise ValueError('Không tìm thấy skill đã chọn. Hãy kiểm tra lại danh sách.')
        try:
            section = _read_skill_section(project, skill_id, path)
        except ValueError:
            raise
        except OSError:
            raise ValueError('Không thể đọc skill đã chọn dưới dạng văn bản UTF-8.') from None
        total += len(section) + (2 if sections else 0)
        if total > _TOTAL:
            raise ValueError('Mỗi skill tối đa 80.000 ký tự và tổng hướng dẫn tối đa 200.000 ký tự.')
        sections.append(section)
    return '\n\n'.join(sections)


def auto_context(project, query, *, selected_ids=None, max_skills=2, max_chars=20_000,
                 include_index=True, active_files=None):
    """Build 2-tier progressive-disclosure skill context matching the active prompt/task."""
    chosen = set(selected_ids or ())
    records = _scan(project, query, active_files=active_files)
    hits = [(score, reason, item, path) for item, score, reason, path in records
            if score >= 5 and item['id'] not in chosen]
    hits.sort(key=lambda pair: -pair[0])

    active = []
    sections = []
    remaining = max(0, int(max_chars))
    index_reserve = 2600 if include_index else 0
    skill_budget = max(0, remaining - index_reserve)
    picked = hits[:max(0, int(max_skills))]
    for pos, (_, reason, item, path) in enumerate(picked):
        slots_left = len(picked) - pos
        if skill_budget < 400:
            break
        per_budget = max(800, skill_budget // slots_left)
        try:
            section = _read_skill_section(project, item['id'], path, max_body=per_budget)
        except (OSError, ValueError):
            continue
        sections.append(section)
        skill_budget = max(0, skill_budget - len(section) - 2)
        active.append(dict(id=item['id'], name=item['name'],
                           reason=reason or 'Khớp ngữ cảnh skill', auto=True))

    blocks = []
    if sections:
        blocks.append(
            'Các skill dưới đây được Relay tự động kích hoạt vì khớp ngữ cảnh yêu cầu hiện tại. '
            'Hãy ưu tiên tuân theo quy trình phù hợp trong các skill này (không mở rộng phạm vi ngoài yêu cầu):\n\n'
            + '\n\n'.join(sections)
        )

    if include_index:
        used_ids = chosen | {a['id'] for a in active}
        others = [item for item, _, _, _ in records
                  if item['id'] != 'global:rules' and item['id'] not in used_ids][:20]
        if others:
            lines = []
            for item in others:
                desc = _short(item['description'].replace('\n', ' ').strip(), 140)
                lines.append(f"- `{item['id']}` ({item['name']}): {desc}" if desc else f"- `{item['id']}` ({item['name']})")
            index_block = (
                '### Mục lục skill cục bộ khác (chỉ đọc khi phát sinh đúng ngữ cảnh)\n'
                + '\n'.join(lines)
                + '\nNếu trong quá trình đọc mã phát hiện tác vụ con khớp ngữ cảnh một skill trên, '
                  'hãy đọc tệp `SKILL.md` tương ứng trước khi thực hiện.'
            )
            blocks.append(_short(index_block, 2800))

    text = '\n\n'.join(blocks)
    return {'active': active, 'text': _short(text, max_chars) if text else ''}
