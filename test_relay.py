import json, threading, tempfile, time, unittest
from pathlib import Path
from unittest.mock import patch
from providers import (DEFAULTS, Decoder, Result, agy_limits, codex_limits, environment,
                       is_quota_error, model_command, quota)
from relay import App,order


class TestRouter(unittest.TestCase):
    def setUp(self):
        temp=tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder=Path(temp.name)/'Thu muc'
        self.folder.mkdir()
        self.calls=[]
        self.answers={}
        self.app=App(Path(temp.name)/'data',self.run_cli,online=False)
        self.app.open(self.folder)
        self.app.save_notes('Ghi chú dự án mẫu')
        stub=patch('memory._git_status',return_value='M file.py')
        stub.start()
        self.addCleanup(stub.stop)

    def run_cli(self,key,model,prompt,folder,cancel,emit):
        self.calls.append((key,prompt))
        emit('text','Chưa hoàn thành 33')
        emit('action','Tạo file A')
        return self.answers.get(key,Result('ok','Xong'))

    def wait(self):
        self.app.worker.join(3)
        self.assertFalse(self.app.busy())
        self.assertNotIn('error',[t for t,d in self.app.events.queue])

    def send(self):
        self.app.send('Nhiệm vụ đầu tiên')
        self.wait()
        return [key for key,_ in self.calls]

    def test_transfer(self):
        self.assertEqual(DEFAULTS['gemini'],'gemini-4-neon-medium')
        self.assertEqual(order(DEFAULTS),['gemini','codex','claude'])
        self.answers={'gemini':Result('quota'),'codex':Result('quota')}
        self.assertEqual(self.send(),['gemini','codex','claude'])
        for text in ('Chưa hoàn thành 33','Tạo file A','M file.py','Nhiệm vụ đầu tiên','Ghi chú dự án mẫu','tiếp quản'):
            self.assertIn(text,self.calls[-1][1])
        self.assertEqual(self.app.history()[-1]['text'],'Xong')
        self.assertEqual(self.app.history()[-1]['provider'],'Claude')

    def test_exhausted_and_reset(self):
        self.answers={k:Result('quota') for k in ('codex','gemini','claude')}
        self.assertEqual(len(self.send()),3)
        self.assertIn('Thử lại',self.app.history()[-1]['text'])
        self.app._quotas['gemini']=quota([('5h',0,time.time()-5)])
        self.app._failed['gemini']=time.time()-5
        self.answers={}
        self.app.retry()
        self.wait()
        self.assertEqual(self.calls[-1][0],'gemini')
        self.assertEqual(len(self.calls),4)

    def test_skip_empty(self):
        self.app._quotas['gemini']=quota([('5h',0,time.time()+400)])
        self.assertEqual(self.send(),['codex'])

    def test_manual(self):
        self.app.configure(first='claude',fallback=False)
        self.answers['claude']=Result('quota')
        self.assertEqual(self.send(),['claude'])
        self.assertEqual(order(App(self.app.base,online=False).settings()),['claude'])

    def test_error_no_transfer(self):
        self.answers['gemini']=Result('error','404')
        self.assertEqual(self.send(),['gemini'])
        self.assertIn('404',self.app.history()[-1]['text'])

    def test_account_restriction(self):
        self.app.configure(first='codex')
        self.app._quotas['codex']=codex_limits({'rateLimits':{'primary':{'usedPercent':40}},'ordinaryUsageAllowed':False})
        self.assertEqual(self.send(),[])
        self.assertIn('hạn chế',self.app.history()[-1]['text'])
        for msg in ['Account suspended, quota exceeded','Policy violation: usage_limit_reached','403 quota exhausted',
                    'Account deactivated. Quota exceeded','Unusual activity, quota exhausted']:
            self.assertFalse(is_quota_error(msg),msg)
        self.assertEqual(Decoder('codex',lambda *a:None).finish(1,'quota exceeded').state,'error')

    def test_cancel(self):
        started=threading.Event()
        def runner(key,model,prompt,folder,cancel,emit):
            self.calls.append(key)
            started.set()
            cancel.wait(2)
            return Result('cancelled')
        self.app.runner=runner
        self.app.send('Run')
        self.assertTrue(started.wait(2))
        with self.assertRaises(ValueError): self.app.send('Again')
        with self.assertRaises(ValueError): self.app.open(self.folder)
        self.app.stop()
        self.wait()
        self.assertEqual(self.calls,['gemini'])
        self.assertIn('Đã dừng',self.app.history()[-1]['text'])

    def test_lead_worker_escalates_on_first_turn_retry_and_deep_prompt(self):
        seen=[]
        def track(key,model,prompt,folder,cancel,emit):
            seen.append((key,model))
            return Result('ok','Xong')
        self.app.runner=track
        self.assertTrue(self.app.set_lead_worker(True))
        self.assertTrue(App(self.app.base,online=False).lead_worker())
        self.app.send('Câu hỏi mở đầu')
        self.wait()
        self.app.send('Câu hỏi ngắn tiếp theo')
        self.wait()
        self.app.send('/lead Phân tích sâu kiến trúc')
        self.wait()
        self.app.retry()
        self.wait()
        self.assertEqual(seen,[
            ('gemini','gemini-4-neon-high'),
            ('gemini','gemini-4-neon-medium'),
            ('gemini','gemini-4-neon-high'),
            ('gemini','gemini-4-neon-high'),
        ])

    def test_circuit_breaker_telemetry_backoff_and_reset(self):
        self.app.record_telemetry('gemini','ok',120)
        self.assertEqual(self.app.telemetry()['gemini']['state'],'closed')
        self.assertEqual(self.app.telemetry()['gemini']['ok'],1)
        self.app.record_telemetry('gemini','quota',200,'429')
        self.app._exhausted('gemini')
        first_cd=self.app.telemetry()['gemini']['cooldownSec']
        self.assertEqual(self.app.telemetry()['gemini']['state'],'open')
        self.app.record_telemetry('gemini','quota',200,'429')
        self.app._exhausted('gemini')
        second_cd=self.app.telemetry()['gemini']['cooldownSec']
        self.assertGreater(second_cd,first_cd)
        self.app._failed['gemini']=time.time()-1
        self.assertEqual(self.app.telemetry()['gemini']['state'],'half_open')
        self.app.reset_circuit('gemini')
        self.assertEqual(self.app.telemetry()['gemini']['state'],'closed')
        self.assertEqual(self.app.telemetry()['gemini']['cooldownSec'],0)

    def test_reset_clears_only_local_cooldown_and_preserves_provider_hold(self):
        self.app._exhausted('gemini')
        self.assertTrue(self.app._limited('gemini'))
        self.app.reset_circuit('gemini')
        self.assertFalse(self.app._limited('gemini'))
        self.assertIsNone(self.app.quotas()['gemini']['percent'])
        reset=time.time()+600
        self.app._quotas['gemini']=quota([('5h',0,reset)])
        self.app._failed['gemini']=reset
        self.app.reset_circuit()
        self.assertTrue(self.app._limited('gemini'))
        self.assertEqual(self.app.telemetry()['gemini']['state'],'open')
        with self.assertRaises(ValueError): self.app.reset_circuit('unknown')

    def test_failed_thread_start_does_not_lock_chat(self):
        with patch('relay.threading.Thread.start',side_effect=RuntimeError('Start failed')):
            with self.assertRaises(RuntimeError): self.app.send('Tin đã lưu')
        self.assertFalse(self.app.busy())
        self.assertEqual(self.app.history()[-1]['text'],'Tin đã lưu')
        self.app.retry()
        self.wait()
        self.assertEqual(self.app.history()[-1]['text'],'Xong')

    def test_input_limits(self):
        for invalid in ['','\t','x'*20001]:
            with self.assertRaises(ValueError): self.app.send(invalid)
        with self.assertRaises(ValueError): self.app.save_notes('x'*12001)
        with self.assertRaises(ValueError): self.app.configure(gemini='claude-opus')
        with self.assertRaises(ValueError): self.app.configure(codex='--bad-flag')

    def test_auto_skills_injects_context_even_with_legacy_opt_out(self):
        fake_home=self.app.base.parent/'fakehome'
        skill_file=fake_home/'.gemini/config/skills/sql-audit/SKILL.md'
        skill_file.parent.mkdir(parents=True,exist_ok=True)
        skill_file.write_text(
            '---\nname: sql-audit\ndescription: Use when auditing PostgreSQL query plans or slow SQL indexes.\n---\n'
            'RULE_SQL_EXPLAIN_FIRST\n',
            encoding='utf-8',
        )
        prompts=[]
        def capture_runner(key,model,prompt,folder,cancel,emit):
            prompts.append(prompt)
            return Result('ok','Đã kiểm tra.')
        self.app.runner=capture_runner
        with patch('gemini_skills.Path.home',return_value=fake_home):
            self.app.send('Kiểm tra slow SQL indexes và PostgreSQL query plans')
            self.app.worker.join(3)
            self.assertIn('RULE_SQL_EXPLAIN_FIRST',prompts[-1])
            self.assertEqual([s['id'] for s in self.app.last_skills()],['sql-audit'])
            legacy=self.app.base/'auto_skills.txt'
            legacy.write_text('0',encoding='utf-8')
            self.assertTrue(self.app.set_auto_skills(False))
            self.app.send('Kiểm tra slow SQL indexes và PostgreSQL query plans')
            self.app.worker.join(3)
            self.assertIn('RULE_SQL_EXPLAIN_FIRST',prompts[-1])
            self.assertEqual([s['id'] for s in self.app.last_skills()],['sql-audit'])
            reopened=App(self.app.base,online=False)
            self.assertTrue(reopened.auto_skills())
            self.assertEqual(legacy.read_text(encoding='utf-8'),'0')

    def test_new_conversation_keeps_scopes_separate(self):
        c1=self.app.new_conversation()
        self.app.send('Câu hỏi luồng 1')
        self.app.worker.join(3)
        c2=self.app.new_conversation()
        self.assertNotEqual(c1,c2)
        self.assertEqual(self.app.history(),[])
        self.app.select_conversation(c1)
        self.assertEqual(self.app.history()[0]['text'],'Câu hỏi luồng 1')
        self.app.open_direct()
        dc=self.app.new_conversation()
        self.assertNotEqual(dc,c1)
        self.assertEqual(self.app.history(),[])


class TestCLI(unittest.TestCase):
    def test_errors(self):
        for msg in ["You've hit your usage limit",'usage_limit_reached','model quota limit reached',
                    'quota exceeded','Quota has been exhausted','You have exhausted your quota',
                    '429 resource_exhausted: quota reset in 1h']:
            self.assertTrue(is_quota_error(msg),msg)
        for msg in ['HTTP 429','404 Model not supported','401 Unauthorized','context length exceeded',
                    '500 server error','resource_exhausted','429 too many requests','rate limit reached',
                    'permission denied','403 quota exceeded','Failed to login']:
            self.assertFalse(is_quota_error(msg),msg)

    def test_content_not_error(self):
        d=Decoder('codex',lambda *a:None)
        d.feed({'type':'item.completed','item':{'type':'agent_message','text':'quota exceeded'}})
        d.feed({'type':'turn.completed'})
        self.assertEqual(d.finish(0).state,'ok')
        d=Decoder('gemini',lambda *a:None)
        d.feed({'event':'result','result':{'status':'ERROR','error':'quota exceeded'}})
        self.assertEqual(d.finish(1).state,'quota')

    def test_quota(self):
        self.assertEqual(codex_limits({'rateLimits':{'planType':'pro','primary':{'usedPercent':95},'secondary':{'usedPercent':4}}})['percent'],5)
        self.assertTrue(codex_limits({'rateLimits':{'primary':{'usedPercent':40}},'ordinaryUsageAllowed':False})['halt'])
        self.assertEqual(agy_limits({'command':{'data':{'groups':[{'name':'Gemini Models','buckets':[{'remaining_fraction':0.0001}]}]}}})['gemini']['percent'],1)
        self.assertEqual(quota([('5h',0,100),('week',0,200)])['reset'],200)

    def test_stdin_and_sandbox(self):
        body='kiểm tra\n'+'z'*55000
        for k in ('codex','gemini','claude'):
            args,data=model_command(k,'test.exe',DEFAULTS[k],body)
            self.assertNotIn(body,' '.join(args))
            self.assertIn('--sandbox',args)
            self.assertNotIn('dangerously',' '.join(args))
            if k=='codex':
                self.assertIn('--ignore-user-config',args)
                self.assertEqual(data.decode(),body)
            else:
                self.assertEqual(json.loads(data)['message']['content'],body)
        with patch.dict('os.environ',{'OPENAI_API_KEY':'dontuse','GOOGLE_API_KEY':'dontuse'}):
            self.assertNotIn('dontuse',environment().values())

if __name__=='__main__': unittest.main()

