use crate::muse::Health;
use crate::util::{self, R};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

pub const MUSE_URL: &str = "https://muse.ai/";
pub const WINDOW_LABEL: &str = "muse";

struct EmbeddedBridge {
    handle: AppHandle,
    base: PathBuf,
    exiting: Arc<AtomicBool>,
    send_lock: Mutex<()>,
}

static BRIDGE: OnceLock<Arc<EmbeddedBridge>> = OnceLock::new();

pub fn init(handle: AppHandle, base: PathBuf, exiting: Arc<AtomicBool>) {
    let _ = BRIDGE.set(Arc::new(EmbeddedBridge {
        handle,
        base,
        exiting,
        send_lock: Mutex::new(()),
    }));
}

pub fn available() -> bool {
    BRIDGE.get().is_some()
}

pub fn window_open_for(label: &str) -> bool {
    BRIDGE
        .get()
        .is_some_and(|b| b.handle.get_webview_window(label).is_some())
}

pub fn window_open() -> bool {
    window_open_for(WINDOW_LABEL)
}

pub fn profile_exists_at(dir: &std::path::Path) -> bool {
    dir.exists()
}

fn default_profile_dir(bridge: &EmbeddedBridge) -> PathBuf {
    bridge.base.join("muse-webview")
}

fn get_bridge() -> R<Arc<EmbeddedBridge>> {
    BRIDGE
        .get()
        .cloned()
        .ok_or_else(|| "Cửa sổ Muse Web tích hợp chưa được khởi tạo.".into())
}

fn allowed_muse_navigation(scheme: &str) -> bool {
    matches!(scheme, "https" | "about")
}

fn ensure_window_for(
    bridge: &EmbeddedBridge,
    label: &str,
    profile_dir: &std::path::Path,
    title_suffix: &str,
    show: bool,
) -> R<WebviewWindow> {
    if let Some(win) = bridge.handle.get_webview_window(label) {
        if show {
            let _ = win.unminimize();
            let _ = win.show();
            let _ = win.set_focus();
        }
        return Ok(win);
    }
    let url = MUSE_URL.parse().map_err(util::err)?;
    std::fs::create_dir_all(profile_dir).map_err(util::err)?;
    let title = if title_suffix.is_empty() {
        "Muse Web — Đăng nhập (Relay)".to_string()
    } else {
        format!("Muse Web ({title_suffix}) — Đăng nhập (Relay)")
    };
    let win = WebviewWindowBuilder::new(&bridge.handle, label, WebviewUrl::External(url))
        .title(&title)
        .inner_size(1120.0, 760.0)
        .min_inner_size(760.0, 560.0)
        .visible(show)
        .data_directory(profile_dir.to_path_buf())
        .on_navigation(|url| url.as_str() == "about:blank" || allowed_muse_navigation(url.scheme()))
        .build()
        .map_err(|e| format!("Không mở được cửa sổ Muse Web: {e}"))?;

    let win_ref = win.clone();
    let exiting = bridge.exiting.clone();
    win.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            if !exiting.load(Ordering::SeqCst) {
                api.prevent_close();
                let _ = win_ref.hide();
            }
        }
    });
    if show {
        let _ = win.show();
        let _ = win.set_focus();
    }
    Ok(win)
}

pub fn open_login_window_for(
    label: &str,
    profile_dir: &std::path::Path,
    title_suffix: &str,
) -> R<Value> {
    let bridge = get_bridge()?;
    ensure_window_for(&bridge, label, profile_dir, title_suffix, true)?;
    Ok(json!({"opened": true, "url": MUSE_URL, "window": label}))
}

pub fn close_window_for(label: &str) {
    if let Some(bridge) = BRIDGE.get() {
        if let Some(win) = bridge.handle.get_webview_window(label) {
            let _ = win.destroy();
        }
    }
}

#[cfg(windows)]
fn eval_json(window: &WebviewWindow, script: &str, timeout: Duration) -> R<Value> {
    use std::sync::mpsc;
    use webview2_com::ExecuteScriptCompletedHandler;
    use windows_core::HSTRING;

    let (tx, rx) = mpsc::sync_channel::<R<String>>(1);
    let script_h = HSTRING::from(script);
    let tx_err = tx.clone();
    window
        .with_webview(move |platform_webview| {
            let res = (|| -> R<()> {
                let controller = platform_webview.controller();
                let core = unsafe { controller.CoreWebView2() }.map_err(util::err)?;
                let tx_cb = tx.clone();
                let handler = ExecuteScriptCompletedHandler::create(Box::new(move |hr, raw| {
                    let msg = match hr {
                        Ok(()) => Ok(raw),
                        Err(e) => Err(e.to_string()),
                    };
                    let _ = tx_cb.send(msg);
                    Ok(())
                }));
                unsafe { core.ExecuteScript(&script_h, &handler) }.map_err(util::err)?;
                Ok(())
            })();
            if let Err(e) = res {
                let _ = tx_err.send(Err(e));
            }
        })
        .map_err(|e| format!("Không giao tiếp được với cửa sổ Muse Web: {e}"))?;

    let raw = rx
        .recv_timeout(timeout)
        .map_err(|_| "Hết thời gian phản hồi từ cửa sổ Muse Web.".to_string())??;
    serde_json::from_str::<Value>(&raw)
        .map_err(|_| "Dữ liệu phản hồi từ cửa sổ Muse Web không hợp lệ.".into())
}

#[cfg(not(windows))]
fn eval_json(_window: &WebviewWindow, _script: &str, _timeout: Duration) -> R<Value> {
    Err("Cửa sổ Muse Web tích hợp hiện chỉ hỗ trợ Windows.".into())
}

const INSPECT_JS: &str = r#"(() => {
  const isVisible = el => {
    if (!el) return false;
    const st = getComputedStyle(el);
    if (st.display === 'none' || st.visibility === 'hidden' || parseFloat(st.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width >= 20 && r.height >= 16;
  };
  const isDisabled = el => !!(el.disabled || el.getAttribute('aria-disabled') === 'true' || el.readOnly);
  const findComposer = () => {
    const selectors = [
      'textarea:not([type="search"])',
      '[contenteditable="true"][role="textbox"]',
      '[role="textbox"][contenteditable="true"]',
      'div[contenteditable="true"]',
      '[contenteditable="plaintext-only"]',
    ];
    let best = null, bestScore = -1;
    for (const sel of selectors) {
      for (const el of document.querySelectorAll(sel)) {
        if (!isVisible(el) || isDisabled(el)) continue;
        const label = ((el.getAttribute('aria-label') || '') + ' ' + (el.getAttribute('placeholder') || '') + ' ' + (el.dataset?.placeholder || '')).toLowerCase();
        if (/\b(search|find|email|password|phone|username|tìm kiếm|mật khẩu)\b/.test(label)) continue;
        const r = el.getBoundingClientRect();
        const score = r.width * Math.min(r.height, 240) + (r.bottom > window.innerHeight * 0.45 ? 50000 : 0);
        if (score > bestScore) { bestScore = score; best = el; }
      }
    }
    return best;
  };
  const host = (location.hostname || '').toLowerCase();
  const path = (location.pathname || '').toLowerCase();
  const onMuseHost = host === 'muse.ai' || host.endsWith('.muse.ai') || host === 'meta.ai' || host.endsWith('.meta.ai');
  const onAuthHost = /(facebook\.com|instagram\.com|accounts\.google\.com|auth\.meta\.com|login\.microsoftonline\.com|appleid\.apple\.com)$/.test(host);
  const onAuthPath = /\/(login|signin|sign-in|auth|oauth|sso|register|signup)(\/|$)/.test(path);
  const composer = onMuseHost ? findComposer() : null;
  const bodyText = (document.body?.innerText || '').slice(0, 6000);
  const hasLoginDialog = [...document.querySelectorAll('[role="dialog"],dialog')].some(d => isVisible(d) && /(log\s*in|sign\s*in|continue with|đăng nhập|create account)/i.test(d.innerText || ''));
  const hasPasswordInput = [...document.querySelectorAll('input[type="password"]')].some(isVisible);
  const hasCaptcha = /(verify you are human|captcha|cloudflare|turnstile|recaptcha|hcaptcha|security check)/i.test(bodyText);
  const hasPrimaryLogin = !composer && [...document.querySelectorAll('a,button,[role="button"]')].some(b => isVisible(b) && /^(log\s*in|sign\s*in|get started|continue with|đăng nhập)$/i.test((b.innerText || '').trim()));
  const readyState = document.readyState || 'loading';
  return {
    url: location.href,
    readyState,
    onMuseHost,
    onAuthHost,
    onAuthPath,
    composerReady: !!composer && !hasLoginDialog && !hasPasswordInput,
    loginRequired: onAuthHost || onAuthPath || hasLoginDialog || hasPasswordInput || hasPrimaryLogin,
    hasCaptcha,
  };
})()"#;

fn inspect_window(window: &WebviewWindow) -> R<Health> {
    let info = eval_json(window, INSPECT_JS, Duration::from_secs(5))?;
    if info["hasCaptcha"] == true {
        return Ok(Health::LoginRequired);
    }
    if info["composerReady"] == true && info["onMuseHost"] == true {
        return Ok(Health::Ready);
    }
    if info["loginRequired"] == true || info["onMuseHost"] == false {
        return Ok(Health::LoginRequired);
    }
    Ok(Health::ComposerUnavailable)
}

pub fn health_for(
    label: &str,
    profile_dir: &std::path::Path,
    title_suffix: &str,
    cancel: Arc<AtomicBool>,
    wait_if_profile: bool,
) -> R<Health> {
    if cancel.load(Ordering::SeqCst) {
        return Err("Đã ngừng chờ.".into());
    }
    let bridge = get_bridge()?;
    let existing = bridge.handle.get_webview_window(label);
    let win = match existing {
        Some(win) => win,
        None if wait_if_profile && profile_exists_at(profile_dir) => {
            ensure_window_for(&bridge, label, profile_dir, title_suffix, false)?
        }
        None => return Ok(Health::BrowserClosed),
    };
    inspect_window(&win)
}

pub fn health(cancel: Arc<AtomicBool>, wait_if_profile: bool) -> R<Health> {
    let bridge = get_bridge()?;
    let dir = default_profile_dir(&bridge);
    health_for(WINDOW_LABEL, &dir, "", cancel, wait_if_profile)
}

const SUBMIT_JS: &str = r#"(() => {
  const PROMPT = __RELAY_PROMPT__;
  const isVisible = el => {
    if (!el || el.nodeType !== 1) return false;
    const st = getComputedStyle(el);
    if (st.display === 'none' || st.visibility === 'hidden' || parseFloat(st.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width >= 10 && r.height >= 10;
  };
  const isDisabled = el => !!(el.disabled || el.getAttribute('aria-disabled') === 'true' || el.readOnly);
  const norm = s => (s || '').replace(/\r\n?/g, '\n').replace(/\u00a0/g, ' ').trim();
  const findComposer = () => {
    const selectors = [
      'textarea[aria-label="Message"]',
      'textarea:not([type="search"])',
      '[contenteditable="true"][role="textbox"]',
      '[role="textbox"][contenteditable="true"]',
      'div[contenteditable="true"]',
      '[contenteditable="plaintext-only"]',
    ];
    let best = null, bestScore = -1;
    for (const sel of selectors) {
      for (const el of document.querySelectorAll(sel)) {
        if (!isVisible(el) || isDisabled(el)) continue;
        const label = ((el.getAttribute('aria-label') || '') + ' ' + (el.getAttribute('placeholder') || '') + ' ' + (el.dataset?.placeholder || '')).toLowerCase();
        if (/\b(search|find|email|password|phone|username|tìm kiếm|mật khẩu)\b/.test(label)) continue;
        const r = el.getBoundingClientRect();
        const labelBonus = /message|nhắn|prompt/.test(label) ? 100000 : 0;
        const score = r.width * Math.min(r.height, 240) + (r.bottom > window.innerHeight * 0.45 ? 50000 : 0) + labelBonus;
        if (score > bestScore) { bestScore = score; best = el; }
      }
    }
    return best;
  };

  const composer = findComposer();
  if (!composer) return { ok: false, reason: 'no_composer' };

  let composerRoot = composer;
  while (composerRoot.parentElement && composerRoot.parentElement !== document.body) {
    const pr = composerRoot.parentElement.getBoundingClientRect();
    if (pr.height > window.innerHeight * 0.34) break;
    composerRoot = composerRoot.parentElement;
  }

  if (window.__relayMuseRun?.observer) {
    try { window.__relayMuseRun.observer.disconnect(); } catch (_) {}
  }

  const beforeUserIds = [];
  const beforeAssistantIds = [];
  for (const el of document.querySelectorAll('[data-message-item]')) {
    const role = el.getAttribute('data-message-role');
    const id = el.getAttribute('data-message-id') || '';
    if (!id) continue;
    if (role === 'user') beforeUserIds.push(id);
    else if (role === 'assistant') beforeAssistantIds.push(id);
  }
  const composerPlaceholder = norm(
    composer.getAttribute('placeholder') ||
    composer.getAttribute('aria-placeholder') ||
    composer.dataset?.placeholder ||
    composerRoot.innerText
  );

  const run = {
    prompt: PROMPT,
    promptNorm: norm(PROMPT),
    composer,
    composerRoot,
    composerPlaceholder,
    beforeUserIds,
    beforeAssistantIds,
    startedAt: Date.now(),
    userSeenAt: 0,
    lastReplyText: '',
    lastReplyAt: 0,
    retriedSubmit: false,
    observer: null,
  };

  const findSendButton = () => {
    const pick = sel => {
      for (const b of composerRoot.querySelectorAll(sel)) {
        if (isVisible(b) && !isDisabled(b)) return b;
      }
      return null;
    };
    for (const sel of [
      'button[aria-label="Send" i]',
      '[role="button"][aria-label="Send" i]',
      'button[data-testid*="composer-send" i]',
      'button[data-testid*="send" i]',
      'button[aria-label*="send message" i]',
      'button[aria-label*="send" i]',
      '[role="button"][aria-label*="send" i]',
      'button[aria-label*="gửi" i]',
      '[role="button"][aria-label*="gửi" i]',
      'button[aria-label*="submit" i]',
      '[role="button"][aria-label*="submit" i]',
    ]) {
      const b = pick(sel);
      if (b) return b;
    }
    const cr = composer.getBoundingClientRect();
    let candidate = null, bestScore = -1e9;
    for (const b of composerRoot.querySelectorAll('button,[role="button"]')) {
      if (!isVisible(b) || isDisabled(b) || b === composer || b.contains(composer)) continue;
      const lbl = ((b.getAttribute('aria-label') || '') + ' ' + (b.title || '') + ' ' + (b.innerText || '') + ' ' + (b.dataset?.testid || '')).toLowerCase();
      if (/(attach|upload|image|photo|file|mic|voice|record|dictate|stop|cancel|close|menu|search|model|plus|add|more|emoji|đính kèm|dừng|hủy|thêm)/.test(lbl)) continue;
      const br = b.getBoundingClientRect();
      if (br.left < cr.left + cr.width * 0.4) continue;
      const score = br.right - Math.abs(br.top - cr.top);
      if (score > bestScore) { bestScore = score; candidate = b; }
    }
    return candidate;
  };

  const triggerSubmit = () => {
    const sendBtn = findSendButton();
    if (sendBtn) {
      sendBtn.click();
      return true;
    }
    composer.focus();
    const opts = { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true };
    composer.dispatchEvent(new KeyboardEvent('keydown', opts));
    composer.dispatchEvent(new KeyboardEvent('keypress', opts));
    composer.dispatchEvent(new KeyboardEvent('keyup', opts));
    return false;
  };
  run.triggerSubmit = triggerSubmit;
  window.__relayMuseRun = run;

  const readComposer = () => norm(composer.tagName === 'TEXTAREA' || composer.tagName === 'INPUT' ? composer.value : composer.innerText);

  composer.focus();
  if (composer.tagName === 'TEXTAREA' || composer.tagName === 'INPUT') {
    const proto = composer.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
    if (setter) setter.call(composer, PROMPT);
    else composer.value = PROMPT;
    composer.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText', data: PROMPT }));
    composer.dispatchEvent(new Event('change', { bubbles: true }));
  } else {
    try {
      const sel = window.getSelection();
      const range = document.createRange();
      range.selectNodeContents(composer);
      sel.removeAllRanges();
      sel.addRange(range);
      document.execCommand('delete', false);
      document.execCommand('insertText', false, PROMPT);
    } catch (_) {}
    if (!readComposer()) {
      try {
        const dt = new DataTransfer();
        dt.setData('text/plain', PROMPT);
        composer.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
      } catch (_) {}
    }
    if (!readComposer()) {
      composer.textContent = PROMPT;
      composer.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText', data: PROMPT }));
    }
  }

  setTimeout(() => { triggerSubmit(); }, 150);

  return { ok: true, tag: composer.tagName, filled: readComposer().length > 0 };
})()"#;

fn build_submit_script(prompt: &str) -> R<String> {
    let prompt_json = serde_json::to_string(prompt).map_err(util::err)?;
    Ok(SUBMIT_JS.replace("__RELAY_PROMPT__", &prompt_json))
}

const POLL_JS: &str = r#"(() => {
  const run = window.__relayMuseRun;
  if (!run) return { state: 'error', detail: 'Phiên gửi Muse Web bị đặt lại giữa chừng.' };
  const isVisible = el => {
    if (!el || el.nodeType !== 1) return false;
    const st = getComputedStyle(el);
    if (st.display === 'none' || st.visibility === 'hidden' || parseFloat(st.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width >= 4 && r.height >= 4;
  };
  const norm = s => (s || '').replace(/\r\n?/g, '\n').replace(/\u00a0/g, ' ').trim();
  const host = (location.hostname || '').toLowerCase();
  const path = (location.pathname || '').toLowerCase();
  const onAuthHost = /(facebook\.com|instagram\.com|accounts\.google\.com|auth\.meta\.com|login\.microsoftonline\.com|appleid\.apple\.com)$/.test(host);
  const onAuthPath = /\/(login|signin|sign-in|auth|oauth|sso|register|signup)(\/|$)/.test(path);
  const hasLoginDialog = [...document.querySelectorAll('[role="dialog"],dialog')].some(d => isVisible(d) && /(log\s*in|sign\s*in|continue with|đăng nhập|create account)/i.test(d.innerText || ''));
  const hasPasswordInput = [...document.querySelectorAll('input[type="password"]')].some(isVisible);
  const bodySample = (document.body?.innerText || '').slice(0, 6000);
  if (/(verify you are human|captcha|cloudflare|turnstile|recaptcha|hcaptcha|security check)/i.test(bodySample)) {
    return { state: 'captcha' };
  }
  if (onAuthHost || onAuthPath || hasLoginDialog || hasPasswordInput) {
    return { state: 'login_required' };
  }

  const composer = run.composer?.isConnected ? run.composer : document.querySelector('textarea[aria-label="Message"], textarea:not([type="search"]), [contenteditable="true"][role="textbox"], div[contenteditable="true"]');
  let composerRoot = run.composerRoot?.isConnected ? run.composerRoot : composer;
  if (composerRoot && composer && !composerRoot.contains(composer)) {
    composerRoot = composer.closest('[data-hatch-chat-composer-anchor], form') || composer;
  }
  const composerVal = composer ? norm(composer.tagName === 'TEXTAREA' || composer.tagName === 'INPUT' ? composer.value : composer.innerText) : '';
  const stillUnsent = !!composerVal && composerVal !== run.composerPlaceholder && (composerVal === run.promptNorm || (run.promptNorm.length >= 10 && composerVal.includes(run.promptNorm.slice(0, 40))));
  const elapsed = Date.now() - run.startedAt;
  if (stillUnsent && elapsed > 850 && !run.retriedSubmit && run.triggerSubmit) {
    run.retriedSubmit = true;
    run.triggerSubmit();
  }
  if (stillUnsent && elapsed > 4500) {
    return { state: 'not_sent', detail: 'Đã nhập nội dung vào Muse Web nhưng trang chưa nhận thao tác gửi. Mở cửa sổ Muse Web để kiểm tra.' };
  }

  const items = [...document.querySelectorAll('[data-message-item]')];
  const roleOf = el => el.getAttribute('data-message-role') || '';
  const idOf = el => el.getAttribute('data-message-id') || '';
  const beforeUsers = run.beforeUserIds || [];
  const beforeAssistants = run.beforeAssistantIds || [];
  const isNewUser = el => roleOf(el) === 'user' && idOf(el) && !beforeUsers.includes(idOf(el));
  const isNewAssistant = el => roleOf(el) === 'assistant' && idOf(el) && !beforeAssistants.includes(idOf(el));

  let userIdx = -1;
  for (let i = items.length - 1; i >= 0; i--) {
    if (isNewUser(items[i])) { userIdx = i; break; }
  }
  if (userIdx < 0 && run.promptNorm.length >= 8) {
    const marker = run.promptNorm.slice(0, Math.min(60, run.promptNorm.length));
    for (let i = items.length - 1; i >= 0; i--) {
      const el = items[i];
      if (roleOf(el) !== 'user') continue;
      const t = norm(el.innerText || '');
      if (t.includes(marker) && !beforeUsers.includes(idOf(el))) { userIdx = i; break; }
    }
  }
  const userItem = userIdx >= 0 ? items[userIdx] : null;
  if (userItem && !run.userSeenAt) run.userSeenAt = Date.now();
  const userText = userItem ? norm(userItem.innerText || '') : '';
  const userSending = !!userItem && (/still sending/i.test(userText) || !!userItem.querySelector('[aria-busy="true"]'));

  let replyIdx = -1;
  for (let i = items.length - 1; i >= 0; i--) {
    if (userIdx >= 0 && i <= userIdx) break;
    if (isNewAssistant(items[i])) { replyIdx = i; break; }
  }
  const replyItem = replyIdx >= 0 ? items[replyIdx] : null;
  const replyBusy = !!replyItem && (!!replyItem.querySelector('[aria-busy="true"]') || replyItem.getAttribute('data-streaming') === 'true');
  const stripChrome = raw => {
    const lines = norm(raw).split('\n').map(l => l.trim()).filter(l => {
      if (!l) return true;
      if (/^\d{1,2}:\d{2}\s*(?:am|pm)?$/i.test(l)) return false;
      if (/^(copy|copied|share|regenerate|retry|like|dislike|good response|bad response|sao chép|chia sẻ|thử lại)$/i.test(l)) return false;
      return true;
    });
    return lines.join('\n').trim();
  };
  const replyText = replyItem ? stripChrome(replyItem.innerText || '') : '';
  if (replyText && replyText !== run.lastReplyText) {
    run.lastReplyText = replyText;
    run.lastReplyAt = Date.now();
  }
  const quietMs = replyText ? Math.max(0, Date.now() - (run.lastReplyAt || Date.now())) : 0;

  const typing = !!document.querySelector('[data-testid="hatch-chat-typing-indicator"]');
  const stopBtn = (() => {
    const direct = document.querySelector('[data-testid="hatch-composer-stop-button"]');
    if (direct && isVisible(direct)) return direct;
    const scope = composerRoot || document;
    for (const b of scope.querySelectorAll('button[aria-label],[role="button"][aria-label]')) {
      if (!isVisible(b)) continue;
      const lbl = (b.getAttribute('aria-label') || '').trim().toLowerCase();
      if (/^(stop|stop generating|cancel response|dừng tạo|dừng lại)$/.test(lbl)) return b;
    }
    return null;
  })();
  const stopVisible = !!stopBtn;
  const generating = typing || stopVisible || replyBusy || (userSending && !replyItem);
  const stuck = !replyItem && !typing && !!userItem && userSending && elapsed > 15000;
  return { state: 'ok', generating, hasReply: !!replyItem && replyText.length > 0, text: replyText, quietMs, sent: !stillUnsent, stuck };
})()"#;

const STOP_JS: &str = r#"(() => {
  if (window.__relayMuseRun?.observer) {
    try { window.__relayMuseRun.observer.disconnect(); } catch (_) {}
  }
  const isVisible = el => {
    if (!el || el.nodeType !== 1) return false;
    const st = getComputedStyle(el);
    if (st.display === 'none' || st.visibility === 'hidden' || parseFloat(st.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width >= 4 && r.height >= 4;
  };
  const direct = document.querySelector('[data-testid="hatch-composer-stop-button"]');
  if (direct && isVisible(direct)) { direct.click(); return true; }
  for (const b of document.querySelectorAll('button[aria-label],[role="button"][aria-label]')) {
    if (!isVisible(b)) continue;
    const lbl = (b.getAttribute('aria-label') || '').trim().toLowerCase();
    if (/^(stop|stop generating|cancel response|dừng tạo|dừng lại)$/.test(lbl)) { b.click(); return true; }
  }
  return false;
})()"#;

const CLEANUP_JS: &str = r#"(() => {
  if (window.__relayMuseRun?.observer) {
    try { window.__relayMuseRun.observer.disconnect(); } catch (_) {}
  }
  return true;
})()"#;

pub fn send_for(
    label: &str,
    profile_dir: &std::path::Path,
    title_suffix: &str,
    text: &str,
    cancel: Arc<AtomicBool>,
    on_chunk: Option<&dyn Fn(&str)>,
) -> R<String> {
    let bridge = get_bridge()?;
    let _guard = loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("Đã dừng.".into());
        }
        match bridge.send_lock.try_lock() {
            Ok(guard) => break guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                thread::sleep(Duration::from_millis(120));
            }
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err("Muse Web đang bận xử lý yêu cầu khác.".into());
            }
        }
    };

    if cancel.load(Ordering::SeqCst) {
        return Err("Đã dừng.".into());
    }

    let first_setup = !window_open_for(label) && !profile_exists_at(profile_dir);
    let win = ensure_window_for(&bridge, label, profile_dir, title_suffix, first_setup)?;
    if first_setup {
        return Err(
            "Đã mở cửa sổ Muse Web (https://muse.ai/). Hãy đăng nhập tài khoản Muse xong rồi gửi lại."
                .into(),
        );
    }

    let wait_ready_until = Instant::now() + Duration::from_secs(12);
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("Đã dừng.".into());
        }
        match inspect_window(&win) {
            Ok(Health::Ready) => break,
            Ok(Health::LoginRequired) => {
                let _ = ensure_window_for(&bridge, label, profile_dir, title_suffix, true);
                return Err("Hãy đăng nhập Muse trong cửa sổ Muse Web vừa mở rồi gửi lại.".into());
            }
            Ok(_) if Instant::now() < wait_ready_until => {
                thread::sleep(Duration::from_millis(350));
            }
            Ok(_) => {
                let _ = ensure_window_for(&bridge, label, profile_dir, title_suffix, true);
                return Err(
                    "Ô nhập chat Muse Web chưa sẵn sàng. Kiểm tra cửa sổ Muse Web vừa mở rồi thử lại."
                        .into(),
                );
            }
            Err(e) if Instant::now() < wait_ready_until => {
                let _ = e;
                thread::sleep(Duration::from_millis(350));
            }
            Err(e) => return Err(e),
        }
    }

    let submit_js = build_submit_script(text)?;
    let submitted = eval_json(&win, &submit_js, Duration::from_secs(10))?;
    if submitted["ok"] != true {
        let _ = ensure_window_for(&bridge, label, profile_dir, title_suffix, true);
        return Err(
            "Không tìm thấy ô nhập chat trên trang Muse Web. Kiểm tra cửa sổ Muse Web.".into(),
        );
    }

    thread::sleep(Duration::from_millis(250));

    let started = Instant::now();
    let mut last_text = String::new();
    let mut last_change = Instant::now();
    let mut last_has_reply = false;

    let outcome = loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = eval_json(&win, STOP_JS, Duration::from_secs(2));
            break Err("Đã dừng.".into());
        }
        if started.elapsed() > Duration::from_secs(240) {
            if last_has_reply && !last_text.is_empty() {
                break Ok(last_text);
            }
            break Err("Hết thời gian chờ phản hồi từ Muse Web.".into());
        }

        let poll = match eval_json(&win, POLL_JS, Duration::from_secs(6)) {
            Ok(v) => v,
            Err(_) => {
                thread::sleep(Duration::from_millis(400));
                continue;
            }
        };

        match poll["state"].as_str() {
            Some("login_required") => {
                let _ = ensure_window_for(&bridge, label, profile_dir, title_suffix, true);
                break Err(
                    "Muse Web yêu cầu đăng nhập lại. Hoàn tất trong cửa sổ Muse Web rồi gửi lại."
                        .into(),
                );
            }
            Some("captcha") => {
                let _ = ensure_window_for(&bridge, label, profile_dir, title_suffix, true);
                break Err(
                    "Muse Web yêu cầu xác minh người dùng. Hãy xác minh trực tiếp trong cửa sổ Muse Web rồi gửi lại."
                        .into(),
                );
            }
            Some("not_sent") => {
                let _ = ensure_window_for(&bridge, label, profile_dir, title_suffix, true);
                break Err(poll["detail"]
                    .as_str()
                    .unwrap_or("Muse Web chưa nhận thao tác gửi.")
                    .into());
            }
            Some("error") => {
                break Err(poll["detail"]
                    .as_str()
                    .unwrap_or("Không đọc được phản hồi từ Muse Web.")
                    .into());
            }
            _ => {}
        }

        if poll["stuck"] == true {
            let _ = ensure_window_for(&bridge, label, profile_dir, title_suffix, true);
            break Err(
                "Muse Web chưa gửi được tin nhắn (kẹt ở trạng thái đang gửi). Kiểm tra cửa sổ Muse Web rồi thử lại."
                    .into(),
            );
        }

        let generating = poll["generating"] == true;
        let has_reply = poll["hasReply"] == true;
        last_has_reply = has_reply;
        let quiet_ms = poll["quietMs"].as_u64().unwrap_or(0);
        let current = poll["text"].as_str().unwrap_or("").trim();
        if !current.is_empty() && current != last_text {
            last_text = current.to_string();
            last_change = Instant::now();
            if let Some(cb) = on_chunk {
                cb(&last_text);
            }
        }

        if has_reply
            && !generating
            && !last_text.is_empty()
            && last_change.elapsed() >= Duration::from_millis(500)
            && quiet_ms >= 400
        {
            if last_text.chars().count() > 100000 {
                break Err("Phản hồi Muse Web quá lớn.".into());
            }
            break Ok(last_text);
        }

        thread::sleep(Duration::from_millis(180));
    };

    let _ = eval_json(&win, CLEANUP_JS, Duration::from_secs(2));
    outcome
}

pub fn send(text: &str, cancel: Arc<AtomicBool>, on_chunk: Option<&dyn Fn(&str)>) -> R<String> {
    let bridge = get_bridge()?;
    let dir = default_profile_dir(&bridge);
    send_for(WINDOW_LABEL, &dir, "", text, cancel, on_chunk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muse_navigation_allows_https_and_blocks_file_and_js() {
        assert!(allowed_muse_navigation("https"));
        assert!(allowed_muse_navigation("about"));
        assert!(!allowed_muse_navigation("file"));
        assert!(!allowed_muse_navigation("javascript"));
        assert!(!allowed_muse_navigation("http"));
    }

    #[test]
    fn submit_script_escapes_unicode_and_quotes() {
        let js = build_submit_script("xin chào \"Muse\" 'test'\nline 2 🦀").unwrap();
        assert!(js.contains("xin chào \\\"Muse\\\""));
        assert!(js.contains("window.__relayMuseRun"));
    }
}
