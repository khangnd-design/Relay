"""Adapters to the subscription CLIs. No API key or model proxy."""
import datetime as dt
import json, os, re, shutil, subprocess as sp, threading, time
import tempfile
from collections import Counter, deque
from dataclasses import dataclass
from pathlib import Path
from queue import Queue, Empty
from memory import redact

FLAGS = getattr(sp,'CREATE_NO_WINDOW',0)
NAMES = {'codex':'Codex','gemini':'Gemini','claude':'Claude'}
DEFAULTS = {'first':'auto','fallback':True,'codex':'','gemini':'gemini-4-neon-medium','claude':'claude-sonnet-5-5-medium'}
NEON_MODELS = {'high':'gemini-4-neon-high','medium':'gemini-4-neon-medium'}
_TASK_FIELDS = ('title','instructions','acceptance')
_PLAN_SCHEMA = {
    'type':'object', 'required':['tasks'], 'additionalProperties':False,
    'properties':{'tasks':{
        'type':'array', 'minItems':1, 'maxItems':12,
        'items':{'type':'object', 'required':list(_TASK_FIELDS), 'additionalProperties':False,
                 'properties':{key:{'type':'string'} for key in _TASK_FIELDS}}
    }}
}
# Planning and review may inspect files but cannot invoke commands, external tools or writes.
_READ_ONLY_SETTINGS = {'permissions':{'deny':['write_file(*)','command(*)','mcp(*)','execute_url(*)']}}
_CHAT_SETTINGS = {'permissions':{'deny':[
    *_READ_ONLY_SETTINGS['permissions']['deny'], 'read_file(*)', 'read_url(*)',
]}}
_CHAT_DISABLE = (
    'shell_tool', 'shell_snapshot', 'unified_exec', 'unified_exec_tty', 'incremental_exec_tools',
    'apps', 'plugins', 'remote_plugin', 'hooks', 'skill_mcp_dependency_install', 'computer_use',
    'in_app_browser', 'code_mode', 'code_mode_host', 'image_generation', 'view_image',
    'multi_agent', 'multi_agent_v2', 'memories',
)


def environment():
    return {k:v for k,v in os.environ.items() if not k.upper().startswith(
        ('CODEX_', 'OPENAI_', 'ANTHROPIC_', 'GEMINI_', 'GOOGLE_GENAI_')) and
        k.upper() not in ('GOOGLE_API_KEY','GOOGLE_APPLICATION_CREDENTIALS','META_MODEL_API_KEY',
                          'PYTHONPATH','PYTHONHOME')}


def _chat_environment():
    # Keep Windows and CLI sign-in paths, not the host's project, Git or editor context.
    keep={'SYSTEMROOT','WINDIR','COMSPEC','PATHEXT','SYSTEMDRIVE','USERPROFILE','USERNAME',
          'USERDOMAIN','HOMEDRIVE','HOMEPATH','APPDATA','LOCALAPPDATA','PROGRAMDATA',
          'PROGRAMFILES','PROGRAMFILES(X86)','PROGRAMW6432','TEMP','TMP','LANG','LC_ALL',
          'PROCESSOR_ARCHITECTURE','NUMBER_OF_PROCESSORS'}
    env={k:v for k,v in environment().items() if k.upper() in keep}
    root=Path(os.environ.get('SystemRoot',r'C:\Windows'))
    env['PATH']=os.pathsep.join(map(str,(root/'System32',root,root/'System32/WindowsPowerShell/v1.0')))
    return env


def capture(args,cwd,timeout=24,check=True,*,direct=False):
    proc=sp.run(args,cwd=cwd,env=_chat_environment() if direct else environment(),
                stdout=sp.PIPE,stderr=sp.PIPE,stdin=sp.DEVNULL,
                encoding='utf-8',errors='replace',creationflags=FLAGS,timeout=timeout,check=check)
    return proc.stdout if check else (proc.stdout+'\n'+proc.stderr if proc.returncode==0 else '')


def _store_codex():
    """Look up the registered Store package even if the desktop PATH lacks codex."""
    if os.name!='nt': return None
    import winreg
    subkey=r'Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages'
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER,subkey) as parent:
            for i in range(winreg.QueryInfoKey(parent)[0]):
                name=winreg.EnumKey(parent,i)
                if not re.fullmatch(r'OpenAI\.Codex_[\d.]+_(?:x64|arm64)__2p2nqsd0c76g0',name,re.I): continue
                with winreg.OpenKey(parent,name) as package:
                    path=Path(winreg.QueryValueEx(package,'PackageRootFolder')[0])
                    expected=Path(os.environ['ProgramFiles'])/'WindowsApps'/name
                    if path==expected and (path/'app/resources/codex.exe').is_file():
                        return str(path/'app/resources/codex.exe')
    except OSError:
        pass
    return None


def find_cli(key):
    if key!='codex':
        agy=Path.home()/'.gemini/bin/agy.exe'
        found=str(agy) if agy.is_file() else shutil.which('agy.exe')
    else:
        found=_store_codex() or shutil.which('codex.exe')
        if not found and os.name=='nt':
            ps=Path(os.environ['SystemRoot'])/'System32/WindowsPowerShell/v1.0/powershell.exe'
            where=capture([str(ps),'-NoProfile','-NonInteractive','-Command',
                        '[Console]::OutputEncoding=[Text.Encoding]::UTF8; (Get-AppxPackage OpenAI.Codex | Select-Object -First 1).InstallLocation'], Path.home(),12).strip()
            if where and Path(where).is_absolute():
                found=str(Path(where)/'app/resources/codex.exe')
    if not found or not Path(found).is_file():
        raise ValueError('Không tìm thấy '+('Codex CLI.' if key=='codex' else 'Antigravity CLI (agy.exe).'))
    return found


def parse_time(value):
    if not value:
        return None
    try:
        if isinstance(value,(float,int)):
            return float(value)
        return dt.datetime.fromisoformat(value.replace('Z','+00:00')).timestamp()
    except (OverflowError,ValueError,TypeError):
        return None


def local_time(t):
    return dt.datetime.fromtimestamp(t).strftime('%H:%M %d/%m')


def quota(rows,label='',blocked=False):
    parts,values,resets=[],[],[]
    for name,left,t in rows:
        if left is None:
            continue
        pct=max(0,min(100,float(left)))
        shown=max(1,round(pct)) if pct>0 else 0
        values.append(shown)
        if shown==0 and t:
            resets.append(t)
        parts.append(f'{name}  {shown}%'+(f'  ·  đặt lại {local_time(t)}' if t else ''))
    if blocked and 0 not in values:
        parts.append('CLI báo đã chạm giới hạn.')
    return dict(percent=0 if blocked else min(values,default=None),
                detail=(label+'\n' if label else '')+('\n'.join(parts) or 'Không có số liệu.'),
                reset=max(resets,default=None),stamp=time.time())


def agy_limits(raw):
    out={}
    for g in raw['command']['data']['groups']:
        key='gemini' if 'gemini' in g['name'].lower() else 'claude' if 'claude' in g['name'].lower() else None
        if key:
            rows=[({'weekly':'Tuần','5h':'5 giờ'}.get(b.get('window'),b.get('name','Kỳ')),
                   b['remaining_fraction']*100,parse_time(b.get('reset_time'))) for b in g['buckets']
                  if b.get('remaining_fraction') is not None]
            out[key]=quota(rows,'Antigravity  ·  '+g['name'])
    return out


def codex_limits(raw):
    lim=raw.get('rateLimits') or raw['rateLimitsByLimitId']['codex']
    rows=[]
    for k in ('primary','secondary'):
        b=lim.get(k)
        if not b or b.get('usedPercent') is None:
            continue
        n=b.get('windowDurationMins')
        name={300:'5 giờ',10080:'Tuần',43200:'30 ngày',1440:'Ngày'}.get(n,f'{n} phút' if n else 'Kỳ')
        rows.append((name,100-b['usedPercent'],parse_time(b.get('resetsAt'))))
    q=quota(rows,'ChatGPT  ·  Gói CLI báo '+str(lim.get('planType') or 'chưa rõ').title())
    if (lim.get('spendControlReached') or (raw.get('ordinaryUsageAllowed') is False and q['percent']!=0)):
        q['halt']=True
        q['detail']='CLI báo hạn chế sử dụng. Kiểm tra tài khoản trước khi tiếp tục.'
    return q


def codex_quota(exe,base):
    with sp.Popen([exe,'app-server','-c','model_provider="openai"','--forced-login-method','chatgpt'],
                  cwd=base,stdin=sp.PIPE,stdout=sp.PIPE,stderr=sp.DEVNULL,env=environment(),
                  creationflags=FLAGS,encoding='utf-8',errors='replace') as proc:
        timer=threading.Timer(22,proc.kill)
        timer.daemon=True
        timer.start()
        try:
            calls=[('initialize',{'clientInfo':{'name':'relay','title':'Relay','version':'1.0'}}),('account/rateLimits/read',{})]
            for i,(method,params) in enumerate(calls):
                proc.stdin.write(json.dumps(dict(id=i,method=method,params=params))+'\n')
                proc.stdin.flush()
                for line in proc.stdout:
                    event=json.loads(line)
                    if event.get('id')==i:
                        if 'error' in event:
                            raise ValueError('Không đọc được hạn mức ChatGPT.')
                        if i:
                            return codex_limits(event['result'])
                        proc.stdin.write('{"method":"initialized"}\n')
                        proc.stdin.flush()
                        break
                else:
                    raise TimeoutError('Codex không phản hồi.')
        finally:
            timer.cancel()
            proc.kill()


def _no_transfer(message):
    # Error codes can be snake_case, kebab-case or normal prose.
    text=re.sub(r'[_-]+',' ',message.lower())
    return bool(re.search(
        r'\b(401|402|403|404|unauthori[sz]ed|forbidden|api.key|permission(?:s)?|denied|'
        r'auth(?:entication|ori[sz]ation)?|oauth|unauthenticated|credentials?|invalid.token|token.expired|'
        r'context.length|context.window|deactivated|suspend(?:ed)?|suspension|banned|policy|'
        r'abuse|restric(?:ted|tion[s]?)|disabled|revoked|safety|unusual.activity|suspicious|'
        r'account.(?:closed|terminated|inactive|under.review)|cancel(?:l?ed|lation)|'
        r'blocked|locked|violation|billing|spend(?:ing)?.limit|spend.control|payment|'
        r'(?:out.of|insufficient|no).credits?|credits?.(?:exhausted|balance|depleted)|'
        r'sign.in|log.in|login|tool|mcp|command.execution|sandbox|agent.message|'
        r'assistant|agent.response|function.call|file.change)\b',text))


def is_quota_error(message):
    m=message.lower().replace('’',"'")
    if _no_transfer(m):
        return False
    return bool(re.search(r"usage[_ -]limit[_ -](?:reached|exceeded)|(?:you(?:'ve| have)?|account) (?:hit|reached|exceeded) (?:your |the |a )?(?:usage|weekly|daily|monthly|five.hour|5.hour|model) limit|(?:quota|allowance)(?: for [^\n]{1,60}?)?(?: has been| is| was)?[_ -](?:exceeded|exhausted|depleted|reached)|exhausted (?:your |the )?(?:model )?quota|insufficient_quota|no (?:remaining )?quota (?:left|remaining|available)|(?:weekly|daily|monthly|five.hour|5.hour|model|plan) (?:usage |rate )?limit (?:reached|exceeded)|model[_ -]quota[_ -]limit|(?:rate.limit|resource_exhausted|429).{0,160}(?:quota reset|reset[s ]+at|weekly limit|usage limit)",m,re.S))


def model_command(key,exe,model,prompt,*,direct=False,read_only=False):
    if key=='codex':
        args=[exe,'exec','--ignore-user-config','-c','model_provider="openai"',
              '-c','forced_login_method="chatgpt"','-c','windows.sandbox="elevated"',
              '-c','approval_policy="never"','--sandbox','read-only' if (direct or read_only) else 'workspace-write',
              '--skip-git-repo-check','--ephemeral','--json']
        if direct:
            args.extend(['--ignore-rules','--web-search','disabled','--no-subagents','--no-read-memories',
                         '-c','mcp_servers={}','-c','suppress_unstable_features_warning=true',
                         '--enable','skip_host_skill_discovery'])
            for feature in _CHAT_DISABLE:
                args.extend(['--disable',feature])
        if model:
            args.extend(['--model',model])
        return args+['-'],prompt.encode('utf-8')
    return _agy_command(exe,model,prompt,read_only=read_only,direct=direct)


def _agy_command(exe,model,prompt,*,read_only=False,schema=None,direct=False):
    options=['--mode','accept-edits']
    if read_only or direct:
        settings=_CHAT_SETTINGS if direct else _READ_ONLY_SETTINGS
        options=['--mode','plan','--disable-slash-commands','--settings',json.dumps(settings)]
        if direct:
            options.append('--no-server')
        if schema is not None:
            options.extend(['--json-schema',json.dumps(schema)])
    args=[exe,*options,'--sandbox','--model',model,'--input-format','stream-json',
          '--output-format','stream-json','--print-timeout','2h','--print=']
    data={'event':'user','message':{'role':'user','content':prompt}}
    return args,(json.dumps(data,ensure_ascii=False)+'\n').encode('utf-8')


@dataclass
class Result:
    state: str
    message: str = ''


_HTTP_429=re.compile(
    r'\b(?:http(?:/\d(?:\.\d)?)?(?:[ _-]+(?:error|status(?:[ _-]?code)?))?|'
    r'status(?:[ _-]?code)?)[\s:=]+429\b|^\s*429(?:\s*$|\s*[: -]?\s*'
    r'(?:too many requests|resource_exhausted|rate limit)\b)',re.I)


def _provider_error(event):
    """Extract only failure fields. Neither stderr nor response/tool payloads are trusted."""
    parts=[]
    received_429=False
    while isinstance(event,dict):
        for name in ('code','status','status_code','statusCode','http_status','httpStatus',
                     'http_status_code','httpStatusCode','http_code','httpCode',
                     'error_code','error_type','type','reason',
                     'finished_reason','message','source','origin'):
            value=event.get(name)
            if not isinstance(value,(str,int)):
                continue
            if name not in ('source','origin') and _HTTP_429.search(str(value)):
                received_429=True
            if value and value not in ('turn.failed','ERROR','FAILED','error'):
                parts.append(str(value))
        event=event.get('error')
    if isinstance(event,(str,int)):
        parts.append(str(event))
        received_429=received_429 or bool(_HTTP_429.search(str(event)))
    reason=' '.join(dict.fromkeys(parts)).strip()
    limited=received_429 or is_quota_error(reason)
    return reason, limited and not _no_transfer(reason)


@dataclass(frozen=True)
class _AgyStep:
    conversation: str
    name: str
    ids: frozenset
    read_params: str

    @classmethod
    def parse(cls, step, info, name, params):
        # A step may gain a call ID later, and a terminal update may omit its index.
        ids={}
        for source in (info, step):
            for field in ('step_index','step_id','tool_call_id','id'):
                value=source.get(field)
                if type(value) in (int,str) and str(value).strip():
                    ids[field]=str(value)
        # Only identical file reads have a safe fallback identity without a call ID.
        # Keep the full parameters private and distinguish ranges and same-basename files.
        read_params=''
        if name=='read_file' and isinstance(params,dict) and (params.get('Path') or params.get('path')):
            read_params=json.dumps(params,sort_keys=True)
        return cls(str(step.get('conversation_id') or ''),name,frozenset(ids.items()),read_params)

    def matches(self, update):
        if self.conversation and update.conversation and self.conversation!=update.conversation:
            return False
        if self.name and update.name and self.name!=update.name:
            return False
        same_read=bool(self.read_params and update.read_params)
        if same_read and self.read_params!=update.read_params:
            return False
        if self.ids and update.ids:
            # Never merge different calls in a batch just because their index is equal.
            old,new=dict(self.ids),dict(update.ids)
            shared=old.keys() & new.keys()
            return bool(shared) and all(old[k]==new[k] for k in shared)
        if same_read:
            return True
        return not self.ids and not update.ids and self.name==update.name and self.conversation==update.conversation


class Decoder:
    def __init__(self,key,emit,*,planning=False):
        self.key=key
        self.emit=emit
        self.planning=planning
        self.buffer=''
        self.final=''
        self.completed=False
        self.error=None
        self.last_error=None
        self.pending=Counter()

    def _tool(self,kind,identifier,done):
        # Repeated updates for one step are idempotent. Without IDs, count each
        # start separately so a single completion cannot clear concurrent calls.
        key=(kind,identifier)
        if done:
            if self.pending[key]>1:
                self.pending[key]-=1
            else:
                self.pending.pop(key,None)
        elif identifier is None:
            self.pending[key]+=1
        else:
            self.pending[key]=1

    def _agy_tool(self,update,done):
        matches=[step for step in self.pending if step.matches(update)]
        if len(matches)==1:
            step=matches[0]
            if done:
                self.pending[step]-=1
                if not self.pending[step]:
                    del self.pending[step]
                return
            if step.ids or (step.read_params and update.read_params):
                # Fold progress snapshots into the same call, retaining all known aliases.
                del self.pending[step]
                update=_AgyStep(step.conversation or update.conversation,step.name or update.name,
                                step.ids | update.ids,step.read_params or update.read_params)
        if not done:
            self.pending[update]+=1

    def feed(self,obj):
        if not isinstance(obj,dict):
            return
        if self.key=='codex':
            typ=obj.get('type')
            if typ=='turn.completed':
                self.completed=True
            elif typ=='turn.failed':
                self.error=_provider_error(obj)
            elif typ=='error':
                self.last_error=_provider_error(obj)
            elif typ in ('item.completed','item.started'):
                item=obj.get('item')
                if not isinstance(item,dict):
                    return
                kind=item.get('type')
                if kind in ('command_execution','file_change','web_search','image_generation',
                            'function_call','tool','tool_call') or str(kind).endswith('_tool_call'):
                    self._tool(kind,item.get('id',item.get('call_id')),typ=='item.completed')
                if kind=='agent_message' and typ=='item.completed':
                    msg=item.get('text','')
                    self.buffer+=(('\n\n' if self.buffer else '')+msg)
                    if item.get('phase')!='commentary':
                        self.final=msg
                    self.emit('text',self.buffer)
                elif kind=='file_change':
                    changes=item.get('changes')
                    if not isinstance(changes,list):
                        changes=[]
                    files=', '.join(Path(c['path']).name for c in changes
                                    if isinstance(c,dict) and isinstance(c.get('path'),str) and c['path'])
                    self.action('Sửa tệp '+files,typ=='item.completed',item.get('status')=='failed')
                elif kind=='command_execution':
                    code=item.get('exit_code')
                    self.action('Chạy lệnh'+(f' (mã {code})' if code is not None else ''),typ=='item.completed',item.get('status')=='failed')
        elif obj.get('event')=='step_update':
            s=obj.get('step_update')
            if not isinstance(s,dict):
                return
            if s.get('step_type')=='agent_response' and s.get('text_delta'):
                self.buffer+=s['text_delta']
                self.emit('text',self.buffer)
            elif s.get('step_type')=='tool':
                info=s.get('tool_info') if isinstance(s.get('tool_info'),dict) else {}
                state=str(s.get('state','')).upper()
                done=state in ('DONE','FAILED','CANCELLED','CANCELED')
                name=str(s.get('tool_name') or info.get('name') or '')
                params=info.get('parameters') or {}
                self._agy_tool(_AgyStep.parse(s,info,name,params),done)
                path=(params.get('Path') or params.get('path')) if isinstance(params,dict) else ''
                self.action((name or 'Công cụ')+(' · '+Path(str(path)).name if path else ''),done,state!='DONE')
        elif obj.get('event')=='result':
            r=obj.get('result')
            if not isinstance(r,dict) or (r.get('status')=='SUCCESS' and not self.planning
                                          and not isinstance(r.get('response',''),str)):
                self.error=('CLI trả về event result không hợp lệ.',False)
                return
            if r.get('status')=='SUCCESS':
                self.completed=True
                self.final=r.get('response','')
                if self.planning:
                    plan=r.get('structured_output')
                    if plan is not None:
                        self.final=plan
                    if not isinstance(self.final,str):
                        self.final=json.dumps(self.final,ensure_ascii=False)
            else:
                self.error=_provider_error(r)

    def action(self,desc,done,failed):
        desc=redact(desc)[:180]
        if done:
            self.emit('action',('Lỗi · ' if failed else 'Đã chạy · ')+desc)
        else:
            self.emit('activity',desc)

    def finish(self,code,diagnostics=''):
        reason,limited=self.error or (self.last_error if code else None) or ('',False)
        success=not code and self.completed and not self.error
        if self.pending and (success or limited):
            # Do not expose arguments, file paths, IDs or arbitrary tool names in diagnostics.
            names={step.name if isinstance(step,_AgyStep) else step[0] for step in self.pending}
            known=names & {'read_file','write_file','command','command_execution','file_change','mcp_tool_call'}
            detail=', '.join(sorted(known)) if known else 'không rõ loại'
            return Result('error',f'Có lệnh gọi công cụ chưa hoàn tất ({self.pending.total()} lượt, {detail}). '
                          'Relay đã dừng. Hãy kiểm tra các tệp và tiến trình trước khi thử lại.')
        if success and (self.final or self.buffer).strip():
            message=self.final or self.buffer
            return Result('ok',message if self.planning else message.strip())
        if not reason or reason in ('error','unknown'):
            reason=diagnostics or 'CLI kết thúc mà chưa trả lời.'
        return Result('quota' if limited else 'error',redact(reason).strip()[:1000])


def stop_process(proc):
    if proc.poll() is not None:
        return
    if os.name=='nt':
        try:
            exe=Path(os.environ['SystemRoot'])/'System32/taskkill.exe'
            sp.run([str(exe),'/PID',str(proc.pid),'/T','/F'],creationflags=FLAGS,
                   stdout=sp.DEVNULL,stderr=sp.DEVNULL,timeout=5)
        except (OSError,sp.TimeoutExpired):
            pass
    if proc.poll() is None:
        proc.kill()


def run_model(key,model,prompt,folder,cancel,emit,*,read_only=False):
    if cancel.is_set():
        return Result('cancelled')
    if not folder:
        with tempfile.TemporaryDirectory(prefix='relay-chat-') as isolated:
            return _run_model_in(key,model,prompt,isolated,cancel,emit,direct=True)
    return _run_model_in(key,model,prompt,folder,cancel,emit,direct=False,read_only=read_only)


def _run_model_in(key,model,prompt,folder,cancel,emit,*,direct,read_only=False):
    exe=find_cli(key)
    args,data=model_command(key,exe,model,prompt,direct=direct,read_only=read_only)
    if cancel.is_set():
        return Result('cancelled')
    if key=='codex':
        status=capture([exe,'login','status'],folder if direct else Path.home(),12,False,direct=direct)
        if 'logged in using chatgpt' not in status.lower():
            return Result('error','Cần đăng nhập Codex bằng ChatGPT. Hãy kiểm tra codex login status.')
    return _run_cli(key,args,data,folder,cancel,emit,direct=direct)


def run_planner(level,prompt,folder,cancel,emit):
    """Run one read-only Neon planning turn. The board validates its returned text."""
    return _run_read_only_neon(level,prompt,folder,cancel,emit,schema=_PLAN_SCHEMA)


def run_reviewer(level,prompt,folder,cancel,emit):
    """Review a user-supplied result once, returning free-form Markdown."""
    return _run_read_only_neon(level,prompt,folder,cancel,emit)


def _run_read_only_neon(level,prompt,folder,cancel,emit,*,schema=None):
    if cancel.is_set():
        return Result('cancelled')
    if not isinstance(level,str) or level not in NEON_MODELS:
        return Result('error','Hãy chọn Gemini Neon High hoặc Medium.')
    try:
        args,data=_agy_command(find_cli('gemini'),NEON_MODELS[level],prompt,read_only=True,schema=schema)
        return _run_cli('gemini',args,data,folder,cancel,emit,planning=schema is not None)
    except (ValueError,OSError,sp.SubprocessError) as exc:
        return Result('error',redact(str(exc))[:650])


def _chat_tool_event(key,event):
    if key=='codex':
        item=event.get('item')
        return (event.get('type') in ('item.started','item.updated','item.completed') and
                isinstance(item,dict) and item.get('type') not in ('agent_message','reasoning','plan','error'))
    step=event.get('step_update')
    return event.get('event')=='step_update' and isinstance(step,dict) and step.get('step_type')=='tool'


def _run_cli(key,args,data,folder,cancel,emit,*,planning=False,direct=False):
    if cancel.is_set():
        return Result('cancelled')
    proc=sp.Popen(args,cwd=folder,env=_chat_environment() if direct else environment(),
                  stdin=sp.PIPE,stdout=sp.PIPE,stderr=sp.PIPE,creationflags=FLAGS)
    q=Queue()
    def read(pipe,src):
        try:
            with pipe:
                for line in pipe:
                    q.put((src,line.decode('utf-8','replace').rstrip()))
        finally:
            q.put((src,None))
    def write():
        try:
            with proc.stdin:
                proc.stdin.write(data)
        except OSError:
            pass
    for pipe,src in [(proc.stdout,1),(proc.stderr,2)]:
        threading.Thread(target=read,args=(pipe,src),daemon=True).start()
    threading.Thread(target=write,daemon=True).start()
    dec=Decoder(key,emit,planning=planning)
    seen=0
    diag=deque(maxlen=4)
    start=time.monotonic()
    try:
        while seen<2 or proc.poll() is None:
            if cancel.is_set():
                return Result('cancelled')
            if time.monotonic()-start>7200:
                return Result('error','Đã dừng sau 2 giờ. Kiểm tra tiến độ trước khi thử lại.')
            try:
                src,line=q.get(timeout=.15)
            except Empty:
                continue
            if line is None:
                seen+=1
            elif src==1:
                try:
                    obj=json.loads(line)
                except json.JSONDecodeError:
                    continue
                if isinstance(obj,dict):
                    # A provider reporting a tool in text-only mode must not continue or hand off.
                    if direct and _chat_tool_event(key,obj):
                        return Result('error','CLI báo sử dụng công cụ trong chế độ trò chuyện. Relay đã dừng.')
                    try:
                        dec.feed(obj)
                    except Exception as exc:
                        diag.append(redact(f'Lỗi xử lý event CLI ({type(exc).__name__}): {exc}')[:360])
                        return Result('error',diag[-1])
            elif line.strip() and ' WARN ' not in line:
                diag.append(line[:360])
        return dec.finish(proc.returncode,'\n'.join(diag))
    finally:
        stop_process(proc)
        proc.wait(timeout=8)


