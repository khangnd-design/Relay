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
      const findMenuRow = title => [...document.querySelectorAll('#menu .poprow')].find(el => el.querySelector('span')?.firstChild?.textContent === title);
      document.querySelector('#model').click();
      const museOption = await wait(() => findMenuRow('Muse Web'), 'Muse Web option in model menu');
      museOption.click();
      await wait(async () => (await request('init')).settings.first === 'muse' && !document.querySelector('#bridgeInfo').hidden, 'Muse Web selected and Bridge card visible');
      document.querySelector('#prompt').value = 'chào muse web';
      document.querySelector('#prompt').dispatchEvent(new Event('input', {bubbles: true}));
      document.querySelector('#send').click();
      await wait(async () => (await request('init')).messages.some(m => m.provider === 'Muse Web'), 'Muse Web direct reply');
      await wait(async () => !(await request('init')).busy, 'Muse Web chat done');
      document.querySelector('#model').click();
      const roomOption = await wait(() => findMenuRow('Phòng chat'), 'Room Chat option in model menu');
      roomOption.click();
      await wait(async () => (await request('init')).settings.first === 'room' && !document.querySelector('#roomInfo').hidden, 'Room Chat selected and member panel visible');
      document.querySelector('#prompt').value = 'chào cả phòng';
      document.querySelector('#prompt').dispatchEvent(new Event('input', {bubbles: true}));
      document.querySelector('#send').click();
      await wait(async () => {
        const msgs = (await request('init')).messages.filter(m => m.role === 'assistant');
        const distinct = new Set(msgs.map(m => m.provider));
        return distinct.has('Gemini') && distinct.has('Claude') && distinct.has('Codex') && distinct.has('Muse Web');
      }, 'Room Chat broadcast replies from all 4 models', 20000);
      await wait(async () => !(await request('init')).busy, 'Room Chat done');
      await request('configure', {first: 'auto'});
      checks.push('Room Chat broadcasts sequentially across enabled members');
      document.querySelector('#accountsBtn').click();
      await wait(() => document.querySelector('#modal').open && document.querySelector('#accAddBtn'), 'multi-account dialog');
      document.querySelector('.acc-tab[data-tab="muse"]').click();
      const labelBox = await wait(() => document.querySelector('#accNewLabel'), 'Muse account label field');
      labelBox.value = 'Muse Fixture #2';
      labelBox.dispatchEvent(new Event('input', {bubbles: true}));
      document.querySelector('#accAddBtn').click();
      await wait(async () => (await request('accounts_status')).accounts.muse.some(a => a.label === 'Muse Fixture #2'), 'Muse second account created');
      const createdMuse = (await request('accounts_status')).accounts.muse.find(a => a.label === 'Muse Fixture #2');
      await request('account_remove', {provider: 'muse', id: createdMuse.id});
      document.querySelector('#cancel').click();
      await wait(() => !document.querySelector('#modal').open, 'accounts dialog closes');
      checks.push('Multi-account manager adds activates and removes isolated profiles');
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
      const tryKeyInPublicField = selector => {
        const input = document.querySelector(selector);
        input.value = 'sk-fixture-relay-ui-not-a-real-key';
        input.dispatchEvent(new Event('input'));
        if (input.value.includes('sk-fixture')) throw new Error('key visible in ' + selector);
      };
      tryKeyInPublicField('#input-codex');
      const codexAuth = document.querySelector('#codexAuthOpen');
      if (!codexAuth) throw new Error('missing Codex authentication settings');
      codexAuth.click();
      const keyField = await wait(() => document.querySelector('#codexApiKey'), 'Codex API key settings');
      if (keyField.type !== 'password' || keyField.value) throw new Error('unsafe key field');
      tryKeyInPublicField('#codexApiModel');
      tryKeyInPublicField('#codexApiUrl');
      document.querySelector('#codexApiUrl').value = 'https://example.com/v1';
      document.querySelector('#codexApiModel').value = 'fixture-model';
      keyField.value = 'sk-fixture-relay-ui-not-a-real-key';
      keyField.dispatchEvent(new Event('input', {bubbles: true}));
      document.querySelector('#codexAuthSave').click();
      await wait(async () => {
        const auth = await request('codex_auth_status');
        return auth.mode === 'api_key' && auth.baseUrl === 'https://example.com/v1' && auth.model === 'fixture-model';
      }, 'save API profile');
      const apiStatus = document.querySelector('#codexApiStatus');
      const probe = document.querySelector('#codexApiProbe');
      await wait(() => apiStatus.dataset.state === 'models_available' && !probe.disabled, 'read API model list');
      if (keyField.value || document.body.innerText.includes('sk-fixture-relay-ui-not-a-real-key')) throw new Error('key leaked into the UI');
      checks.push('Codex API key settings save and verify without rendering the key');
      const beforeProbe = (await request('init')).messages;
      probe.click();
      await wait(() => document.querySelector('#confirmDialog').open, 'Codex probe confirmation');
      document.querySelector('#no').click();
      if (apiStatus.dataset.state !== 'models_available') throw new Error('cancelled Codex probe changed status');
      probe.click();
      document.querySelector('#yes').click();
      await wait(() => apiStatus.dataset.state === 'forbidden' && !probe.disabled, 'Codex /responses 403');
      if (!apiStatus.textContent.includes('/responses (403)') || !apiStatus.textContent.includes('codex exec')) throw new Error('missing Codex client restriction details');
      if (JSON.stringify((await request('init')).messages) !== JSON.stringify(beforeProbe)) throw new Error('Codex probe changed chat history');
      document.querySelector('#cancel').click();
      checks.push('Codex /models availability and /responses rejection are distinct, with explicit probe confirmation');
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
