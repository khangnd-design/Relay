"""Offline provider boundary tests. No subprocess or account is used."""
from io import BytesIO
import json
from threading import Event
import unittest
from unittest.mock import patch

from providers import Decoder, Result, _run_cli, environment, is_quota_error


def decoder(key='codex'):
    return Decoder(key, lambda *_: None)


def failed(d, error='HTTP 429'):
    if d.key == 'codex':
        d.feed({'type': 'turn.failed', 'error': error})
    else:
        d.feed({'event': 'result', 'result': {'status': 'ERROR', 'error': error}})
    return d.finish(1)


def item(d, event, kind, identifier, **fields):
    d.feed({'type': 'item.' + event, 'item': dict(type=kind, id=identifier, **fields)})


def step(d, state, **fields):
    d.feed({'event': 'step_update', 'step_update': dict(step_type='tool', state=state, **fields)})


class ProviderBoundaries(unittest.TestCase):
    def test_decoder_ignores_malformed_updates(self):
        for key, event in [('codex', None), ('gemini', []),
                           ('codex', {'type': 'item.completed'}),
                           ('codex', {'type': 'item.completed', 'item': 'bad'}),
                           ('codex', {'type': 'item.started', 'item': None}),
                           ('gemini', {'event': 'step_update'}),
                           ('gemini', {'event': 'step_update', 'step_update': 'bad'})]:
            with self.subTest(event=event):
                d = decoder(key)
                d.feed(event)
                self.assertIsNone(d.error)
                self.assertFalse(d.pending)
                self.assertFalse(d.completed)

    def test_decoder_rejects_malformed_results(self):
        for event in ({'event': 'result'}, {'event': 'result', 'result': None},
                      {'event': 'result', 'result': {'status': 'SUCCESS', 'response': ['bad']}}):
            with self.subTest(event=event):
                d = decoder('gemini')
                d.feed(event)
                self.assertEqual(d.finish(0), Result('error', 'CLI trả về event result không hợp lệ.'))

    def test_file_change_keeps_only_valid_paths(self):
        actions = []
        d = Decoder('codex', lambda kind, text: actions.append(text))
        item(d, 'started', 'file_change', 'a', changes=None)
        item(d, 'completed', 'file_change', 'a', changes=[None, 'bad', {}, {'path': 1}, {'path': 'src/a.py'}])
        self.assertFalse(d.pending)
        self.assertEqual(actions[-1], 'Đã chạy · Sửa tệp a.py')

    def run_stream(self, key, events, emit=lambda *_: None):
        with patch('providers.sp.Popen') as spawn:
            proc = spawn.return_value
            proc.poll.return_value = proc.returncode = 0
            proc.stdin = BytesIO()
            proc.stdout = BytesIO(b''.join(json.dumps(e).encode() + b'\n' for e in events))
            proc.stderr = BytesIO()
            return _run_cli(key, ['cli'], b'', '.', Event(), emit, direct=True)

    def test_cli_handles_malformed_events_in_direct_chat(self):
        result = self.run_stream('gemini', [{'event': 'step_update', 'step_update': 'bad'},
                                            {'event': 'result'}])
        self.assertEqual(result, Result('error', 'CLI trả về event result không hợp lệ.'))
        result = self.run_stream('codex', [{'type': 'item.started', 'item': 'bad'},
                                           {'type': 'item.completed', 'item': {'type': 'agent_message', 'text': 'OK'}},
                                           {'type': 'turn.completed'}])
        self.assertEqual(result, Result('ok', 'OK'))

    def test_cli_redacts_unexpected_decoder_failure(self):
        def fail_emit(*_):
            raise RuntimeError('emit failed token=example01234567')

        result = self.run_stream('codex', [
            {'type': 'item.completed', 'item': {'type': 'agent_message', 'text': 'partial'}},
            {'type': 'turn.completed'},
        ], fail_emit)
        self.assertEqual(result.state, 'error')
        self.assertIn('emit failed', result.message)
        self.assertNotIn('example01234567', result.message)

    def test_explicit_throttle_in_failed_event(self):
        self.assertFalse(is_quota_error('HTTP 429'))
        for key in ('codex', 'gemini', 'claude'):
            for error in ('HTTP 429', 'HTTP/2 429', 'unexpected status 429 Too Many Requests',
                          '429 Too Many Requests', {'status_code': 429}, {'httpStatus': '429'},
                          {'code': 429, 'message': 'Too many requests'}, {'code': 'usage_limit_reached'}):
                with self.subTest(key=key, error=error):
                    self.assertEqual(failed(decoder(key), error).state, 'quota')

    def test_non_provider_limits_do_not_trigger_fallback(self):
        for key in ('codex', 'gemini'):
            for error in ('429 tokens remaining', 'error at line 429', 'HTTP 4290',
                          'tool failed with HTTP 429', 'MCP reported status 429',
                          'HTTP 429 billing cap', 'HTTP 429 blocked by policy',
                          'authentication required, quota exceeded', 'quota exceeded: account suspended',
                          {'code': 429, 'type': 'permission_denied'},
                          {'status': 429, 'code': 'account_restricted'},
                          {'status': 429, 'source': 'tool'},
                          {'code': 429, 'error': {'type': 'billing_hard_limit_reached'}},
                          {'message': 'failed', 'output': 'HTTP 429', 'response': 'quota exceeded'}):
                with self.subTest(key=key, error=error):
                    self.assertEqual(failed(decoder(key), error).state, 'error')

    def test_stderr_and_successful_messages_are_not_limits(self):
        d = decoder()
        item(d, 'completed', 'agent_message', 'msg', text='HTTP 429 quota exceeded')
        item(d, 'completed', 'command_execution', 'cmd', aggregated_output='HTTP 429')
        self.assertEqual(d.finish(1, 'HTTP 429').state, 'error')
        d.feed({'type': 'turn.failed', 'error': 'unknown'})
        self.assertEqual(d.finish(1, 'quota exceeded').state, 'error')
        d = decoder('gemini')
        step(d, 'FAILED', step_index=0, error='HTTP 429')
        d.feed({'event': 'result', 'result': {'status': 'SUCCESS', 'response': 'HTTP 429'}})
        self.assertEqual(d.finish(0).state, 'ok')

    def test_transient_error_yields_to_final_outcome(self):
        d = decoder()
        d.feed({'type': 'error', 'message': 'HTTP 429'})
        self.assertEqual(d.finish(1).state, 'quota')
        self.assertEqual(d.finish(0).state, 'error')
        item(d, 'completed', 'agent_message', 'msg', text='Done')
        d.feed({'type': 'turn.completed'})
        self.assertEqual(d.finish(0).state, 'ok')
        self.assertEqual(failed(d, '403 forbidden').state, 'error')

    def test_unfinished_codex_tool_blocks_transfer(self):
        for kind in ('command_execution', 'file_change', 'mcp_tool_call', 'web_search',
                     'collab_tool_call', 'custom_tool_call'):
            with self.subTest(kind=kind):
                d = decoder()
                item(d, 'started', kind, 'a')
                item(d, 'started', kind, 'b')
                item(d, 'completed', kind, 'b')
                item(d, 'completed', 'agent_message', 'a', text='Working')
                result = failed(d)
                self.assertEqual(result.state, 'error')
                self.assertIn('công cụ chưa hoàn tất', result.message)
                item(d, 'completed', kind, 'a', status='failed')
                self.assertEqual(failed(d).state, 'quota')

    def test_antigravity_tracks_step_index_including_zero(self):
        d = decoder('claude')
        step(d, 'RUNNING', step_index=0, tool_name='write')
        step(d, 'RUNNING', step_index=0, tool_name='write')
        step(d, 'RUNNING', step_index=1, tool_name='write')
        step(d, 'DONE', step_index=1)
        self.assertEqual(failed(d, 'quota exceeded').state, 'error')
        step(d, 'FAILED', step_index=0)
        self.assertEqual(failed(d, 'quota exceeded').state, 'quota')

    def test_idless_starts_are_counted_separately(self):
        d = decoder('gemini')
        step(d, 'RUNNING', tool_name='write')
        step(d, 'RUNNING', tool_name='write')
        step(d, 'DONE', tool_name='write')
        step(d, 'DONE', tool_name='read')
        self.assertEqual(failed(d).state, 'error')
        step(d, 'DONE', tool_name='write')
        self.assertEqual(failed(d).state, 'quota')

    def test_duplicate_read_file_updates_preserve_success_and_actions(self):
        actions = []
        d = Decoder('gemini', lambda kind, text: actions.append(text) if kind == 'action' else None)
        files = ['PLAN.md', 'SPEC.md', 'pyproject.toml']
        for path in files:
            for state in ('RUNNING', 'RUNNING', 'DONE'):
                step(d, state, tool_name='read_file', tool_info={'parameters': {'Path': path}})
        d.feed({'event': 'result', 'result': {'status': 'SUCCESS', 'response': 'Đã phân tích'}})
        self.assertEqual(d.finish(0).state, 'ok')
        self.assertEqual(actions, ['Đã chạy · read_file · ' + path for path in files])

    def test_done_for_another_file_never_closes_unfinished_read(self):
        d = decoder('gemini')
        step(d, 'RUNNING', tool_name='read_file', tool_info={'parameters': {'Path': 'private.md'}})
        step(d, 'DONE', tool_name='read_file', tool_info={'parameters': {'Path': 'SPEC.md'}})
        result = failed(d)
        self.assertEqual(result.state, 'error')
        self.assertIn('read_file', result.message)
        self.assertNotIn('private.md', result.message)
        step(d, 'DONE', tool_name='read_file', tool_info={'parameters': {'Path': 'private.md'}})
        self.assertEqual(failed(d).state, 'quota')

    def test_batched_reads_with_the_same_basename_stay_separate(self):
        d = decoder('gemini')
        for path in ('one/PLAN.md', 'two/PLAN.md'):
            step(d, 'RUNNING', step_index=0, tool_name='read_file', tool_info={'parameters': {'Path': path}})
        step(d, 'DONE', step_index=0, tool_name='read_file', tool_info={'parameters': {'Path': 'two/PLAN.md'}})
        self.assertEqual(failed(d).state, 'error')
        step(d, 'DONE', step_index=0, tool_name='read_file', tool_info={'parameters': {'Path': 'one/PLAN.md'}})
        self.assertEqual(failed(d).state, 'quota')

    def test_idless_writes_do_not_merge_even_with_identical_paths(self):
        d = decoder('gemini')
        for state in ('RUNNING', 'RUNNING', 'DONE'):
            step(d, state, tool_name='write_file', tool_info={'parameters': {'Path': 'a.txt'}})
        self.assertEqual(failed(d).state, 'error')

    def test_streamed_identifiers_can_be_enriched_then_omitted(self):
        d = decoder('gemini')
        step(d, 'RUNNING', step_index=0, conversation_id='test', tool_name='read_file')
        step(d, 'RUNNING', step_index='0', tool_info={'tool_call_id': 'call-a'})
        step(d, 'DONE', tool_call_id='call-a')
        self.assertEqual(failed(d).state, 'quota')

    def test_parallel_tools_sharing_step_index_need_their_own_completion(self):
        d = decoder('claude')
        for call in ('a', 'b'):
            step(d, 'RUNNING', step_index=4, tool_name='write_file', tool_call_id=call)
        step(d, 'DONE', step_index=4, tool_call_id='b')
        step(d, 'DONE', step_index=4, tool_call_id='b')
        self.assertEqual(failed(d).state, 'error')
        step(d, 'CANCELLED', tool_call_id='a')
        self.assertEqual(failed(d).state, 'quota')

    def test_ambiguous_or_foreign_completions_do_not_end_parallel_steps(self):
        d = decoder('gemini')
        for conversation in ('one', 'two'):
            step(d, 'RUNNING', conversation_id=conversation, step_index=0, tool_name='command')
        step(d, 'DONE', step_index=0)
        step(d, 'DONE', step_index=0, conversation_id='other')
        step(d, 'DONE', step_index=0, conversation_id='two')
        self.assertEqual(failed(d).state, 'error')
        step(d, 'DONE', step_index=0, conversation_id='one')
        self.assertEqual(failed(d).state, 'quota')

    def test_cli_environment_does_not_inherit_meta_key(self):
        with patch.dict('os.environ', {'META_MODEL_API_KEY': 'sample', 'PATH': 'example'}, clear=True):
            self.assertEqual(environment(), {'PATH': 'example'})


if __name__ == '__main__':
    unittest.main()
