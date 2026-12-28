"""Relay for Windows. Only bundled markup has access to the desktop API."""
from pathlib import Path
import ctypes
import threading

import webview
from desktop import Bridge, _on_ui


ROOT = Path(__file__).resolve().parent


def document(theme='dark'):
    def read(name):
        return (ROOT / 'frontend' / name).read_text(encoding='utf-8')

    html = read('index.html').replace('%%theme%%', theme)
    for file in ('style.css', 'transcript.css', 'flow.css', 'shell.css', 'icons.js', 'transcript.js', 'app.js'):
        html = html.replace('%%' + file + '%%', read(file))
    html = html.replace('/*%%flow.js%%*/', read('flow.js'))
    return html.replace('/*%%inspector.js%%*/', read('inspector.js'))


def _size():
    user = ctypes.windll.user32
    user.SetProcessDPIAware()
    scale = user.GetDpiForSystem() / 96 if hasattr(user, 'GetDpiForSystem') else 1
    return min(1280, int(user.GetSystemMetrics(0) / scale) - 36), min(836, int(user.GetSystemMetrics(1) / scale) - 84)


def run(app, *, ready=None, hidden=False):
    bridge = Bridge(app)
    webview.settings['ALLOW_FILE_URLS'] = False
    width, height = _size()
    window = webview.create_window(
        'Relay', html=document(bridge._theme), js_api=bridge, width=width, height=height,
        min_size=(min(820, width), min(550, height)), hidden=hidden, text_select=True,
        background_color='#151619' if bridge._theme == 'dark' else '#F6F7F9',
    )
    bridge._window = window
    closing = threading.Event()
    interactive = threading.Event()

    def set_chrome(theme):
        def apply():
            from webview.platforms.winforms import DwmSetWindowAttribute
            hwnd = window.native.Handle.ToInt32()
            dark = theme != 'light'
            DwmSetWindowAttribute(hwnd, 20, int(dark))
            DwmSetWindowAttribute(hwnd, 35, 0x191615 if dark else 0xF9F7F6)
        _on_ui(window, apply)
        interactive.set()
        return True

    def shutdown():
        if not closing.is_set():
            closing.set()
            if app.busy():
                app.stop()
                app.worker.join()
            window.destroy()

    def on_close():
        if closing.is_set():
            return not app.busy()
        if not interactive.is_set() and not app.busy():
            return True
        # FormClosing runs on the GUI thread. Never block it waiting on JS.
        window.native.webview.ExecuteScriptAsync('window.relayClose()')
        return False

    def lock_navigation():
        loaded = False
        def block_external(sender, event):
            nonlocal loaded
            if loaded:
                event.Cancel = True
            loaded = True
        native = window.native.webview
        native.AllowExternalDrop = False
        native.NavigationStarting += block_external

    window.expose(set_chrome, shutdown)
    window.events.before_show += lock_navigation
    window.events.closing += on_close
    if ready:
        window.events.loaded += lambda: ready(window, bridge)
    webview.start(gui='edgechromium', icon=str(ROOT / 'relay.ico'), private_mode=True)

