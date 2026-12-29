// The packaged Rust host exposes the same narrow request contract as pywebview.
// Browser-only previews and the legacy Python test harness keep their own host.
(() => {
  if (!window.__TAURI__) return;
  const invoke = window.__TAURI__.core.invoke;
  window.pywebview = {api: {
    request: (action, payload = {}) => invoke('request', {action, payload}),
    poll: () => invoke('poll'),
    set_chrome: theme => invoke('set_chrome', {theme}),
    shutdown: () => invoke('shutdown')
  }};
  window.addEventListener('DOMContentLoaded', () => {
    window.dispatchEvent(new Event('pywebviewready'));
  }, {once: true});
})();
