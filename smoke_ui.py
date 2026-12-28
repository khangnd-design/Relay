r"""Run with .venv\Scripts\python.exe smoke_ui.py on Windows with WebView2."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event
from time import monotonic, sleep
from unittest.mock import patch

import ui
from providers import Result
from relay import App


QUESTION = 'Hãy tạo ví dụ Python.'
ANSWER = 'Đã tạo ví dụ.\n\n~~~python\nprint(42)\n~~~'
NOTE = 'Ưu tiên ví dụ Python ngắn.'


def exercise(window, bridge, app, project):
    js = window.evaluate_js

    def wait_for(expression, timeout=12):
        deadline = monotonic() + timeout
        while monotonic() < deadline:
            if js(f'Boolean({expression})'):
                return
            sleep(.08)
        details = js("""['#err', '#toast', '#askTitle', '#flowStatus']
                         .map(s => document.querySelector(s)?.textContent).filter(Boolean)""")
        raise AssertionError(f'Timed out waiting for {expression}. UI messages: {details}')

    def click(selector):
        node = f'document.querySelector({json.dumps(selector)})'
        wait_for(f'{node} && !{node}.disabled')
        js(f'{node}.click()')

    def type_text(selector, text):
        wait_for(f'document.querySelector({json.dumps(selector)})')
        js(f"""(() => {{
            const node = document.querySelector({json.dumps(selector)});
            node.focus();
            node.value = {json.dumps(text)};
            node.dispatchEvent(new InputEvent('input', {{bubbles: true, inputType: 'insertText'}}));
        }})()""")

    wait_for("document.body.dataset.ready === 'true'")
    click('#recent button.project-item')
    wait_for(f"document.querySelector('#crumb').textContent.includes({json.dumps(project.name)})")
    wait_for("!document.querySelector('#flow').hidden")
    assert app.path == str(project)
    click('#toChat')
    wait_for("document.querySelector('#flow').hidden")
    type_text('#prompt', QUESTION)
    click('#send')
    wait_for("document.querySelector('#confirmDialog').open")
    assert not app.history(), 'A request was sent before consent'
    click('#yes')
    wait_for("document.querySelector('.rt-answer pre code')?.textContent === 'print(42)' "
             "&& !document.querySelector('.rt-live') && !document.querySelector('#notes').disabled")
    assert js("document.querySelectorAll('.rt-answer').length") == 1
    assert js("document.querySelector('.rt-user .rt-body').textContent") == QUESTION
    assert [m['text'] for m in app.history()] == [QUESTION, ANSWER]

    assert js('document.documentElement.dataset.theme') == 'dark'
    click('#theme')
    wait_for("document.documentElement.dataset.theme === 'light'")
    click('#notes')
    wait_for("document.querySelector('#modal').open")
    type_text('#noteText', NOTE)
    click('#actions .primary')
    wait_for("!document.querySelector('#modal').open")
    assert app.notes() == NOTE
    assert bridge._theme == 'light'
    assert not bridge._busy()


def main():
    errors = []
    finished = Event()

    def runner(key, model, prompt, folder, cancel, emit):
        assert folder == str(project) and QUESTION in prompt
        emit('text', 'Đang chuẩn bị…')
        return Result('ok', ANSWER)

    def ready(window, bridge):
        # pywebview logs exceptions in event handlers instead of re-raising them.
        try:
            exercise(window, bridge, app, project)
        except Exception as exc:
            errors.append(exc)
        finally:
            finished.set()
            try:
                window.run_js('window.pywebview.api.shutdown()')
                if not window.events.closed.wait(5):
                    raise TimeoutError('Relay did not close after shutdown()')
            except Exception as exc:
                errors.append(exc)
                window.destroy()

    with TemporaryDirectory() as temp, patch('memory._git_status', return_value=''):
        project = Path(temp).resolve() / 'Dự án mẫu'
        project.mkdir()
        app = App(project.parent / 'data', runner=runner, online=False)
        app.mem.open(str(project))
        ui.run(app, ready=ready, hidden=True)
        if errors:
            raise errors[0]
        assert finished.is_set(), 'The window closed before the smoke test completed'
    print('Relay WebView2 smoke test passed')


if __name__ == '__main__':
    main()
