// Scoped inside the main UI module. Board records live on disk, drafts stay in this window.
const flow=$('flow'), flowGoals=new Map(), selectedSkills=new Map();
let flowActive=false, planPath='', flowRunning='', flowIssue='', stageReady=false;
let board=null, hasGit=false, flowLevel='high', loadID=0;
let pairLead='muse', pairCycles=2, pairWorktree=false, pairFallback=true, recipes=[], autoChain=null;
const levelTitle=level=>level==='medium'?'Neon Medium':'Neon High';
const roleLabels={propose:'Đề xuất',implement:'Thực thi',critique:'Phản biện',refine:'Tinh chỉnh',guidance:'Chỉ dẫn'};
const taskKey=i=>board.id+'-'+i;
const jobRef=i=>({id:board.id,index:i});
function actionButton(title,handler,style='',glyph,id){
  const button=btn(title,handler,style,glyph);button.dataset.idle='';button.disabled=isBusy();if(id)button.id=id;return button;
}
function renderRounds(container,rounds,live=false){
  if(!rounds?.length)return;
  const box=create('div','rounds-box'+(live?' live':''));
  box.append(create('strong','provider','Nhật ký đồng luyện Muse ↔ Codex ('+rounds.length+' vòng)'));
  rounds.forEach((entry,i)=>{
    const item=create('div','round-item');
    const head=create('div','round-head');
    const actor=entry.actor==='muse'?'muse':entry.actor==='human'?'human':'codex';
    const who=actor==='muse'?'Muse':actor==='human'?'Bạn':'Codex';
    const badge=create('span','round-badge '+actor,'Vòng '+(i+1)+' · '+who+' · '+(roleLabels[entry.role]||entry.role));
    head.append(badge);
    if(entry.time)head.append(create('small','',entry.time));
    item.append(head,create('pre','scroll',entry.text));
    box.append(item);
  });
  container.append(box);
}
function focusPlan(){
  const target=flow.querySelector('#planGoal, #pairRun, #reviewTask, #approveTask, #planStart, button:enabled');
  if(target)target.focus({preventScroll:true});else flow.focus({preventScroll:true});
}
function showConversation(){
  if(!flowActive||flowRunning)return;
  flowActive=false;shell.classList.remove('planning');flow.hidden=true;$('toChat').hidden=true;
  controls();resizeEntry();prompt.focus();
}
function mountProject(path){
  planPath=path||'';
  board=null;hasGit=false;flowLevel='high';flowIssue='';autoChain=null;loadID++;
  if(!planPath){
    flowActive=false;shell.classList.remove('planning');flow.hidden=true;$('toChat').hidden=true;
    flow.replaceChildren();renderPlanOverview();return;
  }
  flowActive=true;shell.classList.add('planning');flow.hidden=false;$('toChat').hidden=false;
  loadFlow();
}
async function showPlan(){
  if(!state?.path||isBusy()||modal.open||confirm.open)return;
  drawer(false);hideMenu();hideSlash();
  if(!flowActive){
    flowActive=true;shell.classList.add('planning');flow.hidden=false;$('toChat').hidden=false;
    controls();
  }
  if(board===null&&!flowRunning)await loadFlow();else renderFlow();
}
$('projectPlan').onclick=showPlan;$('toChat').onclick=showConversation;
async function loadFlow(){
  const id=++loadID, targetPath=state?.path||'';
  flowIssue='';board=null;flow.replaceChildren();renderPlanOverview();
  if(!targetPath){renderFlow();return;}
  try{
    const [result,recipeList]=await Promise.all([call('board'),call('recipes').catch(()=>[])]);
    if(id!==loadID||state?.path!==targetPath)return;
    board=result.board;hasGit=!!result.hasGit;flowLevel=board?.level||'high';recipes=recipeList||[];
    if(flowActive){renderFlow();flow.scrollTop=0;}else{renderPlanOverview();}
  }catch(err){if(id===loadID)warn(err);}
}
async function finishStage(cancelled){
  const finished=flowRunning, ok=stageReady&&!cancelled&&!flowIssue;
  flowRunning='';stageReady=false;
  if(finished==='pair_run'){
    if(ok)updateBridgeLabel('success');
    else if(/muse|bridge|8787|mcp/i.test(flowIssue||''))updateBridgeLabel('error');
  }
  if(!ok||!board||!state?.path){
    autoChain=null;renderFlow();controls();return;
  }
  const idx=board.tasks.findIndex(t=>t.status!=='done');
  const task=idx>=0?board.tasks[idx]:null;
  if(finished==='plan'&&autoChain?.active&&!state.readOnly&&task&&task.status==='pending'){
    try{
      const skills=selectedSkills.get(taskKey(idx))||[];
      await call('pair_run',{...jobRef(idx),skills,lead:pairLead,cycles:pairCycles,useWorktree:useTaskWorktree(idx),workerFallback:pairFallback,approved:true});
      flowRunning='pair_run';flowIssue='';stageReady=false;state.busy=true;stopping=false;
      renderFlow();controls();return;
    }catch(e){
      flowIssue=e.message||String(e);autoChain=null;
      if(/muse|bridge|8787|mcp/i.test(flowIssue))updateBridgeLabel('error');
      renderFlow();controls();return;
    }
  }
  if(finished==='pair_run'&&autoChain?.active&&task&&task.status==='review'){
    try{
      await call('review',{...jobRef(idx),fallbackApproved:!!autoChain.fallbackApproved});
      flowRunning='review';flowIssue='';stageReady=false;state.busy=true;stopping=false;
      renderFlow();controls();return;
    }catch(e){
      flowIssue=e.message||String(e);autoChain=null;renderFlow();controls();return;
    }
  }
  autoChain=null;renderFlow();controls();
}
function renderFlow(newPlan=false){
  if(!flowActive)return;
  renderPlanOverview(newPlan);
  flow.replaceChildren();const page=create('div','flow-page'),head=create('div','flow-head');flow.append(page);
  head.append(create('h1','','Orchestrator'),create('span','spacer'));
  if(board&&!newPlan)head.append(actionButton('Kế hoạch mới',()=>renderFlow(true),'secondary','plus','newPlan'));
  page.append(head);
  const roles=create('div','roles');
  for(const [name,badge,glyph] of [['Lập kế hoạch',levelTitle(flowLevel),'gemini'],['Đồng luyện','Muse ↔ Codex','route'],['Kiểm tra và duyệt','Neon và bạn','check']]){
    if(roles.children.length)roles.append(svg('arrow-right',16));
    const role=create('div','role-name'),labels=create('div');labels.append(create('small','',name),create('strong','',badge));role.append(svg(glyph,19),labels);roles.append(role);
  }
  page.append(roles);
  if(!state.path){
    const empty=create('div','flow-empty');empty.append(create('h2','','Chọn dự án để bắt đầu'),create('p','','Mở thư mục dự án để Orchestrator tự bật và phối hợp Neon → Muse ↔ Codex.'),actionButton('Mở dự án',()=>openProject(),'primary','folder-plus'));page.append(empty);return;
  }
  if(state.readOnly)page.append(create('p','helper','Đang ở chế độ Chỉ đọc: chỉ lập kế hoạch và kiểm tra. Chuyển sang Sửa tệp để Muse ↔ Codex thực thi.'));
  if(flowIssue){
    const errBox=create('div','flow-issue');
    errBox.append(create('span','',flowIssue));
    if(/muse|bridge|8787|mcp/i.test(flowIssue)){
      errBox.append(btn('Mở Bridge',async()=>{try{await call('mcp_launch');notify('Đang mở Muse Bridge…');}catch(e){warn(e);}},'secondary','external'));
    }
    page.append(errBox);
  }
  if(flowRunning){
    const workLabels={plan:'Neon · Lập kế hoạch',review:'Neon · Kiểm tra kết quả',codex_step:'Codex · Thực thi',pair_run:'Muse ↔ Codex · Đồng luyện'};
    const status=create('div','flow-work');
    const text=create('span','',stopping?'Đang dừng…':workLabels[flowRunning]||'Đang thực hiện');text.id='flowStatus';
    const cancel=btn('Dừng',()=>{autoChain=null;stop();cancel.disabled=true;text.textContent='Đang dừng…';},'secondary','stop');
    status.append(text,cancel);page.append(status);
    if((flowRunning==='pair_run'||flowRunning==='codex_step')&&board){
      const activeIdx=board.tasks.findIndex(t=>t.status!=='done');
      if(activeIdx>=0&&board.tasks[activeIdx]?.rounds?.length){
        renderRounds(page,board.tasks[activeIdx].rounds,true);
      }
    }
    return;
  }
  if(!board||newPlan){
    const box=create('div','plan-box'),title=create('label','','Mục tiêu dự án');title.htmlFor='planGoal';
    const input=create('textarea','scroll');input.id='planGoal';input.rows=4;input.placeholder='Nhập mục tiêu để Neon chia việc và tự phối hợp Muse ↔ Codex thực hiện…';input.value=flowGoals.get(state.path)??prompt.value;
    const row=create('div','flow-actions'),levels=create('div','levels');
    for(const lev of ['high','medium']){
      const option=btn(levelTitle(lev),()=>{flowLevel=lev;for(const b of levels.children)b.setAttribute('aria-pressed',b===option);roles.querySelector('strong').textContent=levelTitle(lev);renderPlanOverview(true);});
      option.id='plan-'+lev;option.setAttribute('aria-pressed',lev===flowLevel);levels.append(option);
    }
    const recipesWrap=create('div','recipes-bar');
    for(const rec of recipes){
      const chip=create('span','recipe-chip');
      const applyBtn=btn(rec.name,()=>{
        input.value=rec.goal;flowGoals.set(state.path,rec.goal);
        flowLevel=rec.level||'high';pairLead=rec.lead||'muse';pairCycles=rec.cycles||2;
        for(const b of levels.children)b.setAttribute('aria-pressed',b.id==='plan-'+flowLevel);
        roles.querySelector('strong').textContent=levelTitle(flowLevel);renderPlanOverview(true);
        input.focus();
      },'recipe-apply');
      applyBtn.title=rec.goal;
      chip.append(applyBtn);
      if(!rec.builtin){
        const delBtn=btn('×',async e=>{
          e.stopPropagation();
          if(!await ask('Xóa mẫu quy trình?','Xóa mẫu “'+rec.name+'”?','Xóa'))return;
          try{recipes=await call('delete_recipe',{id:rec.id});renderFlow(newPlan);notify('Đã xóa mẫu quy trình.');}catch(err){warn(err);}
        },'recipe-del');
        delBtn.title='Xóa mẫu này';
        chip.append(delBtn);
      }
      recipesWrap.append(chip);
    }
    recipesWrap.append(actionButton('Lưu mẫu',()=>saveRecipeDialog(input.value),'secondary','plus','saveRecipeBtn'));
    row.append(levels,create('span','spacer'));
    if(board)row.append(btn('Quay lại',()=>renderFlow()));
    const startLabel=state.readOnly?'Lập kế hoạch':'Lập kế hoạch & Tự thực hiện';
    const launch=actionButton(startLabel,()=>runNeon('plan',{level:flowLevel,goal:input.value,replaceId:board?.id||null}),'primary','gemini','planStart');row.append(launch);
    input.oninput=()=>flowGoals.set(state.path,input.value);
    input.onkeydown=e=>{if(e.ctrlKey&&e.key==='Enter'){e.preventDefault();launch.click();}};
    box.append(input,row);page.append(create('strong','provider','Mẫu quy trình'),recipesWrap,title,box);
    if(board)page.append(create('p','helper','Kế hoạch đang lưu vẫn được giữ cho tới khi kế hoạch mới sẵn sàng.'));
    input.focus();return;
  }
  const completed=board.tasks.filter(t=>t.status==='done').length;
  const summary=create('div','flow-summary'),progress=create('span','flow-count',completed+' / '+board.tasks.length+' đã duyệt');
  summary.append(create('h2','',board.goal),progress);page.append(summary);
  const laneCounts={
    pending:board.tasks.filter(t=>t.status==='pending').length,
    sent:board.tasks.filter(t=>t.status==='sent'&&t.handoff?.verdict!=='needs_human').length,
    human:board.tasks.filter(t=>t.status==='sent'&&t.handoff?.verdict==='needs_human').length,
    review:board.tasks.filter(t=>t.status==='review').length,
    done:completed,
  };
  const lanes=create('div','lane-strip');
  for(const [lbl,cnt,cls] of [['Chưa giao',laneCounts.pending,''],['Đang luyện',laneCounts.sent,''],['Cần bạn',laneCounts.human,laneCounts.human?'warn':''],['Chờ duyệt',laneCounts.review,''],['Đã duyệt',laneCounts.done,'']]){
    if(cnt)lanes.append(create('span','lane-pill'+(cls?' '+cls:''),lbl+': '+cnt));
  }
  if(completed<board.tasks.length)lanes.append(create('span','lane-pill lock','Việc hiện tại · '+(completed+1)));
  page.append(lanes);
  const progressBar=create('div','flow-bars');for(const t of board.tasks)progressBar.append(create('i',t.status));page.append(progressBar);
  const stack=create('div','tasks');page.append(stack);
  board.tasks.forEach((task,index)=>{
    const current=index===completed,done=task.status==='done',pending=task.status==='pending',waiting=task.status==='sent';
    const section=create('details','task '+task.status+(current?' current':'')),line=create('summary');section.open=current;
    const number=create('span','task-number',done?'':String(index+1));if(done)number.append(svg('check',14));
    const roundTag=task.rounds?.length?' · '+task.rounds.length+' vòng':'';
    const needsHuman=waiting&&task.handoff?.verdict==='needs_human';
    const label=needsHuman?'Cần bạn trả lời':({pending:current?'Sẵn sàng':'Chờ đến lượt',sent:'Đang luyện'+roundTag,review:'Chờ duyệt',done:'Đã duyệt'})[task.status];
    line.append(number,create('strong','',task.title),create('small','',label),svg('chevron-down',15));section.append(line);stack.append(section);
    const body=create('div','task-body');section.append(body);body.append(create('p','',task.instructions),create('strong','provider','Tiêu chí nghiệm thu'),create('p','',task.acceptance));
    if(needsHuman){
      const gate=create('div','human-gate');
      gate.append(create('strong','','Cần bạn xác nhận'),create('p','',task.handoff.note||'Hãy nhập chỉ dẫn để tiếp tục.'));
      const replyRow=create('div','guidance-row');
      const replyInput=create('input','field');replyInput.id='humanReply';replyInput.placeholder='Nhập quyết định / chỉ dẫn cho Muse ↔ Codex…';
      const sendBtn=actionButton('Gửi chỉ dẫn',async()=>{
        const msg=replyInput.value.trim();if(!msg){notify('Hãy nhập chỉ dẫn trước khi gửi.',true);return;}
        if(!await taskAction(index,'round',{actor:'human',role:'guidance',text:msg}))return;
        notify('Đã gửi chỉ dẫn. Bấm Đồng luyện Muse ↔ Codex để tiếp tục.');
      },'primary','arrow-up','sendGuidance');
      replyInput.onkeydown=e=>{if(e.key==='Enter'){e.preventDefault();sendBtn.click();}};
      replyRow.append(replyInput,sendBtn);
      gate.append(replyRow);
      body.append(gate);
    }
    if(task.handoff?.worktree){
      const wtBox=create('div','wt-card');
      wtBox.append(create('strong','provider','Git Worktree cách ly · '+task.handoff.worktree.branch));
      if(task.handoff.changedFiles)wtBox.append(create('pre','scroll',task.handoff.changedFiles));
      const wtRow=create('div','wt-actions');
      if(!state.readOnly)wtRow.append(
        actionButton('Áp bản vá về dự án',async()=>{
          if(!await ask('Áp bản vá từ Worktree về dự án?','Relay sẽ kiểm tra xung đột (git apply --check) trước khi áp thay đổi từ nhánh '+task.handoff.worktree.branch+' vào thư mục dự án hiện tại.','Áp bản vá'))return;
          writing=true;controls();
          try{const res=await call('worktree_apply',{...jobRef(index),approved:true,branch:task.handoff.worktree.branch});notify('Đã áp bản vá về dự án'+(res?.stat?': '+res.stat.split('\n').pop():'.'));}
          catch(e){warn(e);}finally{writing=false;controls();}
        },'secondary','check','wtApply'),
        actionButton('Xóa worktree',async()=>{
          if(!await ask('Xóa Git Worktree?','Xóa thư mục Worktree và nhánh tạm '+task.handoff.worktree.branch+'? (Thay đổi chưa áp về dự án sẽ bị bỏ.)','Xóa worktree'))return;
          writing=true;controls();
          try{board=await call('worktree_remove',{...jobRef(index),approved:true,branch:task.handoff.worktree.branch});renderFlow();notify('Đã xóa Git Worktree.');}
          catch(e){warn(e);}finally{writing=false;controls();}
        },'','x','wtRemove')
      );
      wtBox.append(wtRow);
      body.append(wtBox);
    }
    if(task.handoff?.autoSkills?.length){
      const pills=create('div','auto-skills-strip');
      pills.append(create('span','auto-skill-label','Skill tự động:'));
      for(const name of task.handoff.autoSkills)pills.append(create('span','auto-skill-pill',name));
      body.append(pills);
    }
    renderRounds(body,task.rounds);
    if(task.result)body.append(create('strong','provider',pending||waiting?'Kết quả lần trước':'Kết quả tổng hợp'),create('pre','scroll',task.result));
    if(task.feedback)body.append(create('strong','provider','Nhận xét của '+levelTitle(board.level)),create('pre','scroll feedback',task.feedback));
    const row=create('div','flow-actions');
    if(pending)row.append(actionButton('Sửa việc',()=>editJob(index),'','notes'));
    if(done&&index===completed-1&&(!board.tasks[completed]||board.tasks[completed].status==='pending'))row.append(actionButton('Mở lại',()=>taskAction(index,'reopen'),'','refresh'));
    if(current){
      if((pending||waiting)&&!needsHuman&&!state.readOnly){
        const pairBar=create('div','pair-bar');
        const pairControls=create('div','pair-controls');
        const leads=create('div','levels');
        for(const [val,lbl] of [['muse','Muse → Codex'],['codex','Codex → Muse']]){
          const b=btn(lbl,()=>{pairLead=val;for(const x of leads.children)x.setAttribute('aria-pressed',x===b);});
          b.id='lead-'+val;b.setAttribute('aria-pressed',val===pairLead);leads.append(b);
        }
        const cycs=create('div','levels');
        for(const n of [1,2,3]){
          const b=btn(n+' vòng',()=>{pairCycles=n;for(const x of cycs.children)x.setAttribute('aria-pressed',x===b);});
          b.id='cycles-'+n;b.setAttribute('aria-pressed',n===pairCycles);cycs.append(b);
        }
        pairControls.append(leads,cycs);
        if(task.handoff?.worktree){
          pairControls.append(create('span','provider','Tiếp tục trong Worktree đã tạo'));
        }else if(hasGit){
          const wtToggle=btn('Worktree cách ly',()=>{pairWorktree=!pairWorktree;wtToggle.setAttribute('aria-pressed',String(pairWorktree));},'pair-toggle');
          wtToggle.id='toggleWorktree';wtToggle.setAttribute('aria-pressed',String(pairWorktree));
          wtToggle.title='Chạy Codex trên nhánh Git Worktree riêng, không sửa trực tiếp thư mục chính';
          pairControls.append(wtToggle);
        }
        const fbToggle=btn('Dự phòng CLI',()=>{pairFallback=!pairFallback;fbToggle.setAttribute('aria-pressed',String(pairFallback));},'pair-toggle');
        fbToggle.id='toggleFallback';fbToggle.setAttribute('aria-pressed',String(pairFallback));
        fbToggle.title='Nếu Codex hết hạn mức, tự chuyển sang Claude/Gemini CLI miễn phí (không dùng API tính phí)';
        pairControls.append(fbToggle);
        pairBar.append(pairControls,create('span','spacer'),actionButton('Đồng luyện Muse ↔ Codex',()=>runPair(index),'primary','route','pairRun'));
        body.append(pairBar);
      }
      if(pending||waiting){
        const ids=selectedSkills.get(taskKey(index))||[];
        row.append(actionButton('Skill'+(ids.length?' · '+ids.length:''),()=>skillsDialog(index),'','workflow','jobSkills'),create('span','spacer'));
        if(waiting)row.append(actionButton('Thu hồi',()=>taskAction(index,'rework')));
        if(!needsHuman&&!state.readOnly)row.append(actionButton('Chạy Codex',()=>runCodexStep(index),'secondary','codex','taskCodex'));
        if(waiting&&task.rounds?.length)row.append(actionButton('Chốt để kiểm tra',()=>taskAction(index,'result',{fromRounds:true}),'primary',null,'submitResult'));
      }else{
        row.append(actionButton('Làm lại',()=>taskAction(index,'rework'),'','refresh','jobRework'),create('span','spacer'),actionButton('Nhờ Neon kiểm tra',()=>runNeon('review',jobRef(index)),'secondary','gemini','reviewTask'),actionButton('Duyệt',()=>taskAction(index,'approve'),'primary','check','approveTask'));
      }
    }
    if(row.children.length)body.append(row);
  });
  if(completed===board.tasks.length)page.append(create('p','flow-success','Bạn đã duyệt toàn bộ công việc trong kế hoạch.'));
  if(completed>1)stack.querySelector('.current')?.scrollIntoView({block:'nearest'});
}
function saveRecipeDialog(currentGoal){
  if(isBusy())return;
  dialog('Lưu mẫu quy trình (Recipe)',520);
  const nameInput=create('input','field');nameInput.id='recipeName';nameInput.placeholder='Ví dụ: Kiểm thử API + sửa lỗi';
  const goalInput=create('textarea','field scroll');goalInput.id='recipeGoal';goalInput.rows=5;goalInput.value=currentGoal||'';
  const nameLbl=create('label','provider','Tên mẫu');nameLbl.htmlFor=nameInput.id;
  const goalLbl=create('label','provider','Mục tiêu mẫu');goalLbl.htmlFor=goalInput.id;
  content.append(nameLbl,nameInput,goalLbl,goalInput,create('p','helper','Mẫu sẽ lưu kèm cấu hình hiện tại: '+levelTitle(flowLevel)+' · '+(pairLead==='muse'?'Muse → Codex':'Codex → Muse')+' · '+pairCycles+' vòng.'));
  editorChanged=()=>!!nameInput.value.trim();
  formActions(async()=>{
    recipes=await call('save_recipe',{name:nameInput.value,goal:goalInput.value,level:flowLevel,lead:pairLead,cycles:pairCycles});
    modal.close();renderFlow(true);notify('Đã lưu mẫu quy trình mới.');
  },'Lưu mẫu');
  nameInput.focus();
}
async function runNeon(mode,payload){
  if(isBusy())return;
  if(mode==='plan'&&!payload.goal.trim()){notify('Hãy nhập mục tiêu cho Neon.',true);return;}
  const replace=mode==='plan'&&board;
  const autoExec=mode==='plan'&&!state.readOnly;
  const message=mode==='review'
    ?'Neon sẽ kiểm tra kết quả của bộ đôi Muse ↔ Codex theo tiêu chí. Bạn quyết định có duyệt hay không.'
    :autoExec
      ?'Sau khi xác nhận, Neon sẽ lập kế hoạch, sau đó tự động giao việc đầu tiên cho Muse ↔ Codex đồng luyện (qua Muse Bridge + Codex CLI) và tự gửi kết quả về Neon kiểm tra. Bạn là người duyệt cuối cùng.'
      :'Neon sẽ nhận mục tiêu, ghi chú và bản bàn giao dự án để lập kế hoạch (chế độ Chỉ đọc).';
  const fallbackNote=state.settings.fallback?' Nếu gặp hạn mức trên một CLI, Relay có thể tự chuyển sang CLI dự phòng và giữ ngữ cảnh.':'';
  if(!await ask(mode==='review'?'Nhờ Neon kiểm tra?':replace?'Thay kế hoạch hiện tại?':'Chạy Orchestrator cho dự án?',
    message+fallbackNote+((autoExec||state.settings.fallback)?codexBillingNote():'')+(replace?' Kế hoạch cũ sẽ được thay thế khi kế hoạch mới sẵn sàng.':''),
    mode==='plan'?(autoExec?'Bắt đầu':'Lập kế hoạch'):'Kiểm tra'))return;
  sending=true;controls();
  try{
    autoChain=autoExec?{active:true,fallbackApproved:!!state.settings.fallback}:null;
    await call(mode,{...payload,fallbackApproved:!!state.settings.fallback});
    flowRunning=mode;flowIssue='';stageReady=false;state.busy=true;stopping=false;renderFlow();
  }catch(e){autoChain=null;warn(e);}finally{sending=false;controls();}
}
function useTaskWorktree(index){return !!board.tasks[index].handoff?.worktree||(hasGit&&(pairWorktree||state.execMode==='worktree'));}
async function runCodexStep(index){
  if(isBusy()||!state.path)return;
  const skills=selectedSkills.get(taskKey(index))||[];
  const wtNote=useTaskWorktree(index)?' trên nhánh Git Worktree cách ly':' trực tiếp trong thư mục dự án';
  if(!await ask('Chạy Codex cho việc '+(index+1)+'?','Codex sẽ đọc và có thể sửa tệp'+wtNote+', kèm ngữ cảnh các vòng trước và skill tự động theo ngữ cảnh'+(skills.length?' (+ '+skills.length+' skill đã ghim)':'')+'.'+codexBillingNote(),'Chạy Codex'))return;
  sending=true;controls();
  try{
    autoChain=null;
    await call('codex_step',{...jobRef(index),skills,useWorktree:useTaskWorktree(index),workerFallback:pairFallback,approved:true});
    flowRunning='codex_step';flowIssue='';stageReady=false;state.busy=true;stopping=false;renderFlow();
  }catch(e){warn(e);}finally{sending=false;controls();}
}
async function runPair(index){
  if(isBusy()||!state.path)return;
  const skills=selectedSkills.get(taskKey(index))||[];
  const orderText=pairLead==='muse'?'Muse đề xuất → Codex thực thi → Muse phản biện → Codex tinh chỉnh':'Codex thực thi → Muse phản biện → Codex tinh chỉnh';
  const extras=(useTaskWorktree(index)?' · Git Worktree cách ly':'')+(pairFallback?' · Dự phòng CLI khi hết hạn mức':'');
  if(!await ask('Bắt đầu đồng luyện Muse ↔ Codex?','Quy trình: '+orderText+' (tối đa '+pairCycles+' vòng, dừng sớm khi [ĐẠT] rồi tự chuyển sang Neon kiểm tra)'+extras+'.\n\nRelay kiểm tra Muse Bridge (127.0.0.1:8787) và lược bỏ thông tin nhạy cảm trước khi gửi sang Muse.'+codexBillingNote(),'Bắt đầu đồng luyện'))return;
  sending=true;controls();
  try{
    autoChain={active:true,fallbackApproved:!!state.settings.fallback};
    await call('pair_run',{...jobRef(index),skills,lead:pairLead,cycles:pairCycles,useWorktree:useTaskWorktree(index),workerFallback:pairFallback,approved:true});
    flowRunning='pair_run';flowIssue='';stageReady=false;state.busy=true;stopping=false;renderFlow();
  }catch(e){autoChain=null;warn(e);}finally{sending=false;controls();}
}
async function taskAction(index,operation,fields={}){
  if(isBusy())return false;
  if(operation==='rework'&&!await ask('Đưa việc về bước chuẩn bị?','Bạn có thể chỉnh yêu cầu rồi cho Muse ↔ Codex chạy lại. Relay giữ nhật ký đồng luyện và nhận xét đã lưu.','Đồng ý'))return false;
  writing=true;controls();try{
    board=await call('task',{...jobRef(index),operation,fields});
    renderFlow();return true;
  }catch(e){warn(e);return false;}finally{writing=false;controls();}
}
function editJob(index){
  const task=board.tasks[index], editors={};dialog('Chỉnh công việc',575);
  for(const [key,name] of Object.entries({title:'Tên việc',instructions:'Hướng dẫn',acceptance:'Tiêu chí nghiệm thu'})){
    const label=create('label','provider',name),field=create(key==='title'?'input':'textarea','field scroll');field.id='edit-'+key;label.htmlFor=field.id;
    field.value=task[key];field.rows=key==='instructions'?6:3;editors[key]=field;content.append(label,field);
  }
  editorChanged=()=>Object.keys(editors).some(k=>editors[k].value!==task[k]);
  formActions(async()=>{const fields=Object.fromEntries(Object.entries(editors).map(([k,node])=>[k,node.value]));board=await call('task',{...jobRef(index),operation:'edit',fields});modal.close();renderFlow();});
}
async function skillsDialog(index){
  if(!state.path||!board)return;
  const owner=state;
  try{
    const task=board.tasks[index];
    const list=await call('skills',{query:task.title+' '+task.instructions+' '+board.goal});
    if(owner!==state||writing||!flowActive)return;
    dialog('Skill cho công việc',595);
    const initial=selectedSkills.get(taskKey(index))||[];const chosen=new Set(initial);
    const enabled=()=>list.filter(item=>chosen.has(item.id)).map(item=>item.id);
    const count=create('p','helper');const pickers=[];
    const refreshCount=()=>{const n=list.filter(s=>s.id!=='global:rules').length;count.textContent=n+' skill trên máy · Đã ghim '+chosen.size+'. Skill tự động luôn bật theo ngữ cảnh; tích chọn để ghim thêm cố định.';for(const [field,id] of pickers)field.checked=chosen.has(id);};
    const row=create('div','flow-actions');
    for(const [title,key] of [['Gợi ý','suggest'],['Chọn tất cả','all'],['Bỏ chọn','none']])row.append(btn(title,()=>{chosen.clear();for(const item of list)if((key==='all'&&item.id!=='global:rules')||(key==='suggest'&&item.suggested))chosen.add(item.id);refreshCount();},'secondary'));
    content.append(count,row);
    const entries=create('div','skills-list scroll');list.sort((a,b)=>Number(b.suggested)-Number(a.suggested));
    for(const item of list){
      const label=create('label','skill-row'),box=create('input'),title=create('strong','',item.name);box.type='checkbox';
      box.onchange=()=>{if(box.checked)chosen.add(item.id);else chosen.delete(item.id);refreshCount();};pickers.push([box,item.id]);
      const detail=create('span');if(item.suggested)title.append(create('small','','Gợi ý'));detail.append(title,create('span','',item.description||item.id));label.title=item.description;label.append(box,detail);entries.append(label);
    }
    if(!list.length)entries.append(create('p','','Chưa có skill. Relay tìm SKILL.md trong thư mục skill Gemini và .agent/skills hoặc .agents/skills của dự án.'));
    refreshCount();content.append(entries);
    editorChanged=()=>initial.length!==chosen.size||initial.some(id=>!chosen.has(id));
    formActions(async()=>{selectedSkills.set(taskKey(index),enabled());renderFlow();modal.close();},'Dùng cho việc này');
  }catch(err){warn(err);}
}
