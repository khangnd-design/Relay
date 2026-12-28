"""Run a synthetic end-to-end Orchestrator pass in the bundled Windows WebView2."""
import json
from pathlib import Path
import time
from tempfile import TemporaryDirectory
from threading import Event
from unittest.mock import patch

import ui
import gemini_skills
from desktop import _on_ui
import smoke_ui
from providers import Result
from relay import App, order


GOAL = 'Tinh chỉnh Composer và kiểm tra phím tắt.'
PLAN = json.dumps({'tasks': [
    {'title': 'Tinh chỉnh Composer', 'instructions': 'Căn nút gửi và bộ chọn skill.',
     'acceptance': 'Bản xem trước hiển thị đúng thứ tự.'},
    {'title': 'Kiểm tra bàn phím', 'instructions': 'Thử Enter và Shift+Enter.',
     'acceptance': 'Enter gửi, Shift+Enter xuống dòng.'},
]}, ensure_ascii=False)


class TestWebViewOrchestrator:
    def runTest(self, capture_dir=None, *, include_chat=False):
        errors, finished = [], Event()
        captures = []
        release_chat = Event()
        codex_runs = []

        def runner(key, model, prompt, folder, cancel, emit):
            if not folder:
                if not release_chat.wait(10):
                    raise TimeoutError('Direct chat test did not release the mock response')
                return Result('ok', smoke_ui.ANSWER)
            if 'Muse ↔ Codex' in prompt:
                codex_runs.append((key, model, folder))
                return Result('ok', 'Codex đã triển khai nút gửi và kiểm tra phím tắt đạt.')
            return Result('ok', smoke_ui.ANSWER)

        def save_capture(window, name):
            from System.IO import MemoryStream
            from Microsoft.Web.WebView2.Core import CoreWebView2CapturePreviewImageFormat as Format
            stream = MemoryStream()
            try:
                time.sleep(.24)
                task = _on_ui(window, lambda: window.native.webview.CoreWebView2.CapturePreviewAsync(Format.Png, stream))
                if not task.Wait(5000):
                    raise TimeoutError('WebView2 screenshot timed out')
                png = bytes(stream.ToArray())
                assert png.startswith(b'\x89PNG') and len(png) > 2048
                if capture_dir is not None:
                    path = Path(capture_dir) / name
                    path.parent.mkdir(exist_ok=True)
                    path.write_bytes(png)
                captures.append(name)
            finally:
                stream.Dispose()

        def planner(level, prompt, folder, cancel, emit):
            assert level == 'high' and GOAL in prompt and Path(folder) == project
            return Result('ok', PLAN)

        def reviewer(level, prompt, folder, cancel, emit):
            assert level == 'high' and 'Tinh chỉnh Composer' in prompt and 'Codex đã triển khai' in prompt
            return Result('ok', 'Yêu cầu đạt. Bằng chứng được ghi nhận. Duyệt kết quả.')

        def ready(window, bridge):
            js = window.evaluate_js

            def wait(expression, timeout=12):
                deadline = time.monotonic() + timeout
                while time.monotonic() < deadline:
                    if js('Boolean(' + expression + ')'):
                        return
                    time.sleep(.05)
                raise AssertionError('Timed out ' + expression + ': ' + str(js('[document.body.innerText,window.errors]')))

            def click(selector):
                wait('document.querySelector(' + json.dumps(selector) + ') && !document.querySelector(' +
                     json.dumps(selector) + ').disabled')
                js('document.querySelector(' + json.dumps(selector) + ').click()')

            def value(selector, text):
                encoded = json.dumps(text)
                js('(() => { const el=document.querySelector(' + json.dumps(selector) + '); el.value=' + encoded +
                   '; el.dispatchEvent(new InputEvent("input",{bubbles:true,inputType:"insertText"})); })()')

            def key(name, *, ctrl=False, shift=False, composing=False):
                opts = dict(key=name, ctrlKey=ctrl, shiftKey=shift, isComposing=composing,
                            bubbles=True, cancelable=True)
                return js('document.querySelector("#prompt").dispatchEvent(new KeyboardEvent("keydown",' +
                          json.dumps(opts) + '))')

            def current_draft(text):
                wait('!document.querySelector("#newChat").disabled && document.querySelector("#prompt").value===' +
                     json.dumps(text))

            def check_inspector(expanded):
                expected = json.dumps(expanded)
                wait('document.querySelector("#inspectToggle").getAttribute("aria-expanded")==="' + expected +
                     '" && Boolean(document.querySelector("#inspector")?.getClientRects().length)===' + expected)
                if expanded and js('document.querySelector("#flow").hidden'):
                    settings = app.settings()
                    route = order(settings)
                    spark = app.spark.status()
                    if settings['fallback'] and spark['enabled'] and spark['hasKey']:
                        route.append('spark')
                    wait('document.querySelector("#routeList [data-provider]")')
                    actual = js('Array.from(document.querySelectorAll("#routeList [data-provider]"), '
                                'el=>el.dataset.provider)')
                    assert actual == route, (actual, route)

            try:
                def activate_renderer():
                    window.native.Opacity = .01
                    window.native.ShowInTaskbar = False
                    window.native.Show()
                _on_ui(window, activate_renderer)
                wait("document.body.dataset.ready === 'true'")
                assert js('!document.querySelector("#museWorkspace") && !document.querySelector("#progress")')
                assert js('document.querySelector("#autoSkillInfo")?.textContent.includes("Luôn bật")')
                if include_chat:
                    direct_question = 'Trò chuyện trực tiếp khi chưa chọn thư mục.'
                    with patch.object(bridge, '_dialog', return_value=None) as picker:
                        assert app.path == '' and not app.history()
                        click('#directChat')
                        assert js('document.querySelector("#notes").hidden && document.querySelector("#handoff").hidden')
                        assert js('document.querySelector("#projectPlan").hidden && document.querySelector("#folderTitle").hidden')
                        expanded = js('document.querySelector("#inspectToggle").getAttribute("aria-expanded")')
                        assert expanded in ('true', 'false')
                        if expanded == 'false':
                            click('#inspectToggle')
                        check_inspector(True)
                        click('#inspectClose')
                        check_inspector(False)
                        click('#inspectToggle')
                        check_inspector(True)
                        if expanded == 'false':
                            click('#inspectToggle')
                            check_inspector(False)

                        current_draft('')
                        js('document.querySelector("#prompt").focus()')
                        assert js('document.documentElement.dataset.theme') == 'dark'
                        assert js('document.querySelector("#main").scrollWidth <= document.querySelector("#main").clientWidth + 1')
                        save_capture(window, 'direct-start.png')
                        click('#theme')
                        wait("document.documentElement.dataset.theme === 'light'")
                        save_capture(window, 'direct-light.png')
                        click('#theme')
                        wait("document.documentElement.dataset.theme === 'dark'")

                        if expanded == 'false':
                            assert not key('i', ctrl=True)
                            check_inspector(True)
                        for control, read in (('switchFallback', lambda: app.settings()['fallback']),
                                              ('switchLead', app.lead_worker)):
                            initial = read()
                            for on in (not initial, initial):
                                click('#' + control)
                                wait('!document.querySelector("#' + control + '").disabled && '
                                     'document.querySelector("#' + control + '").getAttribute("aria-checked")==="' +
                                     json.dumps(on) + '"')
                                assert read() == on
                                check_inspector(True)
                        click('#routeEdit')
                        wait('!document.querySelector("#menu").hidden')
                        assert not key('Escape') or js('document.querySelector("#menu").hidden')
                        wait('document.querySelector("#menu").hidden')
                        if expanded == 'false':
                            key('Escape')
                            check_inspector(False)

                        click('#quickStart button')
                        wait('document.querySelector("#prompt").value.trim() && !document.querySelector("#send").disabled')
                        assert not js('document.querySelector("#confirmDialog").open')
                        assert not app.history() and not bridge._busy()
                        prepared = js('document.querySelector("#prompt").value')
                        click('#quickStart button:last-child')
                        current_draft(prepared)
                        value('#prompt', '')
                        current_draft('')
                        assert js('document.querySelector("#send").disabled')
                        click('#searchNav')
                        wait('document.querySelector("#modal").open && document.querySelector("#content input[type=search]")')
                        click('#cancel')
                        wait('!document.querySelector("#modal").open')
                        current_draft('')

                        # Multi-conversation draft preservation without a folder.
                        first_draft = 'Bản nháp ở hội thoại mặc định.'
                        value('#prompt', first_draft)
                        key('N', ctrl=True, shift=True)
                        current_draft('')
                        assert app.conversation() and not app.history()
                        assert js('document.querySelectorAll(".conv-row").length') == 2
                        click('.conv-item[aria-current=false]')
                        current_draft(first_draft)
                        assert app.conversation() == ''
                        edited = 'Bản nháp vừa sửa, chưa gửi.'
                        value('#prompt', edited)
                        click('.conv-item[aria-current=false] + .conv-del')
                        click('#yes')
                        wait('!document.querySelector(".conv-item[aria-current=false]")')
                        current_draft(edited)
                        assert not app.history() and app.conversation() == ''

                        value('#prompt', direct_question)
                        assert key('Enter', shift=True) and key('Enter', composing=True)
                        assert not js('document.querySelector("#confirmDialog").open')
                        assert not key('Enter')
                        wait('document.querySelector("#confirmDialog").open')
                        assert app.path == '' and not app.history(), 'Sent before direct consent'
                        click('#yes')
                        wait('document.querySelector("#newChat").disabled')
                        assert js('["#newChat", "#directChat", "#recent .project-item"].every(s=>document.querySelector(s).disabled)')
                        assert not key('N', ctrl=True, shift=True)
                        value('#prompt', '/new')
                        key('Enter')
                        assert js('document.querySelector("#prompt").value') == '/new'
                        assert app.conversation() == '' and app.path == ''
                        release_chat.set()
                        wait('document.querySelector(".rt-answer pre code")?.textContent === "print(42)" '
                             '&& !document.querySelector(".rt-live") && !document.querySelector("#newChat").disabled')
                        current_draft('/new')
                        value('#prompt', '')
                        assert js('document.querySelector(".rt-user .rt-body").textContent') == direct_question
                        assert app.path == '' and not bridge._busy()
                        assert [m['text'] for m in app.history()] == [direct_question, smoke_ui.ANSWER]

                        # Consent belongs to the current chat, even for two chats without a folder.
                        value('#prompt', '/new')
                        wait('!document.querySelector("#slashMenu").hidden')
                        assert not key('Enter')
                        wait('document.querySelector("#main").classList.contains("empty")')
                        value('#prompt', 'Chưa cho phép chuyển model ở đây.')
                        click('#send')
                        wait('document.querySelector("#confirmDialog").open')
                        click('#no')
                        current_draft('Chưa cho phép chuyển model ở đây.')
                        assert not app.history()
                        click('.conv-item[aria-current=true] + .conv-del')
                        click('#yes')
                        wait('document.querySelector(".rt-answer") && document.querySelectorAll(".conv-row").length===1')
                        current_draft('')
                        assert app.conversation() == ''
                        direct_history = [direct_question, smoke_ui.ANSWER]
                        save_capture(window, 'direct-reply.png')
                        picker.assert_not_called()

                    smoke_ui.exercise(window, bridge, app, project)
                    # Selecting a routing preset may not silently enable project writes.
                    value('#prompt', '/readonly')
                    click('#send')
                    wait('!document.querySelector("#policyBtn").disabled && document.querySelector("#ctxCheckout").classList.contains("readonly")')
                    click('#policyBtn')
                    click('#menu button:nth-of-type(2)')
                    wait('!document.querySelector("#policyBtn").disabled')
                    assert app.read_only() and 'Chỉ đọc' in js('document.querySelector("#ctxCheckout").textContent')
                    value('#prompt', '/readonly')
                    click('#send')
                    wait('!document.querySelector("#policyBtn").disabled && !document.querySelector("#ctxCheckout").classList.contains("readonly")')
                    assert not app.read_only()
                    value('#prompt', '/skills')
                    click('#send')
                    wait('document.querySelector("#modal").open && document.querySelector("#content .poprow")')
                    click('#content .poprow')
                    current_draft('# Mock skill\nNo local data')
                    value('#prompt', '')
                    assert app.history()[-1]['text'] == smoke_ui.ANSWER
                    click('#theme')
                    wait("document.documentElement.dataset.theme === 'dark'")
                    click('#projectPlan')
                else:
                    # Opening directly into a project activates Orchestrator automatically.
                    wait('!document.querySelector("#flow").hidden')

                click('#settings')
                click('.spark-button')
                wait('document.querySelector("#sparkCap")')
                assert js('!document.querySelector("#sparkEnabled").checked')
                click('#cancel')
                click('#handoff')
                wait('document.querySelector("#state-goal")')
                click('#cancel')

                wait('!document.querySelector("#flow").hidden && document.querySelector("#planGoal")')
                open_panel = js('document.querySelector("#inspector").hidden')
                if open_panel:
                    click('#inspectToggle')
                click('#bridgeCheck')
                wait('document.querySelector("#bridgeLabel").dataset.tone === "success"')
                if open_panel:
                    click('#inspectClose')
                click('#plan-medium')
                wait('document.querySelector("#planList").textContent.includes("Neon Medium")')
                click('#plan-high')
                wait('document.querySelector("#planList").textContent.includes("Neon High")')
                value('#planGoal', GOAL)
                save_capture(window, 'orchestrator-plan.png')

                # Single confirmation runs Neon Plan -> Muse <-> Codex -> Neon Review automatically.
                click('#planStart')
                wait('document.querySelector("#confirmDialog").open')
                click('#yes')
                wait('document.querySelector(".feedback")?.textContent.includes("Yêu cầu đạt")', timeout=18)
                assert mstatus.call_count >= 2  # bridgeCheck + pair_run
                assert msend.call_count >= 2    # propose + critique
                assert len(codex_runs) >= 1
                assert js('!document.querySelector("#taskWeb")')
                if board := app.board.get(str(project)):
                    if board['tasks'][0].get('feedback') != 'Yêu cầu đạt. Bằng chứng được ghi nhận. Duyệt kết quả.':
                        raise AssertionError(board)
                    if board['tasks'][0]['status'] != 'review':
                        raise AssertionError('Neon must not auto-approve a task')
                else:
                    raise AssertionError('Plan was not saved')
                save_capture(window, 'orchestrator-review.png')

                wait('document.querySelectorAll("#planList .jump-task").length === 2')
                if open_panel:
                    click('#inspectToggle')
                click('#planList button:last-child')
                wait('document.querySelectorAll("details.task")[1].open')
                js('document.querySelectorAll("details.task")[1].open=false;document.querySelector("#flow").scrollTop=0;void 0')
                if open_panel:
                    wait('document.querySelector("#inspector").hidden')

                click('#approveTask')
                wait('document.querySelector(".task.current")?.textContent.includes("Kiểm tra bàn phím")')
                assert app.board.get(str(project))['tasks'][0]['status'] == 'done'
                wait('document.querySelector("#planTotal").textContent === "1 / 2"')
                click('#toChat')
                wait('document.querySelector("#flow").hidden')
                click('#projectPlan')
                wait('document.querySelector(".task.current")?.textContent.includes("Kiểm tra bàn phím")')
                if include_chat:
                    click('#toChat')
                    wait('document.querySelector("#flow").hidden')
                    assert app.path == str(project)
                    assert [m['text'] for m in app.history()] == [smoke_ui.QUESTION, smoke_ui.ANSWER]
                    click('#directChat')
                    wait('document.querySelectorAll(".rt-answer").length === 1 '
                         '&& document.querySelector(".rt-user .rt-body")?.textContent === ' +
                         json.dumps(direct_question))
                    assert app.path == '' and [m['text'] for m in app.history()] == direct_history
                    assert [m['text'] for m in app.mem.history(str(project))] == [smoke_ui.QUESTION, smoke_ui.ANSWER]
                    assert App(app.base, online=False).history() == app.history()
            except Exception as exc:
                errors.append(exc)
            finally:
                release_chat.set()
                finished.set()
                try:
                    if errors:
                        window.run_js('window.pywebview.api.shutdown()')
                    else:
                        window.destroy()  # Exercise the normal native close path and draft guard.
                    if not window.events.closed.wait(6):
                        window.run_js('window.pywebview.api.shutdown()')
                        raise TimeoutError('WebView did not close')
                except Exception as exc:
                    errors.append(exc)
                    window.destroy()

        muse_replies = iter(['[CHUYỂN CODEX: Triển khai nút gửi và kiểm tra phím tắt.]',
                             '[ĐẠT]\nĐã kiểm tra đầy đủ tiêu chí nghiệm thu.'])

        def fake_muse_send(prompt, exchange):
            return next(muse_replies, '[ĐẠT]\nĐạt yêu cầu.')

        with (TemporaryDirectory() as temp, patch('memory._git_status', return_value=''),
              patch('desktop._muse_cli', return_value=None),
              patch('desktop.muse_mcp.status', return_value={
                  'model': 'muse-spark-1.3', 'endpoint': 'http://127.0.0.1:8787/v1'}) as mstatus,
              patch('project_state._git_snapshot', return_value=('', '')),
              patch('project_state.is_git_repo', return_value=False),
              patch.object(gemini_skills, 'auto_context', return_value={'active': [], 'text': ''}),
              patch.object(gemini_skills, 'catalog', return_value=[
                  dict(id='frontend-ui-craft', name='Frontend UI Craft', description='UI design',
                       size=10, suggested=True)]),
              patch.object(gemini_skills, 'instructions', return_value='# Mock skill\nNo local data')):
            project = (Path(temp) / 'Relay Desktop').resolve()
            project.mkdir()
            app = App(project.parent / 'data', online=False, runner=runner)
            if include_chat:
                app.mem.open(str(project))
            else:
                app.open(project)
            app.planner, app.reviewer = planner, reviewer
            app.muse_status = mstatus
            app.muse_sender = patch.object(app, 'muse_sender', side_effect=fake_muse_send).start()
            msend = app.muse_sender
            try:
                ui.run(app, ready=ready, hidden=True)
            finally:
                patch.stopall()
            if errors:
                raise errors[0]
            assert finished.is_set()
            assert app.board.get(str(project))['tasks'][0]['status'] == 'done'
            assert len(captures) == (5 if include_chat else 2)
        if include_chat:
            print('Direct chat, Muse MCP and project switch passed')
        print('Orchestrator WebView2 smoke test passed')


if __name__ == '__main__':
    TestWebViewOrchestrator().runTest(capture_dir='.preview')
