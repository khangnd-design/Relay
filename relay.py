"""Relay desktop controller. One operator and one active project task at a time."""
import json, os, re, threading, time
from collections import deque
from pathlib import Path
from queue import Queue
from memory import COMPACT_TAG, Memory, redact
from meta_spark import Spark, MODEL as SPARK_MODEL, PROVIDER as SPARK_PROVIDER
import gemini_skills
import muse_mcp
import project_state
from project_state import ProjectState
from orchestration import Board
from providers import run_planner, run_reviewer
from providers import (DEFAULTS, NAMES, NEON_MODELS, Result, agy_limits, capture, codex_quota, find_cli,
                       local_time, run_model)


def order(cfg):
    first=cfg['first'] if cfg['first']!='auto' else 'gemini'
    return [first]+([k for k in NAMES if k!=first] if cfg['fallback'] else [])


def validate(cfg):
    if cfg.keys()!=DEFAULTS.keys() or cfg['first'] not in ('auto',*NAMES) or type(cfg['fallback']) is not bool:
        raise ValueError('Cấu hình chuyển model không hợp lệ.')
    for key in NAMES:
        model=cfg[key]
        if key=='codex' and model=='':
            continue
        if not isinstance(model,str) or not re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9._:-]{0,110}',model):
            raise ValueError('Tên model không hợp lệ cho '+NAMES[key]+'.')
        if key!='codex' and not model.startswith(key+'-'):
            raise ValueError('Chọn đúng nhóm model '+NAMES[key]+'.')
    return cfg


class App:
    def __init__(self,base,runner=run_model,online=True):
        self.base=Path(base).resolve()
        self.mem=Memory(self.base)
        self.direct=Memory(self.base,direct=True)
        self.project_state=ProjectState(self.base)
        self.spark=Spark(self.base)
        self.board=Board(self.base)
        self.planner=run_planner
        self.reviewer=run_reviewer
        self.muse_status=muse_mcp.status
        self.muse_sender=muse_mcp.send
        self.events=Queue()
        self._running=threading.Event()
        self._stop=threading.Event()
        self._qlock=threading.Lock()
        self._checking=set()
        self._quotas={k:dict(percent=None,detail='Đang đọc hạn mức…') for k in NAMES}
        self._models={}
        self._failed={}
        self._telemetry={k:dict(calls=0,ok=0,errors=0,quotaHits=0,streak=0,totalMs=0,lastMs=0,lastError='')
                         for k in ('gemini','codex','claude','muse_mcp')}
        self._online=online
        self.runner=runner
        self.cfg_path=self.base/'settings.json'
        self._cfg=DEFAULTS.copy()
        if self.cfg_path.is_file():
            try:
                self._cfg=validate({**DEFAULTS,**json.loads(self.cfg_path.read_text(encoding='utf-8'))})
            except (OSError,TypeError,ValueError):
                self._cfg['fallback']=False
                self.events.put(('error','Không đọc được cài đặt. Đã tắt tự chuyển để bạn kiểm tra.'))
        self.path=''
        self._conv=self.direct.latest_conversation('')
        self._convs={'':self._conv}
        self._read_only=False
        self._exec_mode='local'
        self._chat_worktrees={}
        self._chat_modes={}
        self._readonly_projects=set()
        self._lw_path=self.base/'lead_worker.txt'
        self._lead_worker=False
        try:
            self._lead_worker=self._lw_path.read_text(encoding='utf-8').strip() in ('1','true')
        except (OSError,UnicodeError):
            pass
        self._last_skills=[]

    def projects(self): return self.mem.projects()
    def conversation(self): return self._conv
    def conversations(self): return self.chat.conversations(self.path)
    def new_conversation(self):
        self._idle()
        cid=self.chat.new_conversation(self.path)
        self._conv=cid
        self._convs[self.path]=cid
        self._restore_exec_mode()
        return cid
    def select_conversation(self,conv_id):
        self._idle()
        self.chat.select_conversation(self.path,conv_id)
        self._conv=conv_id
        self._convs[self.path]=conv_id
        self._restore_exec_mode()
        return self._conv
    def delete_conversation(self,conv_id):
        self._idle()
        if not self.chat.has_conversation(self.path,conv_id):
            raise ValueError('Không tìm thấy hội thoại cần xóa.')
        if self.path and project_state.find_worktree(self.path,self.base,'chat-'+(conv_id or 'main')):
            raise ValueError('Hội thoại còn Worktree. Hãy mở hội thoại, kiểm tra thay đổi và gỡ Worktree trước khi xóa.')
        self.chat.delete_conversation(self.path,conv_id)
        self._chat_modes.pop((self.path,conv_id),None)
        self._chat_worktrees.pop((self.path,conv_id),None)
        if self._conv==conv_id:
            self._conv=self.chat.latest_conversation(self.path)
            self._convs[self.path]=self._conv
            self._restore_exec_mode()
        return self._conv

    def chat_worktree(self, *, create=False):
        if not self.path:
            return None
        key=(self.path,self._conv)
        wt=self._chat_worktrees.get(key)
        if wt:
            project_state.validate_worktree(self.path,self.base,wt['path'],wt['branch'])
        else:
            resolve=project_state.create_worktree if create else project_state.find_worktree
            wt=resolve(self.path,self.base,'chat-'+(self._conv or 'main'))
            if wt:
                self._chat_worktrees[key]=wt
        return wt

    def _restore_exec_mode(self):
        key=(self.path,self._conv)
        self._read_only=self.path in self._readonly_projects
        if self._read_only:
            self._exec_mode='readonly'
        elif key in self._chat_modes:
            self._exec_mode=self._chat_modes[key]
        else:
            # Detect a checkout left by a previous session before any project write.
            self._exec_mode='worktree' if self.chat_worktree() else 'local'
            self._chat_modes[key]=self._exec_mode

    def exec_mode(self): return self._exec_mode
    def set_exec_mode(self,mode):
        self._idle()
        if mode not in ('local','readonly','worktree'):
            raise ValueError('Chế độ thực thi không hợp lệ.')
        if mode=='worktree':
            if not self.path or not project_state.is_git_repo(self.path):
                raise ValueError('Thư mục hiện tại chưa khởi tạo Git để dùng Worktree cách ly.')
        self._exec_mode=mode
        self._read_only=(mode=='readonly')
        if self._read_only:
            self._readonly_projects.add(self.path)
        else:
            self._readonly_projects.discard(self.path)
            self._chat_modes[(self.path,self._conv)]=mode
        return self._exec_mode
    def read_only(self): return self._read_only
    def set_read_only(self,enabled):
        self._idle()
        if type(enabled) is not bool: raise ValueError('Chế độ chỉ đọc không hợp lệ.')
        self.set_exec_mode('readonly' if enabled else self._chat_modes.get((self.path,self._conv),'local'))
        return self._read_only
    def lead_worker(self): return self._lead_worker
    def set_lead_worker(self,enabled):
        self._idle()
        if type(enabled) is not bool: raise ValueError('Chế độ Lead/Worker không hợp lệ.')
        tmp=self._lw_path.with_suffix('.tmp')
        tmp.write_text('1' if enabled else '0',encoding='utf-8')
        tmp.replace(self._lw_path)
        self._lead_worker=enabled
        return self._lead_worker
    def auto_skills(self): return True
    def set_auto_skills(self,enabled):
        self._idle()
        if type(enabled) is not bool: raise ValueError('Chế độ tự động dùng skill không hợp lệ.')
        # Older clients may send the retired switch. Leave legacy preferences untouched.
        return True
    def last_skills(self): return list(self._last_skills)
    def compact_context(self):
        self._idle()
        self.chat.compact(self.path,conv=self._conv)
        return self.history()
    @property
    def chat(self): return self.mem if self.path else self.direct
    def history(self): return self.chat.history(self.path,conv=self._conv)

    def open_direct(self):
        self._idle()
        self.path=''
        self._conv=self._convs.get('',self.direct.latest_conversation(''))
        self._restore_exec_mode()

    def notes(self): return self.mem.notes(self.path)
    def settings(self): return self._cfg.copy()
    def models(self): return self._models.copy()
    def quotas(self):
        with self._qlock:
            return self._quotas.copy()
    def busy(self): return self._running.is_set()
    def stop(self): self._stop.set()

    def _idle(self):
        if self.busy(): raise ValueError('Đang có một tác vụ chạy.')

    def open(self,path):
        self._idle()
        if not path: raise ValueError('Hãy chọn thư mục dự án.')
        folder=Path(path).resolve()
        self.mem.open(str(folder))
        self.path=str(folder)
        self._conv=self._convs.get(self.path,self.mem.latest_conversation(self.path))
        self._restore_exec_mode()

    def save_notes(self,text):
        self._idle()
        if not self.path: raise ValueError('Hãy mở dự án để dùng ghi chú.')
        if len(text)>12000: raise ValueError('Ghi chú tối đa 12.000 ký tự.')
        self.mem.save_notes(self.path,text)

    def export(self,path):
        if not self.history(): raise ValueError('Chưa có cuộc trò chuyện để xuất.')
        if Path(path).resolve()==self.cfg_path: raise ValueError('Chọn tệp khác với tệp cài đặt.')
        self.chat.export(self.path,path,conv=self._conv)

    def configure(self,**kwargs):
        self._idle()
        cfg=validate({**self._cfg,**kwargs})
        tmp=self.cfg_path.with_suffix('.tmp')
        tmp.write_text(json.dumps(cfg,indent=2),encoding='utf-8')
        tmp.replace(self.cfg_path)
        self._cfg=cfg

    def refresh(self,include_models=True):
        if not self._online: return
        for group in (['codex','agy','models'] if include_models else ['codex','agy']):
            with self._qlock:
                if group in self._checking: continue
                self._checking.add(group)
            threading.Thread(target=self._read,args=(group,),daemon=True).start()

    def _read(self,group):
        keys={'codex':['codex'],'agy':['gemini','claude'],'models':[]}[group]
        data={}
        started=time.time()
        reason=''
        try:
            exe=find_cli(group)
            if group=='codex':
                data['codex']=codex_quota(exe,self.base)
            elif group=='agy':
                data=agy_limits(json.loads(capture([exe,'usage','--json'],self.base)))
            else:
                rows=capture([exe,'models'],self.base).splitlines()
                self._models={key:[r.split()[0] for r in rows if r.startswith(key+'-')] for key in ('gemini','claude')}
        except Exception as exc:
            reason=' ('+type(exc).__name__+')'
        finally:
            with self._qlock:
                for key in keys:
                    if self._quotas[key].get('stamp',0)>started:
                        continue
                    name='Codex' if key=='codex' else 'Antigravity'
                    item=data.get(key,dict(percent=None,detail=f'Kiểm tra đăng nhập {name} CLI và kết nối mạng.'+reason))
                    if item['percent']==0 and item.get('reset'):
                        self._failed[key]=item['reset']
                    elif item['percent'] is not None and item['percent']>0:
                        # Background usage can lag behind a real rejection from the CLI.
                        if not self._quotas[key].get('localCooldown'):
                            self._failed.pop(key,None)
                        elif self._failed.get(key,0)>time.time():
                            continue
                    self._quotas[key]=item
                self._checking.discard(group)
            self.events.put(('quota',None))

    def _limited(self,key):
        now=time.time()
        with self._qlock:
            q=self._quotas[key]
            until=self._failed.get(key,0)
            if until>now: return True
            if q.get('reset') and q['reset']<=now: return False
            return q['percent']==0 and now-q.get('stamp',0)<180

    def record_telemetry(self,key,outcome,elapsed_ms=0,error=''):
        with self._qlock:
            row=self._telemetry.get(key)
            if row is None:
                return
            ms=max(0,int(elapsed_ms))
            if outcome=='cancelled':
                return
            row['calls']+=1
            row['lastMs']=ms
            row['totalMs']+=ms
            if outcome=='ok':
                row['ok']+=1
                row['streak']=0
                row['lastError']=''
                self._failed.pop(key,None)
            else:
                if outcome=='quota':
                    row['quotaHits']+=1
                else:
                    row['errors']+=1
                row['streak']+=1
                if error:
                    row['lastError']=redact(str(error)).strip()[:160]

    def telemetry(self):
        now=time.time()
        out={}
        with self._qlock:
            for key,row in self._telemetry.items():
                until=self._failed.get(key,0)
                if until>now:
                    state='open'
                elif row['streak']>0:
                    state='half_open'
                else:
                    state='closed'
                out[key]=dict(
                    calls=row['calls'],ok=row['ok'],errors=row['errors'],
                    quotaHits=row['quotaHits'],
                    avgMs=round(row['totalMs']/row['calls']) if row['calls'] else 0,
                    lastMs=row['lastMs'],lastError=row['lastError'],
                    state=state,cooldownSec=max(0,round(until-now)),
                )
        return out

    def reset_circuit(self,key=None):
        with self._qlock:
            if key is not None and (not isinstance(key,str) or key not in self._telemetry):
                raise ValueError('Dịch vụ không hợp lệ.')
            targets=[key] if key is not None else list(self._telemetry)
            for k in targets:
                # Clear only synthetic limits. Preserve confirmed provider resets and account holds.
                q=self._quotas.get(k,{})
                if q.get('localCooldown'):
                    self._quotas[k]=dict(percent=None,detail='Đã đặt lại thời gian chờ. Chưa cập nhật hạn mức.')
                if q.get('localCooldown') or not q.get('reset'):
                    self._failed.pop(k,None)
                self._telemetry[k]['streak']=0
                self._telemetry[k]['lastError']=''
        self.events.put(('quota',None))
        return self.telemetry()

    def _exhausted(self,key):
        now=time.time()
        with self._qlock:
            row=self._telemetry.get(key)
            streak=row['streak'] if row else 1
            cooldown=min(900,180*(2**min(max(streak-1,0),3)))
            self._failed[key]=now+cooldown
            self._quotas[key]=dict(percent=0,localCooldown=True,detail=f'CLI báo hết hạn mức. Tạm nghỉ {cooldown}s chờ đặt lại.',stamp=now)
        self.events.put(('quota',None))

    def send(self,text,*,paid=False):
        if not text.strip(): raise ValueError('Nhập yêu cầu trước khi gửi.')
        if len(text)>20000: raise ValueError('Mỗi yêu cầu tối đa 20.000 ký tự.')
        self._begin(text.strip(),paid)

    def retry(self,*,paid=False):
        if not any(x['role']=='user' for x in self.history()): raise ValueError('Chưa có yêu cầu để thử lại.')
        self._begin(None,paid)

    def _begin(self,text,paid):
        self._idle()
        if self.path and not Path(self.path).is_dir(): raise ValueError('Hãy mở thư mục dự án còn tồn tại.')
        if text:
            self.chat.append(self.path,'user',text,conv=self._conv)
        else:
            self.chat.append(self.path,'system','Bạn đã yêu cầu thử lại. Kiểm tra công việc đã làm trước khi tiếp tục.' if self.path else 'Bạn đã yêu cầu thử lại câu hỏi trước.',conv=self._conv)
        self._stop.clear()
        self._running.set()
        self.worker=threading.Thread(target=self._work,args=(self.settings(),text is None,paid),daemon=False)
        try:
            self.worker.start()
        except Exception:
            self._running.clear()
            raise

    def _note(self,msg):
        self.chat.append(self.path,'system',msg,conv=self._conv)
        self.events.put(('history',None))

    def _resolve_model(self,key,model,handoff):
        if key!='gemini' or not self._lead_worker:
            return model,''
        rows=self.history()
        last_compact=-1
        for i,row in enumerate(rows):
            if row['role']=='system' and row['text'].startswith(COMPACT_TAG):
                last_compact=i
        users=[row['text'] for row in rows[last_compact+1:] if row['role']=='user']
        latest=users[-1] if users else ''
        low=latest.lstrip().lower()
        escalate=(handoff or len(users)<=1 or len(latest)>1500
                  or low.startswith(('/lead ','/lead\n','/deep ','/deep\n')))
        if escalate:
            return NEON_MODELS['high'],'Lead · Neon High'
        return model,'Worker'

    def _attempt(self,key,model,handoff):
        effective_model,_=self._resolve_model(key,model,handoff)
        name='Muse Spark' if key=='spark' else NAMES[key]
        ro=bool(self.path and self._read_only)
        workdir=self.path
        if self.path and self._exec_mode=='worktree':
            wt=self.chat_worktree(create=key!='spark')
            if wt:
                workdir=wt['path']
        checkpoint=self.project_state.context(self.path) if self.path else ''
        skill_context=''
        self._last_skills=[]
        users=[row['text'] for row in self.history() if row['role']=='user']
        latest_user=users[-1] if users else ''
        active_files=None
        if self.path:
            try:
                snap_files,_=project_state._git_snapshot(workdir)
                active_files=[line for line in snap_files.splitlines() if line.strip()]
            except Exception:
                active_files=None
        try:
            ctx=gemini_skills.auto_context(
                workdir,latest_user,max_skills=2,
                max_chars=16000 if self.path else 12000,
                include_index=bool(self.path),active_files=active_files,
            )
            self._last_skills=ctx['active']
            skill_context=ctx['text']
        except Exception:
            self._last_skills=[]
            skill_context=''
        prompt=self.chat.prompt(self.path,handoff=handoff,checkpoint=checkpoint,read_only=ro,
                                skill_context=skill_context,conv=self._conv,workdir=workdir)
        if self._stop.is_set(): return Result('cancelled')
        row=None
        partial=''
        steps=deque(maxlen=16)
        save_at=show_at=0
        def save(body):
            nonlocal row
            if row is None:
                row=self.chat.append(self.path,'assistant',body,name,conv=self._conv)
            else:
                self.chat.update(row,body)
        def emit(kind,val):
            nonlocal partial,save_at,show_at
            now=time.monotonic()
            if kind=='activity':
                self.events.put(('status',name+'   ·   '+val))
                return
            if kind=='text':
                partial=val
                if now>=show_at:
                    self.events.put(('stream',dict(provider=name,text=val)))
                    show_at=now+.09
            if kind=='action':
                steps.append(val)
            if now>=save_at or kind=='action':
                save('Đang thực hiện…\n'+partial+'\n'+'\n'.join(steps))
                save_at=now+.7
        started=time.monotonic()
        try:
            if key=='spark':
                result=self.spark.run(prompt,self._stop,emit)
            elif ro:
                result=self.runner(key,effective_model,prompt,workdir,self._stop,emit,read_only=True)
            else:
                result=self.runner(key,effective_model,prompt,workdir,self._stop,emit)
        except Exception as exc:
            result=Result('error',redact(str(exc))[:650])
        if key in NAMES:
            self.record_telemetry(key,result.state,(time.monotonic()-started)*1000,
                                  '' if result.state=='ok' else result.message)
        if result.state=='ok':
            save(result.message)
        elif partial or steps:
            save('Tiến độ trước khi gián đoạn\n'+partial.strip()+'\n'+'\n'.join(steps))
        self.events.put(('history',None))
        return result

    def _checkpoint(self,name,reason):
        if not self.path:
            # Text is already committed to the standalone database on each turn.
            return
        self.events.put(('status','Đang lưu tiến độ dự án…'))
        wt=self._chat_worktrees.get((self.path,self._conv)) if self._exec_mode=='worktree' else None
        if wt:
            self.project_state.checkpoint(self.path,name,reason,self.history(),workdir=wt['path'])
        else:
            self.project_state.checkpoint(self.path,name,reason,self.history())

    def _work(self,cfg,handoff,paid=False):
        name='Relay'
        snapshot_current=False
        try:
            if self._online:
                if any(time.time()-self.quotas()[k].get('stamp',0)>180 for k in order(cfg)):
                    self.refresh(False)
                # Use fresh limits before spending any quota on the first request.
                end=time.monotonic()+8
                while time.monotonic()<end:
                    with self._qlock:
                        if not self._checking.intersection({'codex','agy'}): break
                    if self._stop.wait(.1): break
            for key in order(cfg):
                if self._stop.is_set(): break
                name=NAMES[key]
                if self.quotas()[key].get('halt'):
                    self._note(name+' báo hạn chế sử dụng. Đã dừng. Hãy kiểm tra tài khoản trước khi tiếp tục.')
                    self._checkpoint(name,'error')
                    return
                if self._limited(key):
                    self._note(name+' đã hết hạn mức theo thông tin gần nhất.')
                    snapshot_current=False
                    continue
                result=self._attempt(key,cfg[key],handoff)
                if result.state=='ok':
                    self._checkpoint(name,'ok')
                    return
                if result.state=='cancelled': self._stop.set()
                if self._stop.is_set(): break
                if result.state!='quota':
                    self._note(name+' gặp lỗi. Đã dừng và giữ tiến độ.\n'+result.message)
                    self._checkpoint(name,'error')
                    return
                self._exhausted(key)
                self._note(name+' đã hết hạn mức. Đã lưu tiến độ.')
                # The CLI and its tools have finished before a handoff can start.
                self._checkpoint(name,'quota')
                snapshot_current=True
                handoff=True
            if not snapshot_current and not self._stop.is_set():
                self._checkpoint(name,'quota')
            if not self._stop.is_set() and cfg['fallback'] and paid is True:
                spark=self.spark.status()
                if spark['enabled'] and spark['hasKey']:
                    name='Muse Spark'
                    self._note('Chuyển sang Muse Spark qua Meta Model API. Model này chỉ trả lời bằng văn bản.')
                    result=self._attempt('spark',SPARK_MODEL,True)
                    if result.state=='ok':
                        self._checkpoint(name,'ok')
                        return
                    if result.state=='cancelled': self._stop.set()
                    if not self._stop.is_set():
                        self._note(result.message+' Đã dừng. Bạn có thể thử lại sau.')
                        self._checkpoint(name,'quota' if result.state=='quota' else 'error')
                        return
            if self._stop.is_set():
                self._note('Đã dừng. Hãy kiểm tra các tệp đã sửa trước khi tiếp tục.' if self.path else 'Đã dừng trả lời.')
                self._checkpoint(name,'cancelled')
            else:
                resets=[q.get('reset') for k,q in self.quotas().items() if k in order(cfg) and (q.get('reset') or 0)>time.time()]
                when=' Kỳ đặt lại gần nhất vào '+local_time(min(resets))+'.' if resets else ''
                self._note('Đã lưu yêu cầu. Các model đã chọn đều hết hạn mức.'+when+' Khi có hạn mức, nhấn Thử lại để tiếp tục.')
        except Exception as exc:
            self.events.put(('error','Tác vụ đã dừng. '+redact(str(exc))[:500]))
        finally:
            self._running.clear()
            self.events.put(('done',None))
            self.refresh(False)


if __name__=='__main__':
    import ui
    import ctypes
    import sys
    if getattr(sys,'frozen',False):
        ctypes.windll.kernel32.SetDllDirectoryW(None)
    if sys.argv[1:]==['--self-test']:
        os.environ.pop(SPARK_PROVIDER['apiKeyEnv'],None)
        try:
            from test_ui_orchestrator import TestWebViewOrchestrator
            TestWebViewOrchestrator().runTest(include_chat=True)
        except Exception:
            if sys.stderr:
                import traceback
                traceback.print_exc()
            sys.exit(1)
        sys.exit(0)
    base=Path(os.environ['LOCALAPPDATA'])/'RelayAI'
    kernel=ctypes.WinDLL('kernel32',use_last_error=True)
    kernel.CreateMutexW.restype=ctypes.c_void_p
    mutex=kernel.CreateMutexW(None,False,'Local\\RelayAI.Windows.App.v1')
    if mutex and ctypes.get_last_error()==183:
        ctypes.windll.user32.MessageBoxW(None,'Relay đang chạy. Hãy chọn cửa sổ Relay trên thanh tác vụ.','Relay',64)
    else:
        try:
            app=App(base,online='--no-quota-refresh' not in sys.argv[1:])
            # Only the paid provider holds the key. Don't pass it to WebView2 or CLIs.
            os.environ.pop(SPARK_PROVIDER['apiKeyEnv'],None)
            ui.run(app)
        except Exception as exc:
            ctypes.windll.user32.MessageBoxW(None,'Không thể mở Relay. '+redact(str(exc))[:500],'Relay',16)
            sys.exit(1)

