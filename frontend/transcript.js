// Only the shell's fixed SVG icons are markup. Model and project content is text.
(() => {
  'use strict';

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text != null) node.textContent = text;
    return node;
  }

  function inline(node, text) {
    const tokens = /\x60([^\x60\n]+)\x60|\*\*([^*\n]+)\*\*/g;
    let start = 0;
    for (const match of text.matchAll(tokens)) {
      if (match.index > start) node.append(text.slice(start, match.index));
      node.append(match[1] ? el('code', '', match[1]) : el('strong', '', match[2]));
      start = match.index + match[0].length;
    }
    if (start < text.length) node.append(text.slice(start));
  }

  function mount(scroller, {copy, icon, retry}) {
    const thread = el('div', 'relay-thread');
    thread.setAttribute('role', 'log');
    thread.setAttribute('aria-label', 'Cuộc trò chuyện');
    scroller.replaceChildren(thread);

    function glyph(name, size) {
      const span = el('span', 'rt-icon');
      span.setAttribute('aria-hidden', 'true');
      span.innerHTML = icon(name, size);
      return span;
    }

    function action(name, description, callback, label = '') {
      const button = el('button', 'rt-action');
      button.type = 'button';
      button.title = description;
      button.setAttribute('aria-label', description);
      button.append(glyph(name, 15), label);
      button.addEventListener('click', callback);
      return button;
    }

    function codeBlock(language, text) {
      const block = el('div', 'rt-code');
      const bar = el('div', 'rt-code-bar');
      bar.append(el('span', '', language || 'Mã'),
        action('copy', 'Sao chép mã', () => copy(text), 'Sao chép'));
      const pre = el('pre');
      pre.append(el('code', '', text));
      block.append(bar, pre);
      return block;
    }

    // Small, line-oriented Markdown subset. Unfinished fences work while streaming.
    function format(text) {
      const fragment = document.createDocumentFragment();
      const lines = text.replace(/\r\n?/g, '\n').split('\n');
      let paragraph, list;
      for (let i = 0; i < lines.length; i++) {
        const line = lines[i];
        const fence = line.match(/^\s{0,3}(\x60{3,}|~{3,})(.*)$/);
        const heading = line.match(/^ {0,3}(#{1,6})\s+(.+)$/);
        const item = line.match(/^\s*(?:[-*+]|(\d{1,9})[.)])\s+(.+)$/);
        if (!item) list = null;
        if (fence || heading || item || !line.trim()) paragraph = null;
        if (fence) {
          const start = ++i;
          while (i < lines.length && lines[i].trim() !== fence[1]) i++;
          fragment.append(codeBlock(fence[2].trim(), lines.slice(start, i).join('\n')));
        } else if (heading) {
          const h = el('h' + Math.min(6, heading[1].length + 1));
          inline(h, heading[2]);
          fragment.append(h);
        } else if (item) {
          const tag = item[1] ? 'ol' : 'ul';
          if (list?.localName !== tag) {
            list = el(tag);
            if (item[1]) list.start = Number(item[1]);
            fragment.append(list);
          }
          const li = el('li');
          inline(li, item[2]);
          list.append(li);
        } else if (line.trim()) {
          if (paragraph) paragraph.append(el('br'));
          else fragment.append(paragraph = el('p'));
          inline(paragraph, line);
        }
      }
      return fragment;
    }

    function message({role, provider, time, text}, live = false) {
      const user = role === 'user';
      const system = role === 'system';
      const label = user ? 'Bạn' : system ? 'Relay' : provider || 'Trợ lý';
      const row = el('article', user ? 'rt-user' : system ? 'rt-system' : 'rt-answer');
      row.setAttribute('aria-label', label);
      const body = el('div', 'rt-body');
      const stamp = el('span', 'rt-time', time);
      if (user || system) {
        body.textContent = text;
        if (system) row.append(glyph('info', 16));
      } else {
        const head = el('div', 'rt-head');
        const key = label === 'Muse Spark' ? 'spark' : (label === 'Muse' || label === 'Muse Web') ? 'muse' : label.toLowerCase();
        head.append(glyph(['codex','gemini','claude','muse','spark'].includes(key) ? key : 'route', 18),
          el('span', '', label), live ? el('span', 'rt-live', 'Đang trả lời…') : stamp);
        row.append(head);
        body.append(format(text));
      }
      row.append(body);
      if (!live) {
        const tools = el('div', 'rt-tools');
        if (user || system) tools.append(stamp);
        tools.append(action('copy', 'Sao chép tin nhắn', () => copy(text)));
        row.append(tools);
      }
      return row;
    }

    const resend = action('refresh', 'Thử lại yêu cầu gần nhất', retry, 'Thử lại');
    let rows = [], preview = null, busy = false, pinned = true;
    let deferred = null;
    const selected = node => {
      const selection = window.getSelection();
      return selection && !selection.isCollapsed && selection.containsNode(node, true);
    };
    const nearBottom = () => scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 56;
    function follow(force = false) {
      if (force || (pinned && !selected(thread))) scroller.scrollTop = scroller.scrollHeight;
    }
    scroller.addEventListener('scroll', () => { pinned = nearBottom(); }, {passive:true});
    new ResizeObserver(() => follow()).observe(scroller);
    document.addEventListener('selectionchange', () => {
      if (deferred && !selected(thread)) {
        const resume = deferred;
        deferred = null;
        resume();
      }
    });

    function setBusy(value) {
      busy = value;
      resend.hidden = busy || !!preview || !rows.some(row => row.role === 'user');
    }

    function render(messages, forceBottom = false) {
      deferred = null;
      pinned = forceBottom || nearBottom();
      // Only replace the changed suffix, preserving selections in older messages.
      let idx = 0;
      while (idx < rows.length && idx < messages.length &&
             ['role','provider','time','text'].every(k => rows[idx][k] === messages[idx][k])) idx++;
      preview?.remove();
      preview = null;
      while (thread.childElementCount > idx) thread.lastElementChild.remove();
      if (thread.lastElementChild) thread.lastElementChild.hidden = false;
      const batch = document.createDocumentFragment();
      for (; idx < messages.length; idx++) batch.append(message(messages[idx]));
      thread.append(batch);
      rows = messages.slice();
      thread.lastElementChild?.querySelector('.rt-tools').append(resend);
      setBusy(busy);
      follow(forceBottom);
    }

    function stream(data) {
      if (preview && selected(preview)) {
        deferred = () => stream(data);
        return;
      }
      pinned = nearBottom();
      preview?.remove();
      // The controller may already have persisted the same in-progress reply.
      const last = rows.at(-1);
      if (last?.role === 'assistant' && last.provider === data.provider &&
          last.text.startsWith('Đang thực hiện…\n')) thread.lastElementChild.hidden = true;
      preview = message({...data, role: 'assistant'}, true);
      thread.append(preview);
      resend.hidden = true;
      follow();
    }

    return {render, stream, setBusy};
  }
  window.RelayTranscript = {mount};
})();
