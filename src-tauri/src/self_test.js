(() => {
  if (window.__relaySelfTestStarted) return;
  window.__relaySelfTestStarted = true;
  const frontendErrors = [];
  window.addEventListener('error', event => frontendErrors.push(String(event.error || event.message)));
  window.addEventListener('unhandledrejection', event => frontendErrors.push(String(event.reason)));
  const wait = async (condition, label, timeout = 20000) => {
    const end = Date.now() + timeout;
    while (Date.now() < end) {
      const result = await condition();
      if (result) return result;
      await new Promise(resolve => setTimeout(resolve, 75));
    }
    throw new Error('timeout waiting for ' + label);
  };
  (async () => {
    const checks = [];
    try {
      await wait(() => document.body.dataset.ready === 'true', 'initial UI');
      const api = window.pywebview.api;
      const request = async (action, payload = {}) => {
        const result = await api.request(action, payload);
        if (!result.ok) throw new Error(action + ' failed ' + result.error);
        return result.data;
      };
      const state = await request('init');
      if (state.path !== '' || state.busy) throw new Error('invalid initial state');
      checks.push('frontend initialized through Rust IPC');
      const connections = document.querySelector('#providerCheck');
      if (!connections) throw new Error('missing provider diagnostics entry point');
      connections.click();
      const check = id => document.querySelector('#providerResults [data-provider="' + id + '"]');
      await wait(() => check('codex')?.dataset.state === 'ready' &&
        check('antigravity')?.dataset.state === 'login_required' &&
        check('muse')?.dataset.state === 'unreachable', 'provider diagnostics');
      await wait(() => !document.querySelector('#providerRetry').disabled, 'retry becomes available');
      document.querySelector('#providerRetry').click();
      if (document.querySelector('#providerResults').getAttribute('aria-busy') !== 'true') throw new Error('retry did not start a new check');
      await wait(() => document.querySelector('#providerResults').getAttribute('aria-busy') === 'false' &&
        check('codex')?.dataset.state === 'ready', 'provider diagnostics retry');
      document.querySelector('#cancel').click();
      await wait(() => !document.querySelector('#modal').open, 'provider dialog closes');
      if ((await request('init')).messages.length) throw new Error('diagnostics created messages');
      checks.push('provider diagnostics and retry without a project or a prompt');
      const initialTheme = document.documentElement.dataset.theme;
      document.querySelector('#theme').click();
      await wait(() => document.documentElement.dataset.theme !== initialTheme, 'native theme change');
      checks.push('theme preference updates native window and frontend');
      document.querySelector('#prompt').value = 'kiểm thử rust tiếng Việt 🦀';
      document.querySelector('#prompt').dispatchEvent(new Event('input', {bubbles: true}));
      document.querySelector('#send').click();
      await wait(() => document.querySelector('#confirmDialog').open, 'send approval');
      document.querySelector('#yes').click();
      await wait(async () => (await request('init')).messages.some(m => m.role === 'assistant'), 'persisted assistant response');
      await wait(async () => !(await request('init')).busy, 'chat done');
      checks.push('chat UI approval streaming history and completion');
      document.querySelector('#addProject').click();
      await wait(async () => (await request('init')).path, 'project picker');
      const project = await request('init');
      if (!project.hasGit) throw new Error('Git fixture missing');
      checks.push('native project selection and project isolation');
      const goal = await wait(() => document.querySelector('#planGoal'), 'planner form');
      goal.value = 'Create fixture-result.txt and verify the content.';
      goal.dispatchEvent(new Event('input', {bubbles: true}));
      document.querySelector('#planStart').click();
      await wait(() => document.querySelector('#confirmDialog').open, 'orchestration approval');
      document.querySelector('#yes').click();
      await wait(async () => {
        const data = await request('board');
        return data.board?.tasks[0]?.status === 'review' && data.board.tasks[0].feedback;
      }, 'automatic plan implementation and review', 30000);
      await wait(() => document.querySelector('#approveTask') && !document.querySelector('#approveTask').disabled, 'human approval button');
      checks.push('Neon plan Muse Codex rounds and Neon review through actual UI');
      document.querySelector('#approveTask').click();
      await wait(async () => (await request('board')).board.tasks[0].status === 'done', 'human task approval');
      checks.push('task completes only after human approval');
      const settings = document.querySelector('#settings');
      settings.click();
      await wait(() => document.querySelector('#modal').open && document.querySelector('#input-codex'), 'settings dialog');
      document.querySelector('#cancel').click();
      checks.push('settings dialog opens and closes');
      const status = await request('spark_status');
      if (status.enabled || status.hasKey) throw new Error('paid API must remain disabled');
      checks.push('paid provider disabled without key');
      if (frontendErrors.length) throw new Error('frontend errors ' + frontendErrors.join(' | '));
      await window.__TAURI__.core.invoke('self_test_report', {report: {ok: true, checks, ready: document.body.dataset.ready, frontendErrors}});
    } catch (error) {
      await window.__TAURI__.core.invoke('self_test_report', {report: {ok: false, checks, frontendErrors, error: String(error), stack: error.stack, body: document.body.innerText.slice(-4000)}});
    }
  })();
})();
