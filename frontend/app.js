(() => {
'use strict';
const $ = id => document.getElementById(id);
const icon = window.RelayIcon;
const names = {auto:'Tự động', room:'Phòng chat', codex:'Codex', gemini:'Gemini', claude:'Claude', muse:'Muse Web', spark:'Muse Spark'};
const providers = ['codex','gemini','claude'];
const roomAll = ['gemini','claude','codex','muse'];
const geminiCatalog = [
  'gemini-4-neon-medium','gemini-4-neon-high','gemini-4-neon-xhigh','gemini-4-neon-low',
  'gemini-4-carbon-medium','gemini-4-carbon-high','gemini-4-carbon-low',
  'gemini-helium-medium','gemini-helium-high','gemini-helium-xhigh','gemini-helium-low',
  'gemini-4-hydrogen-medium','gemini-4-hydrogen-high','gemini-4-hydrogen-xhigh','gemini-4-hydrogen-low',
  'gemini-pro-orchestrator-neon','gemini-pro-orchestrator',
];
const geminiCycleOrder = [
  'gemini-4-neon-medium','gemini-4-neon-high','gemini-4-neon-xhigh','gemini-4-neon-low',
  'gemini-4-carbon-medium','gemini-4-carbon-high',
  'gemini-helium-medium','gemini-helium-high',
  'gemini-4-hydrogen-medium','gemini-4-hydrogen-high',
];
const geminiLabels = {
  'gemini-4-neon-medium':'Neon Medium','gemini-4-neon-high':'Neon High','gemini-4-neon-xhigh':'Neon XHigh','gemini-4-neon-low':'Neon Low',
  'gemini-4-carbon-medium':'Carbon Medium','gemini-4-carbon-high':'Carbon High','gemini-4-carbon-low':'Carbon Low',
  'gemini-helium-medium':'Helium Medium','gemini-helium-high':'Helium High','gemini-helium-xhigh':'Helium XHigh','gemini-helium-low':'Helium Low',
  'gemini-4-hydrogen-medium':'Hydrogen Medium','gemini-4-hydrogen-high':'Hydrogen High','gemini-4-hydrogen-xhigh':'Hydrogen XHigh','gemini-4-hydrogen-low':'Hydrogen Low',
  'gemini-pro-orchestrator-neon':'Orchestrator Neon','gemini-pro-orchestrator':'Orchestrator Carbon',
};
const geminiLabel = id => geminiLabels[id] || (id ? id.replace(/^gemini-(?:\d+-)?/i,'').replace(/-/g,' ').replace(/\b\w/g,c=>c.toUpperCase()) : 'Gemini');
const geminiList = () => [...new Set([state?.settings?.gemini, ...(state?.models?.gemini||[]), ...geminiCatalog].filter(Boolean))];
const baseName = path => path.split(/[\\/]/).filter(Boolean).pop() || path;
const create = (tag, cls, text) => {
  const e = document.createElement(tag);
  if(cls) e.className = cls;
  if(text != null) e.textContent = text;
  return e;
};
function svg(name, size=17){
  const node = create('i'); node.innerHTML=icon(name,size); return node;
}
function help(node, title){ node.title=title; node.setAttribute('aria-label', title); }
function btn(text, fn, cls='', symbol){
  const el=create('button',cls,text);
  if(symbol) el.prepend(svg(symbol));
  el.onclick=fn; return el;
}
for (const node of document.querySelectorAll('[data-i]')){
  node.innerHTML=icon(node.dataset.i, +(node.dataset.size||17));
  if(node.title) help(node,node.title);
}
const modal=$('modal'), content=$('content'), actions=$('actions'), confirm=$('confirmDialog');
const prompt=$('prompt'), shell=$('shell'), menu=$('menu');
const drafts=new Map(), approved=new Set();
let state, spark, writing=false, stopping=false, sending=false, exiting=false, pendingHandoff=null;
let menuAnchor=null, toastTimer, editorChanged, saveDialog, refreshTimer;
const isBusy=()=>state.busy||sending||writing;
const warn=err=>notify(err.message||String(err),true);
function notify(message,error=false){
  if(modal.open){ $('err').textContent=message; $('err').hidden=false; return; }
  clearTimeout(toastTimer);
  $('toast').classList.toggle('warn',error);$('toast').textContent=message;
  $('toast').hidden=false;toastTimer=setTimeout(()=>$('toast').hidden=true,error?6200:2300);
}
async function call(action,payload={}){
  const result=await window.pywebview.api.request(action,payload);
  if(!result.ok) throw new Error(result.error);
  return result.data;
}
async function copy(text){
  try{ await call('copy',{text}); notify('Đã sao chép.');return true; }
  catch(e){warn(e);return false;}
}
const transcript=window.RelayTranscript.mount($('scroller'),{icon,copy,retry:()=>submit(true)});
function ask(title,body,accept,cancel='Hủy'){
  if(confirm.open) return Promise.resolve(false);
  $('askTitle').textContent=title; $('askText').textContent=body;
  $('yes').textContent=accept; $('no').textContent=cancel;
  confirm.returnValue=''; confirm.showModal(); $('no').focus();
  return new Promise(resolve=>{
    const finish=choice=>{confirm.close();resolve(choice);};
    $('yes').onclick=()=>finish(true);$('no').onclick=()=>finish(false);
    confirm.oncancel=()=>resolve(false);
  });
}
function dialog(title,width=486){
  hideMenu(); $('err').hidden=true; $('modalTitle').textContent=title;
  content.replaceChildren(); actions.replaceChildren(); editorChanged=saveDialog=null;
  modal.style.width='min('+width+'px, calc(100vw - 32px))';
  if(!modal.open)modal.showModal();
}
function formActions(save,label='Lưu'){
  saveDialog=async()=>{
    if(writing) return;
    $('err').hidden=true;writing=true;
    try{await save();}catch(e){warn(e);}finally{writing=false;controls();}
  };
  actions.append(btn('Hủy',closeDialog,'secondary'),btn(label,saveDialog,'primary'));
}
async function closeDialog(){
  if(writing||confirm.open)return;
  if(editorChanged?.()&&!await ask('Bỏ thay đổi?','Nội dung chưa lưu sẽ bị mất.','Bỏ thay đổi','Tiếp tục sửa'))return;
  modal.close();
}
modal.oncancel=e=>{e.preventDefault();closeDialog();}; $('cancel').onclick=closeDialog;
function hideMenu(){
  menu.hidden=true; menuAnchor?.removeAttribute('aria-expanded'); menuAnchor=null;
}
function pop(anchor,items){
  const same=menuAnchor===anchor;hideMenu(); if(same)return;
  menuAnchor=anchor;anchor.setAttribute('aria-expanded','true');menu.replaceChildren();
  for(const row of items){
    if(!row){menu.append(create('div','rule')); continue;}
    if(typeof row==='string'){menu.append(create('div','poplabel',row));continue;}
    const item=btn('',()=>{hideMenu();row.run();},'poprow',row.icon);
    const line=create('span','ellipsis',row.text);item.append(line);
    if(row.sub)line.append(create('small','ellipsis',row.sub));
    if(row.checked)item.append(svg('check',15));if(row.title)item.title=row.title;
    item.disabled=!!row.disabled; menu.append(item);
  }
  menu.style.maxHeight='';menu.hidden=false;
  const r=anchor.getBoundingClientRect(), w=menu.offsetWidth, h=menu.offsetHeight;
  const above=r.bottom+h+12>innerHeight&&r.top>innerHeight-r.bottom;
  menu.style.maxHeight=Math.max(80,(above?r.top:innerHeight-r.bottom)-16)+'px';
  menu.style.left=Math.max(8,Math.min(innerWidth-w-9,r.left))+'px';
  menu.style.top=(above?r.top-menu.offsetHeight-5:r.bottom+5)+'px';
  menu.querySelector('button:enabled')?.focus({preventScroll:true});
}
document.addEventListener('pointerdown',e=>{if(!menu.hidden&&!menu.contains(e.target)&&!menuAnchor?.contains(e.target))hideMenu();});
menu.onkeydown=e=>{
  if(e.key==='Tab'){hideMenu();return;}
  if(!['ArrowUp','ArrowDown'].includes(e.key))return;
  const rows=[...menu.querySelectorAll('button:enabled')];e.preventDefault();
  rows[(rows.indexOf(document.activeElement)+(e.key==='ArrowDown'?1:-1)+rows.length)%rows.length]?.focus();
};
const compact=matchMedia('(max-width:800px)');
function drawer(open){shell.classList.toggle('drawer',open);$('scrim').hidden=!open;}
function sidebar(){if(compact.matches)drawer(!shell.classList.contains('drawer'));else shell.classList.toggle('collapsed');}
$('collapse').onclick=$('expand').onclick=sidebar; $('scrim').onclick=()=>drawer(false);
compact.onchange=()=>drawer(false);window.addEventListener('resize',hideMenu);
$('fold').onclick=()=>{ $('recent').hidden=!$('recent').hidden;$('fold').setAttribute('aria-expanded',!$('recent').hidden); };
$('foldConv').onclick=()=>{ $('convList').hidden=!$('convList').hidden;$('foldConv').setAttribute('aria-expanded',!$('convList').hidden); };
const draftKey=(p=state?.path,c=state?.conversation)=>(p||'')+'::'+(c||'');
// The original conversation has an empty id until the user creates another one.
function activateChat(next,removedKey=null){
  const previous=draftKey();
  if(removedKey!==null){
    drafts.delete(removedKey);approved.delete(removedKey);
  }
  if(previous!==removedKey){
    if(prompt.value)drafts.set(previous,prompt.value);else drafts.delete(previous);
  }
  hideSlash();clearHandoff();state=next;
  if(previous!==draftKey()||previous===removedKey)prompt.value=drafts.get(draftKey())||'';
  drawProject();if(!flowActive)prompt.focus();
}
function renderConversations(){
  const list=$('convList'), group=$('convGroup');list.replaceChildren();
  const rows=[...(state.conversations||[])], original=draftKey(state.path,'');
  if(!rows.some(item=>!item.id)&&(drafts.get(original)?.trim())){
    rows.push({id:'',title:'Hội thoại mặc định'});
  }
  const currentTitle=rows.find(item=>(item.id||'')===(state.conversation||''))?.title;
  $('threadTitle').textContent=currentTitle||'';$('threadTitle').hidden=!currentTitle;
  group.hidden=!rows.length;list.hidden=!rows.length||$('foldConv').getAttribute('aria-expanded')==='false';
  if(!rows.length)return;
  for(const item of rows){
    const wrap=create('div','conv-row');
    const b=btn('',()=>selectConversation(item.id),'navbtn conv-item','chat');
    const key=draftKey(state.path,item.id), current=key===draftKey();
    const unsaved=!current&&(drafts.get(key)?.trim());
    b.dataset.lock='';b.title=item.title+(item.count?' · '+item.count+' tin':'');
    const label=create('span','ellipsis',item.title||'Hội thoại mới');
    const meta=[unsaved?'Bản nháp':'',item.count?item.count+' tin':!unsaved?'Trống':'',item.time];
    label.append(create('small','ellipsis',meta.filter(Boolean).join(' · ')));
    b.append(label);b.setAttribute('aria-current',String(current));
    const del=btn('',e=>{e.stopPropagation();deleteConversation(item.id,item.title);},'conv-del','x');
    del.dataset.lock='';help(del,'Xóa hội thoại “'+item.title+'”');
    del.disabled=b.disabled=isBusy();
    wrap.append(b,del);list.append(wrap);
  }
}
async function refreshConversations(){
  if(!state||exiting)return;
  const owner=state;
  try{
    const rows=await call('conversations');if(state!==owner)return;
    state.conversations=rows;renderConversations();
  }catch(e){if(state===owner)warn(e);}
}
async function newConversation(){
  if(isBusy()||modal.open||confirm.open)return;
  drawer(false);hideMenu();hideSlash();
  writing=true;controls();
  try{
    const next=await call('new_conversation');
    $('foldConv').setAttribute('aria-expanded','true');$('convList').scrollTop=0;
    showConversation();activateChat(next);
    notify('Đã tạo hội thoại mới.');
  }catch(e){warn(e);}finally{writing=false;controls();}
}
async function selectConversation(id){
  if(isBusy()||modal.open||confirm.open)return;
  drawer(false);hideMenu();hideSlash();
  if((id||'')===(state.conversation||'')){showConversation();prompt.focus();return;}
  writing=true;controls();
  try{
    const next=await call('select_conversation',{id:id||''});
    showConversation();activateChat(next);
  }catch(e){warn(e);}finally{writing=false;controls();}
}
async function deleteConversation(id,title){
  if(isBusy()||modal.open||confirm.open)return;
  const key=draftKey(state.path,id);
  if(!await ask('Xóa hội thoại?','Toàn bộ tin nhắn và bản nháp trong “'+(title||'Hội thoại mới')+'” sẽ bị xóa. Thao tác này không thể hoàn tác.','Xóa'))return;
  writing=true;controls();
  try{
    const next=await call('delete_conversation',{id:id||''});
    activateChat(next,key);
    notify('Đã xóa hội thoại.');
  }catch(e){warn(e);}finally{writing=false;controls();}
}
$('newChat').onclick=newConversation;
function recent(){
  const list=$('recent');list.replaceChildren();
  if(!state.projects.length){list.append(create('div','blank','Các thư mục bạn mở sẽ xuất hiện ở đây.'));return;}
  const seen=new Map();for(const path of state.projects){const n=baseName(path);seen.set(n,(seen.get(n)||0)+1);}
  for(const path of state.projects){
    const item=btn('',()=>openProject(path),'navbtn project-item','folder');
    item.dataset.lock='';item.title=path;
    const name=baseName(path), label=create('span','ellipsis',name);
    if(seen.get(name)>1)label.append(create('small','ellipsis',path.slice(0,-name.length)));
    item.append(label);item.setAttribute('aria-current',String(path===state.path));list.append(item);
  }
}
function projectMenu(anchor){
  const items=[{text:'Mở thư mục…',icon:'folder-plus',run:()=>openProject()}];
  if(state.path)items.push({text:'Quay về Chat trực tiếp',icon:'chat',run:()=>openProject('')});
  if(state.projects.length)items.push(null,'Dự án gần đây',...state.projects.map(path=>({text:baseName(path),title:path,sub:path,icon:'folder',checked:path===state.path,run:()=>openProject(path)})));
  pop(anchor,items);
}
$('directChat').onclick=()=>openProject('');
$('addProject').onclick=()=>openProject();
async function openProject(path){
  if(isBusy()||modal.open||confirm.open)return;
  drawer(false);hideMenu();hideSlash();
  if(path===state.path){if(path)showPlan();else prompt.focus();return;}
  writing=true;controls();
  try{
    const next=path===''?await call('direct'):path?await call('open',{path}):await call('pick');if(!next)return;
    activateChat(next);
    if(next.path&&!flowActive)showPlan();
  }catch(e){warn(e);}finally{writing=false;controls();}
}
function drawProject(){
  const {path}=state;
  $('directTitle').hidden=!!path;
  $('folderTitle').hidden=!path;
  $('crumb').textContent=path?baseName(path):'';
  $('folderTitle').title=path||'';
  $('projectPlan').hidden=$('notes').hidden=$('handoff').hidden=!path;
  if(planPath!==path)mountProject(path);
  $('notes').classList.toggle('active',!!path&&!!state.notes);
  help($('export'),path?'Xuất hội thoại Markdown (Ctrl+E)':'Xuất Chat trực tiếp ra Markdown (Ctrl+E)');
  renderConversations();recent();preferences();meters();history(state.messages,true);resizeEntry();
}
function contextUsage(){
  const rows=state?.messages||[];
  let start=0;
  for(let i=rows.length-1;i>=0;i--){
    if(rows[i].role==='system'&&rows[i].text.startsWith('[BẢN NÉN NGỮ CẢNH]\n')){start=i;break;}
  }
  const active=rows.slice(start);
  const chars=active.reduce((sum,r)=>sum+(r.text?.length||0),0);
  return {chars,percent:Math.min(100,Math.round(chars*100/60000)),count:active.length};
}
function updateContextBadge(){
  const u=contextUsage();
  const btnEl=$('compactBtn');
  btnEl.hidden=!(u.count>=4&&u.percent>=40);
  btnEl.textContent='Nén · '+u.percent+'%';
  btnEl.classList.toggle('high',u.percent>=75);
}
function history(rows,bottom=false){
  state.messages=rows;
  $('main').classList.toggle('empty',!rows.length);
  const hint=state.path?'@ nhắc tệp hoặc skill':'@ nhắc skill';
  prompt.placeholder=(rows.length?'Nhập yêu cầu tiếp theo…':'Hỏi Relay…')+'   '+hint+'   / lệnh nhanh';
  transcript.render(rows,bottom);updateContextBadge();controls();
}
function controls(){
  const busy=isBusy();
  document.querySelectorAll('[data-lock]').forEach(b=>b.disabled=busy);
  $('notes').disabled=$('handoff').disabled=busy||!state.path;
  $('directChat').setAttribute('aria-current',!state.path&&!flowActive?'page':'false');
  $('flow').querySelectorAll('[data-idle]').forEach(b=>b.disabled=busy);
  $('export').disabled=writing||sending||!state.messages.length;
  $('send').innerHTML=icon(state.busy?'stop':'arrow-up',18);
  help($('send'),state.busy?'Dừng tác vụ':'Gửi yêu cầu (Enter)');
  transcript.setBusy(busy);updateEntry();
  renderInspector();
}
function updateEntry(){
  const len=[...prompt.value].length;
  $('quickStart').hidden=!!len||!!state.messages.length||state.busy;
  $('counter').hidden=len<18000;$('counter').textContent=len.toLocaleString('vi-VN')+' / 20.000';$('counter').classList.toggle('over',len>20000);
  $('send').disabled=state.busy?stopping:writing||sending||!prompt.value.trim()||len>20000;
}
function resizeEntry(){prompt.style.height='auto';prompt.style.height=prompt.scrollHeight+'px';}
prompt.oninput=()=>{resizeEntry();updateEntry();updateSlashMenu();};
let previousWidth=0;
new ResizeObserver(([entry])=>{
  if(entry.contentRect.width===previousWidth)return;
  previousWidth=entry.contentRect.width;requestAnimationFrame(resizeEntry);
}).observe($('composer'));
$('skip').onclick=()=>flowActive?focusPlan():prompt.focus();
function paidRoute(){return state.settings.fallback&&spark?.enabled&&spark.hasKey;}
const codexApiActive=()=>state?.codexAuth?.mode==='api_key';
const codexBillingNote=()=>codexApiActive()?' Khi Codex chạy, Relay gửi yêu cầu đến '+state.codexAuth.baseUrl+'. Nhà cung cấp có thể tính phí.':'';
const roomMembers=()=>state?.room?.members?.length?state.room.members:roomAll;
const isRoomMode=()=>state?.settings?.first==='room';
const roomSummary=()=>roomMembers().map(k=>names[k]).join(' · ');
function activeAccount(key){
  const list=state?.accounts?.accounts?.[key]||[];
  const id=state?.accounts?.active?.[key]||'default';
  return list.find(a=>a.id===id)||list[0]||null;
}
function clearHandoff(){pendingHandoff=null;const bar=$('handoffBar');if(bar){bar.hidden=true;bar.replaceChildren();}}
function renderHandoffBar(){
  const bar=$('handoffBar');if(!bar)return;
  if(!pendingHandoff||pendingHandoff.path!==state.path||pendingHandoff.conversation!==(state.conversation||'')||state.busy){
    bar.hidden=true;bar.replaceChildren();return;
  }
  const {from,targets}=pendingHandoff;
  const labels=targets.map(t=>t.name).join(', ');
  const firstNote=targets[0]?.note||'';
  const text=create('div','handoff-text');
  text.append(create('strong','',from),' muốn chuyển tiếp cho ',create('strong','',labels),firstNote?' · '+firstNote:'');
  const btns=create('div','handoff-actions');
  btns.append(
    btn('Bỏ qua',clearHandoff,'secondary'),
    btn('Chạy '+labels,async()=>{
      if(isBusy()||!pendingHandoff)return;
      const runTargets=pendingHandoff.targets;
      clearHandoff();sending=true;controls();
      try{
        const rows=await call('room_continue',{targets:runTargets,path:state.path,conversation:state.conversation||''});
        stopping=false;state.busy=true;history(rows,true);
      }catch(e){warn(e);}finally{sending=false;controls();prompt.focus();}
    },'primary','route')
  );
  bar.replaceChildren(text,btns);bar.hidden=false;
}
function route(){
  const {first,fallback}=state.settings;
  if(first==='room')return roomMembers();
  const lead=first==='auto'?'gemini':first;
  return [lead,...(fallback?providers.filter(k=>k!==lead):[]),...(paidRoute()?['spark']:[])];
}
function policyName(){
  if(state.settings.fallback&&state.leadWorker)return 'Turbo';
  if(state.settings.fallback)return 'Cân bằng';
  return 'Thủ công';
}
function preferences(){
  const {first,fallback,gemini}=state.settings;
  const geminiName=state.leadWorker?'Neon High / Medium':geminiLabel(gemini);
  const modelText=first==='room'?'Phòng chat · '+roomMembers().length+' AI':first==='auto'?'Tự động · '+geminiName:first==='gemini'?'Gemini · '+geminiName:names[first];
  $('model').replaceChildren(svg(first==='room'?'users':first==='auto'?'route':first),create('span','ellipsis',modelText),svg('chevron-down',14));
  const modeLabel=policyName();
  $('policyBtn').replaceChildren(svg('shield',14),create('span','',modeLabel),svg('chevron-down',13));
  $('policyBtn').classList.toggle('turbo',modeLabel==='Turbo');
  $('ctxCheckout').classList.toggle('readonly',!!state.readOnly);
  $('ctxFolder').replaceChildren(svg('folder',14),create('span','ellipsis',state.path?baseName(state.path):'Gắn thư mục'),svg('chevron-down',12));
  $('ctxCheckout').hidden=!state.path;
  if(state.path){
    const execLabel=state.execMode==='worktree'?'Git Worktree':state.execMode==='readonly'?'Cục bộ · Chỉ đọc':'Cục bộ · Sửa tệp';
    $('ctxCheckout').replaceChildren(svg('laptop',14),create('span','ellipsis',execLabel),svg('chevron-down',12));
  }
  updateContextBadge();
  if(first==='room'){
    $('disclosure').textContent='Phòng chat nhóm ('+roomSummary()+'): nhắn chung để cả phòng lần lượt trả lời, hoặc gõ @gemini @claude @codex @muse để gọi đích danh và điều hướng.';
    return;
  }
  if(!state.path){
    const routing=first==='muse'
      ?(fallback?(paidRoute()?'Bắt đầu với Muse Web (muse.ai); khi hết hạn mức có thể chuyển sang model khác, kể cả Muse Spark có phí.':'Bắt đầu với Muse Web (muse.ai); khi hết hạn mức có thể chuyển sang model khác.'):'Gửi qua cửa sổ Muse Web (muse.ai) tích hợp và tự lược bỏ thông tin nhạy cảm.')
      :paidRoute()?'Khi hết hạn mức, Relay có thể chuyển hội thoại sang model khác, kể cả Muse Spark có phí.':fallback?'Khi hết hạn mức, Relay có thể chuyển nội dung chat sang model khác.':'Chỉ '+names[route()[0]]+' nhận yêu cầu và lịch sử Chat trực tiếp.';
    $('disclosure').textContent='Chỉ trả lời bằng văn bản. '+routing;
    return;
  }
  if(first==='muse'){
    $('disclosure').textContent=fallback
      ?'Bắt đầu với Muse Web (chỉ văn bản qua muse.ai); nếu chuyển sang CLI, model '+(state.readOnly?'chỉ đọc tệp dự án.':'có thể sửa tệp dự án.')+(paidRoute()?' Muse Spark API có tính phí.':'')
      :'Muse Web chỉ trả lời bằng văn bản qua muse.ai, không sửa trực tiếp tệp dự án.';
    return;
  }
  if(state.readOnly){
    $('disclosure').textContent='AI chỉ được đọc tệp để phân tích dự án.'+(fallback?' Khi hết hạn mức, Relay có thể chuyển ngữ cảnh sang model khác.' : '')+(paidRoute()?' Muse Spark API có tính phí.':'');
    return;
  }
  $('disclosure').textContent=paidRoute()?'AI có thể sửa tệp. Nếu cả ba CLI hết hạn mức, Muse Spark trả lời bằng văn bản và tính phí qua API.':fallback?'Khi hết hạn mức, Relay có thể chuyển ngữ cảnh sang model khác. AI có thể sửa tệp dự án.':'Chỉ '+names[route()[0]]+' nhận ngữ cảnh và có thể sửa tệp dự án.';
}
async function configure(payload){
  if(isBusy())return;writing=true;controls();
  try{state.settings=await call('configure',payload);if(!state.settings.fallback)approved.clear();preferences();}
  catch(e){warn(e);}finally{writing=false;controls();}
}
async function pickGeminiModel(id){
  if(isBusy()||id===state.settings.gemini)return;
  await configure({gemini:id});
  if(state.settings.gemini===id)notify('Đã chuyển Gemini sang '+geminiLabel(id)+'.');
}
async function cycleGeminiModel(){
  if(isBusy())return;
  const all=geminiList();
  const pool=geminiCycleOrder.filter(id=>all.includes(id));
  const list=pool.length?pool:all;
  const next=list[(list.indexOf(state.settings.gemini)+1)%list.length];
  if(next)await pickGeminiModel(next);
}
function geminiMenu(anchor){
  const cur=state.settings.gemini, all=geminiList();
  const groups=[
    ['Gemini Neon', id=>id.includes('neon')&&!id.includes('orchestrator')],
    ['Gemini Carbon', id=>id.includes('carbon')],
    ['Gemini Helium', id=>id.includes('helium')],
    ['Gemini Hydrogen', id=>id.includes('hydrogen')],
    ['Orchestrator', id=>id.includes('orchestrator')],
  ];
  const used=new Set();
  const items=[{text:'Xoay sang model kế tiếp',sub:'Phím tắt Ctrl + Shift + G',icon:'refresh',run:cycleGeminiModel}];
  for(const [title,match] of groups){
    const rows=all.filter(id=>!used.has(id)&&match(id));
    if(!rows.length)continue;
    items.push(null,title);
    for(const id of rows){
      used.add(id);
      items.push({text:geminiLabel(id),sub:id,icon:'gemini',checked:cur===id,run:()=>pickGeminiModel(id)});
    }
  }
  const extra=all.filter(id=>!used.has(id));
  if(extra.length){
    items.push(null,'Gemini khác');
    for(const id of extra)items.push({text:geminiLabel(id),sub:id,icon:'gemini',checked:cur===id,run:()=>pickGeminiModel(id)});
  }
  pop(anchor,items);
}
function modelsMenu(anchor){
  const cfg=state.settings;
  pop(anchor,['Model ưu tiên',...['auto','room',...providers,'muse'].map(k=>({text:names[k],sub:k==='room'?roomSummary():k==='auto'?'Bắt đầu với Gemini ('+geminiLabel(cfg.gemini)+')':k==='gemini'?geminiLabel(cfg.gemini)+' · '+cfg.gemini:k==='muse'?'muse.ai · Đăng nhập tích hợp':cfg[k]||'Mặc định của CLI',icon:k==='room'?'users':k==='auto'?'route':k,checked:cfg.first===k,run:()=>configure({first:k})})),null,{text:'Xoay chuyển model Gemini…',sub:'Đang dùng: '+geminiLabel(cfg.gemini)+' · Ctrl+Shift+G',icon:'gemini',run:()=>setTimeout(()=>geminiMenu(anchor),0)},{text:'Muse Spark API',icon:'spark',sub:paidRoute()?'Dự phòng có phí · Đang bật':'Dự phòng có phí · Đang tắt',run:sparkDialog}]);
}
async function updateRoom(payload){
  if(isBusy())return;writing=true;controls();
  try{state.room=await call('room_config',payload);preferences();}
  catch(e){warn(e);}finally{writing=false;controls();}
}
function toggleRoomMember(key){
  const cur=roomMembers();
  const next=cur.includes(key)?cur.filter(k=>k!==key):roomAll.filter(k=>cur.includes(k)||k===key);
  if(!next.length){notify('Phòng chat cần ít nhất 1 model đang bật.',true);return;}
  void updateRoom({members:next});
}
function toggleRoomAutoHandoff(){
  void updateRoom({autoHandoff:!state.room?.autoHandoff});
}
$('model').onclick=()=>modelsMenu($('model'));
async function setExecMode(mode){
  if(isBusy())return;
  if(!state.path&&mode!=='local'){notify('Hãy mở thư mục dự án trước để chọn chế độ này.');return;}
  writing=true;controls();
  try{
    const res=await call('exec_mode',{mode});
    state.execMode=res.execMode;state.readOnly=res.readOnly;
    if(flowActive)renderFlow(!!board&&!!$('planGoal'));
    preferences();
    notify(mode==='worktree'?'Đã chuyển sang Git Worktree cách ly cho hội thoại này.':mode==='readonly'?'Đã bật chế độ Chỉ đọc cho dự án này.':'Đã chuyển sang chế độ Cục bộ · Sửa tệp.');
  }catch(e){warn(e);}finally{writing=false;controls();}
}
async function applyPolicy(preset){
  if(isBusy())return;
  writing=true;controls();
  try{
    if(preset==='turbo'){
      state.settings=await call('configure',{fallback:true});
      state.leadWorker=await call('lead_worker',{enabled:true});
      notify('Đã bật Turbo: Tự chuyển + Lead/Worker (Neon High/Medium) + Skill tự động.');
    }else if(preset==='balanced'){
      state.settings=await call('configure',{fallback:true});
      state.leadWorker=await call('lead_worker',{enabled:false});
      notify('Đã chọn Cân bằng: Tự chuyển + Skill tự động.');
    }else if(preset==='manual'){
      state.settings=await call('configure',{fallback:false});
      approved.clear();
      state.leadWorker=await call('lead_worker',{enabled:false});
      notify('Đã chọn Thủ công: chỉ dùng 1 model ưu tiên.');
    }else if(preset==='readonly'){
      if(!state.path){notify('Hãy mở thư mục dự án để bật chế độ Chỉ đọc.');return;}
      const r=await call('exec_mode',{mode:'readonly'});state.execMode=r.execMode;state.readOnly=r.readOnly;
      notify('Đã bật Chỉ đọc: AI chỉ phân tích, không sửa tệp.');
    }
    preferences();
  }catch(e){warn(e);}finally{writing=false;controls();}
}
async function toggleLeadWorker(){
  if(isBusy())return;
  writing=true;controls();
  try{
    state.leadWorker=await call('lead_worker',{enabled:!state.leadWorker});
    preferences();
    notify(state.leadWorker?'Đã bật Lead/Worker: Neon High cho lượt đầu/lượt sâu, Neon Medium cho lượt thường.':'Đã tắt Lead/Worker.');
  }catch(e){warn(e);}finally{writing=false;controls();}
}
$('ctxFolder').onclick=()=>projectMenu($('ctxFolder'));
async function manageChatWorktree(){
  if(isBusy()||!state.path)return;
  const ref={path:state.path,conversation:state.conversation||''};
  writing=true;controls();
  try{
    const wt=await call('chat_worktree',ref);
    if(!wt){notify('Chưa có Worktree cho hội thoại này. Chọn Git Worktree cách ly rồi gửi yêu cầu để tạo.');return;}
    dialog('Worktree của hội thoại',600);
    content.append(create('strong','provider',wt.branch),create('p','helper',wt.path),
      create('pre','scroll',wt.files||'Không có thay đổi chưa commit.'),
      create('p','helper','Khi áp bản vá, Relay tính cả các commit riêng và kiểm tra xung đột với dự án.'));
    const change=async remove=>{
      if(!await ask(remove?'Gỡ Worktree của hội thoại?':'Áp bản vá vào dự án?',
        remove?'Xóa thư mục và nhánh '+wt.branch+' sẽ bỏ các thay đổi chưa áp. Hãy lưu việc đang dở trước khi tiếp tục.':
        'Áp thay đổi từ '+wt.branch+' về '+ref.path+' sau khi kiểm tra xung đột.',remove?'Gỡ Worktree':'Áp bản vá'))return;
      writing=true;controls();
      try{
        await call(remove?'chat_remove':'chat_apply',{...ref,branch:wt.branch,approved:true});
        modal.close();notify(remove?'Đã gỡ Worktree.':'Đã áp bản vá vào dự án.');
      }catch(e){warn(e);}finally{writing=false;controls();}
    };
    if(state.readOnly){content.append(create('p','helper','Chế độ Chỉ đọc đang bật.'));}
    else{
      const row=create('div','flow-actions');
      row.append(btn('Gỡ Worktree',()=>change(true),'secondary','x'),btn('Áp bản vá',()=>change(false),'primary','check'));
      content.append(row);
    }
  }catch(e){warn(e);}finally{writing=false;controls();}
}
$('ctxCheckout').onclick=()=>execOptions($('ctxCheckout'));
function execOptions(anchor){pop(anchor,[
  'Chế độ thực thi cục bộ',
  {text:'Cục bộ · Sửa tệp',sub:'Đọc và sửa trực tiếp trong thư mục dự án',icon:'laptop',checked:state.execMode==='local',run:()=>setExecMode('local')},
  {text:'Cục bộ · Chỉ đọc',sub:'Chỉ đọc phân tích, không sửa tệp dự án',icon:'shield',checked:state.execMode==='readonly',run:()=>setExecMode('readonly')},
  {text:'Git Worktree cách ly',sub:state.hasGit?'Chạy trên nhánh Worktree riêng cho hội thoại này':'Cần mở gốc kho Git có commit',icon:'route',checked:state.execMode==='worktree',disabled:!state.hasGit,run:()=>setExecMode('worktree')},
  ...(!flowActive&&state.hasGit?[{text:'Quản lý Worktree của hội thoại',sub:'Xem thay đổi, áp bản vá hoặc gỡ nhánh',icon:'folder',run:manageChatWorktree}]:[]),
]);}
$('policyBtn').onclick=()=>pop($('policyBtn'),[
  'Hồ sơ điều phối',
  {text:'Turbo',sub:'Tự chuyển + Lead/Worker + Skill tự động',icon:'shield',checked:policyName()==='Turbo',run:()=>applyPolicy('turbo')},
  {text:'Cân bằng',sub:'Tự chuyển khi hết hạn mức + Skill tự động',icon:'route',checked:policyName()==='Cân bằng',run:()=>applyPolicy('balanced')},
  {text:'Thủ công',sub:'Chỉ chạy 1 model ưu tiên',icon:'settings',checked:policyName()==='Thủ công',run:()=>applyPolicy('manual')},
  ...(state.path?[{text:'Chỉ đọc',sub:'Khóa sửa tệp dự án, chỉ phân tích',icon:'info',checked:state.readOnly,run:()=>applyPolicy('readonly')}]:[]),
  null,
  'Tùy chọn chi tiết',
  {text:'Tự chuyển khi hết hạn mức',icon:'route',checked:!!state.settings.fallback,run:()=>configure({fallback:!state.settings.fallback})},
  {text:'Lead/Worker (Neon High/Medium)',icon:'gemini',checked:!!state.leadWorker,run:toggleLeadWorker},
]);
async function compactChat(){
  if(isBusy())return;
  writing=true;controls();
  try{
    const rows=await call('compact');
    history(rows,true);
    notify('Đã nén ngữ cảnh. Các lượt tới sẽ bắt đầu từ bản tóm tắt mới.');
  }catch(e){warn(e);}finally{writing=false;controls();}
}
$('compactBtn').onclick=compactChat;
$('more').onclick=()=>pop($('more'),[
  {text:'Tìm kiếm (Ctrl+K)',icon:'search',run:search},
  {text:'Nén ngữ cảnh (/compact)',icon:'refresh',disabled:isBusy()||contextUsage().count<4,run:compactChat},
  {text:'Xuất hội thoại (Ctrl+E)',icon:'export',disabled:!state.messages.length,run:exportChat},
]);
const slashMenu=$('slashMenu');
let slashItems=[], slashIdx=0, slashRange=null, mentionTimer=null, mentionReq=0;
function hideSlash(){
  clearTimeout(mentionTimer);mentionReq++;
  slashMenu.hidden=true;slashItems=[];slashRange=null;slashIdx=0;
  prompt.removeAttribute('aria-activedescendant');
}
document.addEventListener('pointerdown',e=>{if(!slashMenu.contains(e.target))hideSlash();});
window.addEventListener('resize',hideSlash);
function chatSkills(){
  if(!state.path){notify('Hãy mở dự án để chọn skill thủ công.');return;}
  const owner=state;
  call('skills',{query:''}).then(list=>{
    if(state!==owner||isBusy()||modal.open||confirm.open)return;
    dialog('Thêm skill vào yêu cầu',540);
    const choices=list.filter(item=>item.id!=='global:rules');
    content.append(create('p','',choices.length?'Chọn một skill để chèn hướng dẫn vào bản nháp. Hãy kiểm tra nội dung trước khi gửi.':'Chưa có skill nào để chọn.'));
    for(const item of choices){
      const option=btn('',async()=>{
        if(writing)return;
        writing=true;
        try{
          const instructions=await call('skill_text',{skills:[item.id]});
          const text=[prompt.value,instructions].filter(Boolean).join('\n\n');
          if([...text].length>20000)throw new Error('Thêm skill này sẽ vượt 20.000 ký tự. Hãy chọn skill ngắn hơn.');
          prompt.value=text;modal.close();resizeEntry();prompt.focus();
        }catch(e){warn(e);}finally{writing=false;controls();}
      },'poprow','workflow');
      option.append(create('span','ellipsis',item.name));option.title=item.description||item.id;content.append(option);
    }
  }).catch(warn);
}
const SLASH_CMDS=[
  {cmd:'/room',sub:'Bật/tắt chế độ Phòng chat nhóm đa AI',icon:'users',run:()=>configure({first:isRoomMode()?'auto':'room'})},
  {cmd:'/new',sub:'Tạo hội thoại mới trống',icon:'plus',run:()=>newConversation()},
  {cmd:'/compact',sub:'Nén ngữ cảnh hội thoại hiện tại',icon:'refresh',run:()=>compactChat()},
  {cmd:'/lead',sub:'Gửi lượt này bằng Gemini Neon High (chuyên sâu)',icon:'gemini',insert:'/lead '},
  {cmd:'/readonly',sub:'Bật/tắt chế độ Chỉ đọc cho dự án',icon:'shield',run:()=>setExecMode(state.readOnly?'local':'readonly')},
  {cmd:'/worktree',sub:'Chuyển sang Git Worktree cách ly',icon:'route',run:()=>setExecMode('worktree')},
  {cmd:'/skills',sub:'Thêm skill vào yêu cầu trong dự án',icon:'workflow',run:chatSkills},
  {cmd:'/orchestrator',sub:'Mở Orchestrator (Ctrl+J)',icon:'workflow',run:()=>state.path?showPlan():notify('Hãy mở thư mục dự án trước để dùng Orchestrator.')},
];
function selectSlash(index,scroll=false){
  slashIdx=index;
  for(const [i,row] of [...slashMenu.children].entries()){
    row.classList.toggle('active',i===index);row.setAttribute('aria-selected',String(i===index));
  }
  const active=slashMenu.children[index];prompt.setAttribute('aria-activedescendant',active.id);
  if(scroll)active.scrollIntoView({block:'nearest'});
}
function paintSlash(){
  if(!slashItems.length){hideSlash();return;}
  slashMenu.replaceChildren();
  slashItems.forEach((item,i)=>{
    const row=btn('',()=>pickSlash(i),'poprow'+(i===slashIdx?' active':''),item.icon);
    const line=create('span','ellipsis',item.label);
    if(item.sub)line.append(create('small','ellipsis',item.sub));
    row.append(line);
    row.id='slash-option-'+i;row.setAttribute('role','option');row.tabIndex=-1;
    row.onpointermove=()=>{if(slashIdx!==i)selectSlash(i);};
    slashMenu.append(row);
  });
  const r=prompt.getBoundingClientRect(),above=r.top>innerHeight-r.bottom;
  slashMenu.style.left=(r.left-6)+'px';slashMenu.style.width=(r.width+12)+'px';
  slashMenu.style.maxHeight=Math.max(48,Math.min(280,(above?r.top:innerHeight-r.bottom)-16))+'px';
  slashMenu.style.bottom=above?(innerHeight-r.top+6)+'px':'auto';
  slashMenu.style.top=above?'auto':(r.bottom+6)+'px';
  slashMenu.hidden=false;slashMenu.scrollTop=0;selectSlash(0);
}
function pickSlash(index){
  const item=slashItems[index];if(!item)return;
  const range=slashRange;hideSlash();
  if(!range||isBusy()||modal.open||confirm.open)return;
  if(item.run){
    if(range&&range.kind==='slash'){prompt.value='';drafts.delete(draftKey());resizeEntry();updateEntry();}
    item.run();return;
  }
  const before=prompt.value.slice(0,range.start), after=prompt.value.slice(range.end);
  const insert=item.insert||'';
  prompt.value=before+insert+after;
  const pos=(before+insert).length;
  prompt.focus();prompt.setSelectionRange(pos,pos);resizeEntry();updateEntry();
}
function updateSlashMenu(){
  hideSlash();
  if(!state||isBusy()||modal.open||confirm.open||prompt.selectionStart!==prompt.selectionEnd)return;
  const pos=prompt.selectionStart??prompt.value.length;
  const before=prompt.value.slice(0,pos);
  const sMatch=before.match(/^\/([a-z0-9-]*)$/i);
  if(sMatch&&pos===prompt.value.length){
    const q=sMatch[1].toLowerCase();
    slashRange={kind:'slash',start:0,end:pos};
    slashItems=SLASH_CMDS.filter(c=>c.cmd.slice(1).includes(q)).map(c=>({label:c.cmd,sub:c.sub,icon:c.icon,run:c.run,insert:c.insert}));
    slashIdx=0;paintSlash();return;
  }
  const mMatch=before.match(/(?:^|\s)@([^\s@]{0,40})$/);
  if(mMatch){
    const q=mMatch[1];
    const start=pos-q.length-1;
    slashRange={kind:'mention',start,end:pos};
    clearTimeout(mentionTimer);
    const ql=q.toLowerCase();
    const aiRows=[
      {label:'@all · Cả phòng chat',sub:roomSummary(),icon:'users',insert:'@all ',keys:['all','everyone','room','team','phong']},
      {label:'@gemini · Gemini',sub:'Gọi đích danh Gemini',icon:'gemini',insert:'@gemini ',keys:['gemini','neon']},
      {label:'@claude · Claude',sub:'Gọi đích danh Claude',icon:'claude',insert:'@claude ',keys:['claude','sonnet']},
      {label:'@codex · Codex / GPT',sub:'Gọi đích danh Codex',icon:'codex',insert:'@codex ',keys:['codex','gpt']},
      {label:'@muse · Muse Web',sub:'Gọi đích danh Muse Web (muse.ai)',icon:'muse',insert:'@muse ',keys:['muse','museweb']},
    ].filter(item=>!ql||item.keys.some(k=>k.startsWith(ql))||item.label.toLowerCase().includes(ql));
    if(aiRows.length){slashItems=aiRows;slashIdx=0;paintSlash();}
    const reqId=++mentionReq;
    mentionTimer=setTimeout(async()=>{
      try{
        const rows=await call('mentions',{query:q});
        if(reqId!==mentionReq||!slashRange||slashRange.kind!=='mention')return;
        const extra=rows.map(r=>({
          label:(r.kind==='skill'?'Skill · ':'')+r.label,
          sub:r.sub||r.value,
          icon:r.kind==='skill'?'workflow':r.kind==='dir'?'folder':'notes',
          insert:(r.kind==='skill'?r.value:'@'+r.value)+' ',
        }));
        slashItems=[...aiRows,...extra];
        slashIdx=0;paintSlash();
      }catch{if(reqId===mentionReq&&!aiRows.length)hideSlash();}
    },120);
    return;
  }
  hideSlash();
}
function detectUserMentions(text){
  const re=/(?:^|[^\p{L}\p{N}_.@-])@([\p{L}\p{N}_]+)(?![\p{L}\p{N}_.-])/gu;
  const map={gemini:'gemini',neon:'gemini',claude:'claude',sonnet:'claude',codex:'codex',gpt:'codex',muse:'muse',museweb:'muse'};
  let all=false;const list=[];
  for(const m of (text||'').matchAll(re)){
    const tok=m[1].toLowerCase();
    if(['all','everyone','room','team','phong','phòng'].includes(tok))all=true;
    else if(map[tok]&&!list.includes(map[tok]))list.push(map[tok]);
  }
  return {all,list};
}
async function submit(retry=false){
  if(isBusy()||modal.open||confirm.open||exiting)return;
  hideSlash();clearHandoff();
  const owner=state,key=draftKey(),text=prompt.value;
  if(!retry&&!text.trim())return;
  if(!retry&&[...text].length>20000){notify('Mỗi yêu cầu tối đa 20.000 ký tự.',true);return;}
  if(!retry){
    const cmd=text.trim().toLowerCase();
    const directAction=SLASH_CMDS.find(item=>item.cmd===cmd)?.run;
    if(directAction){prompt.value='';drafts.delete(key);resizeEntry();updateEntry();await directAction();if(!modal.open&&!flowActive)prompt.focus();return;}
  }
  if(retry){
    const last=state.messages.at(-1);if(!last)return;
    const intro=(last.provider==='Muse'||last.provider==='Muse Web')?'Yêu cầu gần nhất đã được trả lời trên Muse. Relay sẽ gửi lại cho '+names[route()[0]]+'. ':last.role==='assistant'?'AI đã trả lời yêu cầu gần nhất. ':'';
    const detail=state.path?'Gửi lại có thể khiến AI lặp lại thao tác đã thực hiện.':'Relay sẽ gửi lại yêu cầu gần nhất của Chat trực tiếp. Lượt này có thể dùng thêm hạn mức.';
    if(!await ask('Thử lại yêu cầu?',intro+detail,'Gửi lại'))return;
  }
  const activeText=retry?(state.messages.findLast(m=>m.role==='user')?.text||''):text;
  const parsed=detectUserMentions(activeText);
  const members=roomMembers();
  const isRoomTurn=parsed.all||parsed.list.length>0||isRoomMode();
  const roomTargets=parsed.all?members:parsed.list.length?parsed.list:members;
  const needsApproval=isRoomTurn
    ?(roomTargets.length>1||(parsed.list.length>0&&state.room?.autoHandoff&&members.length>1))
    :state.settings.fallback;
  if(needsApproval&&!approved.has(key)){
    if(isRoomTurn){
      const namesList=(parsed.list.length&&!state.room?.autoHandoff?parsed.list:members).map(k=>names[k]).join(', ');
      const handoffNote=state.room?.autoHandoff?' Khi một model được gọi đích danh, nó có thể tự điều hướng sang thành viên khác (tối đa 4 lượt).':'';
      const museNote=members.includes('muse')?' Tin gửi sang Muse Web (muse.ai) được tự lược bỏ thông tin nhạy cảm.':'';
      if(!await ask('Cho phép chạy Phòng chat?',
        'Các thành viên '+namesList+' sẽ chia sẻ lịch sử hội thoại để trả lời lần lượt như nhóm chat thật.'+handoffNote+museNote+(members.includes('codex')?codexBillingNote():'')+'\n\nLựa chọn áp dụng cho hội thoại này đến khi thoát Relay.',
        members.includes('codex')&&codexApiActive()?'Cho phép tính phí':'Cho phép','Giữ bản nháp'))return;
      approved.add(key);
    }else{
      const hasMuse=route().includes('muse');
      const listLabel=hasMuse?'Muse Web, Codex, Gemini và Claude':'Codex, Gemini và Claude';
      const museNote=hasMuse?' Nội dung gửi sang Muse Web qua Bridge (127.0.0.1:8787) được lược bỏ đường dẫn riêng và thông tin nhạy cảm.':'';
      const billing=paidRoute()?'\n\nNếu cả ba CLI hết hạn mức, Relay sẽ gửi ngữ cảnh tới Muse Spark qua Meta Model API tính phí. Ngân sách tháng trên máy này là '+usd(spark.limitCents/100)+'.':'';
      const sharing=state.path?'Khi hết hạn mức, Relay có thể chuyển yêu cầu, ghi chú, lịch sử, tiến độ và trạng thái Git giữa '+listLabel+'.':'Khi hết hạn mức, Relay có thể chuyển yêu cầu và lịch sử Chat trực tiếp giữa '+listLabel+'.';
      const access=!state.path?'':state.readOnly?' Các model chỉ được đọc tệp dự án.':' Các model CLI có thể đọc và sửa tệp dự án.';
      const skills=' Relay tự áp dụng skill khớp với yêu cầu.';
      if(!await ask('Cho phép tự chuyển model?',sharing+museNote+access+skills+codexBillingNote()+billing+'\n\nLựa chọn áp dụng cho hội thoại này đến khi thoát Relay. Để dùng một model, hãy giữ bản nháp và chọn Thủ công.',paidRoute()||codexApiActive()?'Cho phép tính phí':'Cho phép','Giữ bản nháp'))return;
      approved.add(key);
    }
  }
  if(owner!==state||isBusy()||exiting)return;
  sending=true;controls();
  try{
    const rows=await call(retry?'retry':'send',{text,path:state.path,conversation:state.conversation||'',approved:approved.has(key),confirmed:retry,paid:!!paidRoute()&&approved.has(key)});
    if(!retry&&prompt.value===text){prompt.value='';drafts.delete(key);resizeEntry();}
    stopping=false;state.busy=true;history(rows,true);
  }catch(e){warn(e);}finally{sending=false;controls();prompt.focus();}
}
async function stop(){
  if(stopping)return;stopping=true;controls();
  try{await call('stop');}catch(e){stopping=false;controls();warn(e);}
}
$('send').onclick=()=>state.busy?stop():submit();
prompt.onkeydown=e=>{
  if(e.isComposing||e.keyCode===229)return;
  if(slashRange&&(prompt.selectionStart!==slashRange.end||prompt.selectionEnd!==slashRange.end||
    ['ArrowLeft','ArrowRight','Home','End','PageUp','PageDown'].includes(e.key)))hideSlash();
  if(!slashMenu.hidden&&slashItems.length){
    if(e.key==='ArrowDown'||e.key==='ArrowUp'){
      e.preventDefault();
      selectSlash((slashIdx+(e.key==='ArrowDown'?1:-1)+slashItems.length)%slashItems.length,true);return;
    }
    if(!e.shiftKey&&(e.key==='Tab'||e.key==='Enter')){
      e.preventDefault();if(!e.repeat)pickSlash(slashIdx);return;
    }
    if(e.key==='Escape'){e.preventDefault();hideSlash();return;}
  }
  if(e.key==='Escape'||e.key==='Tab')hideSlash();
  if(e.key==='Enter'&&!e.shiftKey){e.preventDefault();if(!e.repeat)submit();}
};
function notes(){
  if(isBusy())return;
  if(!state.path){notify('Hãy mở dự án để dùng ghi chú (Ctrl+O).');return;}
  dialog('Ghi chú dự án',620);
  const text=create('textarea','field scroll');text.id='noteText';text.value=state.notes;text.spellcheck=false;
  text.placeholder='Mục tiêu, quy ước và phần việc cần tiếp tục…';text.setAttribute('aria-label','Ghi chú dự án');
  const count=create('span');count.id='noteCount';
  const update=()=>{count.textContent=[...text.value].length.toLocaleString('vi-VN')+' / 12.000';};text.oninput=update;update();
  content.append(create('p','','Relay gửi ghi chú kèm mỗi yêu cầu trong dự án này. Tránh ghi mật khẩu hoặc khóa API.'),text,count);
  actions.append(btn('Nhập tệp',async()=>{
    try{
      const file=await call('import');if(file===null)return;
      if([...(text.value.slice(0,text.selectionStart)+file+text.value.slice(text.selectionEnd))].length>12000)throw new Error('Ghi chú sau khi nhập vượt 12.000 ký tự. Hãy dán phần quan trọng nhất.');
      text.setRangeText(file,text.selectionStart,text.selectionEnd,'end');update();text.focus();
    }catch(e){warn(e);}
  },'secondary','plus'),create('span','spacer'));
  editorChanged=()=>text.value!==state.notes;
  formActions(async()=>{state.notes=await call('notes',{text:text.value});$('notes').classList.toggle('active',!!state.notes);modal.close();notify('Đã lưu ghi chú dự án.');});text.focus();
}
async function exportChat(){if(!writing&&!sending&&state.messages.length)try{if(await call('export'))notify('Đã xuất hội thoại Markdown.');}catch(e){warn(e);}}
$('notes').onclick=notes;$('export').onclick=exportChat;
function settings(){
  if(isBusy())return;
  dialog('Cài đặt model',520);const inputs={};
  content.append(create('p','','Chọn model cho từng dịch vụ. Để trống Codex để dùng cấu hình mặc định của CLI.'));
  for(const key of providers){
    const label=create('label','provider',names[key]);label.prepend(svg(key,18));label.htmlFor='input-'+key;
    const vals=key==='gemini'?geminiList():(state.models[key]||[]),select=key!=='codex'&&vals.length;
    const input=create(select?'select':'input','field');inputs[key]=input;input.id=label.htmlFor;
    if(select){for(const name of new Set([state.settings[key],...vals]))input.add(new Option(key==='gemini'?geminiLabel(name)+' · '+name:name,name));}
    else{input.type='text';input.autocomplete='off';input.spellcheck=false;input.placeholder=key==='codex'?'Mặc định của CLI':key+'-…';}
    input.value=state.settings[key];content.append(label,input);
    if(key==='codex'&&window.__TAURI__){
      label.append(' · tên model CLI');
      input.oninput=()=>{
        if(!/^sk-/i.test(input.value.trim()))return;
        input.value=state.settings[key];notify('Hãy dán key trong Kết nối Codex → API key.');
      };
    }
  }
  content.append(create('p','helper','Gemini và Claude dùng Antigravity CLI. Muse Web (chat trực tiếp và Orchestrator) dùng Muse Bridge cục bộ.'));
  if(window.__TAURI__){
    const codexButton=btn('Kết nối Codex',async()=>{
      if(editorChanged?.()&&!await ask('Bỏ thay đổi model?','Lưu cài đặt model trước nếu muốn giữ thay đổi.','Bỏ thay đổi','Quay lại'))return;
      codexAuthDialog();
    },'poprow spark-button','codex');
    codexButton.id='codexAuthOpen';
    codexButton.append(create('span','end',codexApiActive()?'API key':'ChatGPT'),svg('chevron-right',14));content.append(codexButton);
  }
  const sparkButton=btn('Muse Spark API',async()=>{
    if(editorChanged?.()&&!await ask('Bỏ thay đổi model?','Lưu cài đặt model trước nếu muốn giữ thay đổi.','Bỏ thay đổi','Quay lại'))return;
    sparkDialog();
  },'poprow spark-button','spark');
  sparkButton.append(create('span','end',spark.enabled?'Đang bật':'Đang tắt'),svg('chevron-right',14));content.append(sparkButton);
  const accBtn=btn('Quản lý đa tài khoản',async()=>{
    if(editorChanged?.()&&!await ask('Bỏ thay đổi model?','Lưu cài đặt model trước nếu muốn giữ thay đổi.','Bỏ thay đổi','Quay lại'))return;
    accountsDialog();
  },'poprow spark-button','users');
  const totalExtra=roomAll.reduce((n,k)=>n+Math.max(0,(state.accounts?.accounts?.[k]?.length||1)-1),0);
  accBtn.append(create('span','end',totalExtra?'+'+totalExtra+' acc':'Mặc định'),svg('chevron-right',14));content.append(accBtn);
  editorChanged=()=>providers.some(k=>inputs[k].value!==state.settings[k]);
  formActions(async()=>{
    const data=Object.fromEntries(providers.map(k=>[k,inputs[k].value.trim()]));
    state.settings=await call('configure',data);preferences();modal.close();notify('Đã lưu cài đặt model.');
  },'Lưu cài đặt');inputs.codex.focus();
}
$('settings').onclick=settings;
function accountsDialog(initialTab='codex'){
  if(isBusy())return;
  dialog('Quản lý tài khoản (Đa tài khoản)',580);
  let activeTab=roomAll.includes(initialTab)?initialTab:'codex';
  const kindLabels={default:'Mặc định',oauth:'ChatGPT OAuth',api_key:'API Key',claude_cli:'Claude Code OAuth',gemini_api_key:'Gemini API Key',muse_web:'Muse Web'};
  const rotateBox=create('label','option spark-enabled','Tự đổi sang tài khoản kế tiếp cùng agent khi hết hạn mức');
  const rotateInput=create('input');rotateInput.type='checkbox';rotateInput.id='accAutoRotate';rotateInput.checked=!!state.accounts?.autoRotate;
  rotateInput.onchange=async()=>{
    try{state.accounts=await call('account_auto_rotate',{enabled:rotateInput.checked});notify(rotateInput.checked?'Đã bật tự đổi tài khoản khi hết hạn mức.':'Đã tắt tự đổi tài khoản.');}
    catch(e){rotateInput.checked=!rotateInput.checked;warn(e);}
  };
  rotateBox.prepend(rotateInput);
  const tabs=create('div','acc-tabs');tabs.setAttribute('role','tablist');
  const panel=create('div');
  content.append(rotateBox,tabs,panel);
  actions.append(btn('Đóng',closeDialog,'primary'));

  function renderTabs(){
    tabs.replaceChildren();
    for(const key of roomAll){
      const list=state.accounts?.accounts?.[key]||[];
      const b=btn(names[key],()=>{activeTab=key;renderTabs();renderPanel();},'acc-tab',key);
      b.dataset.tab=key;b.setAttribute('role','tab');b.setAttribute('aria-selected',String(activeTab===key));
      if(list.length>1)b.append(create('span','acc-count',String(list.length)));
      tabs.append(b);
    }
  }

  function renderPanel(){
    panel.replaceChildren();
    const key=activeTab;
    const list=state.accounts?.accounts?.[key]||[];
    const activeId=state.accounts?.active?.[key]||'default';
    const listEl=create('div','acc-list');listEl.id='accList';

    for(const acc of list){
      const isCur=acc.id===activeId;
      const row=create('div','acc-row');row.dataset.active=String(isCur);row.dataset.accountId=acc.id;
      const head=create('div','acc-head');
      const title=create('div','acc-title');
      title.append(create('strong','',acc.label),create('span','acc-kind',kindLabels[acc.kind]||acc.kind));
      if(acc.model)title.append(create('small','',acc.model));
      head.append(title);
      if(isCur)head.append(create('span','acc-active','Đang dùng'));
      row.append(head);

      const st=create('p','acc-status','');
      if(acc.baseUrl)st.textContent=acc.baseUrl;
      else if(acc.kind==='oauth'||acc.kind==='claude_cli'||acc.kind==='muse_web')st.textContent=acc.hasSession?'Đã có thư mục phiên cục bộ.':'Chưa đăng nhập.';
      row.append(st);

      const act=create('div','acc-actions');
      if(!isCur){
        act.append(btn('Dùng acc này',async()=>{
          try{state.accounts=await call('account_select',{provider:key,id:acc.id});preferences();renderInspector();renderTabs();renderPanel();notify('Đã chuyển '+names[key]+' sang '+acc.label+'.');}
          catch(e){warn(e);}
        },'primary'));
      }
      if(acc.kind==='oauth'||acc.kind==='claude_cli'||acc.kind==='muse_web'||(key==='codex'&&acc.kind==='default')){
        act.append(btn('Đăng nhập',async()=>{
          try{const res=await call('account_login',{provider:key,id:acc.id});st.dataset.state='checking';st.textContent=res.detail||'Đã mở cửa sổ đăng nhập.';}
          catch(e){warn(e);}
        },'secondary','external'));
      }
      act.append(btn('Kiểm tra',async()=>{
        st.dataset.state='checking';st.textContent='Đang kiểm tra…';
        try{const res=await call('account_check',{provider:key,id:acc.id});st.dataset.state=res.state||'unknown';st.textContent=res.detail||'Đã kiểm tra.';}
        catch(e){st.dataset.state='unknown';st.textContent=e.message;}
      },'secondary','refresh'));
      if(acc.id!=='default'){
        act.append(btn('Xóa',async()=>{
          if(!await ask('Xóa tài khoản '+acc.label+'?','Thư mục phiên cục bộ của tài khoản này sẽ bị xóa khỏi Relay.','Xóa'))return;
          try{state.accounts=await call('account_remove',{provider:key,id:acc.id});preferences();renderInspector();renderTabs();renderPanel();notify('Đã xóa tài khoản '+acc.label+'.');}
          catch(e){warn(e);}
        },'secondary','x'));
      }
      row.append(act);
      listEl.append(row);
    }
    panel.append(listEl);

    const form=create('div','acc-form');
    form.append(create('h4','','+ Thêm tài khoản '+names[key]));
    if(key==='gemini'){
      form.append(create('p','helper','Antigravity OAuth lưu 1 tài khoản Google trong Windows Credential Manager (mục Mặc định). Bên dưới cho phép thêm không giới hạn Gemini API key riêng (mã hóa DPAPI).'));
    }else if(key==='claude'){
      form.append(create('p','helper','Mỗi tài khoản Claude Code dùng CLAUDE_CONFIG_DIR độc lập (claude.exe). Bấm thêm sẽ mở cửa sổ OAuth Anthropic riêng để đăng nhập.'));
    }else if(key==='codex'){
      form.append(create('p','helper','Mỗi tài khoản ChatGPT OAuth dùng CODEX_HOME độc lập, hoặc chọn API Key riêng (mã hóa DPAPI).'));
    }else if(key==='muse'){
      form.append(create('p','helper','Mỗi tài khoản Muse Web chạy một cửa sổ WebView2 (muse.ai) với cookie riêng biệt, giữ đăng nhập đồng thời.'));
    }

    const labelInput=create('input','field');labelInput.id='accNewLabel';labelInput.autocomplete='off';
    labelInput.placeholder=key==='muse'?'Ví dụ: Muse #2':key==='codex'?'Ví dụ: GPT Plus #2':key==='claude'?'Ví dụ: Claude Pro #2':'Ví dụ: Gemini Key #2';
    form.append(labelInput);

    let kindSelect=null, urlInput=null, modelInput=null, keyInput=null, apiBox=null;
    if(key==='codex'){
      kindSelect=create('select','field');kindSelect.id='accNewKind';
      kindSelect.append(new Option('ChatGPT OAuth riêng (codex login)','oauth'),new Option('API Key riêng (URL / Key)','api_key'));
      form.append(kindSelect);
      apiBox=create('div');apiBox.style.display='none';apiBox.style.gap='8px';
      urlInput=create('input','field');urlInput.type='url';urlInput.placeholder='https://api.openai.com/v1';urlInput.value='https://api.openai.com/v1';
      modelInput=create('input','field');modelInput.placeholder='Tên model (tùy chọn với OpenAI)';
      keyInput=create('input','field');keyInput.type='password';keyInput.autocomplete='off';keyInput.placeholder='Dán API key';
      apiBox.append(urlInput,modelInput,keyInput);
      kindSelect.onchange=()=>{apiBox.style.display=kindSelect.value==='api_key'?'grid':'none';};
      form.append(apiBox);
    }else if(key==='claude'){
      modelInput=create('input','field');modelInput.placeholder='Model tùy chọn (ví dụ: sonnet, opus — để trống dùng mặc định CLI)';
      form.append(modelInput);
    }else if(key==='gemini'){
      modelInput=create('input','field');modelInput.placeholder='Model tùy chọn (ví dụ: gemini-2.5-pro — để trống dùng mặc định)';
      keyInput=create('input','field');keyInput.type='password';keyInput.autocomplete='off';keyInput.placeholder='Dán Gemini API key (AIza…)';
      form.append(modelInput,keyInput);
    }

    const addLabel=key==='gemini'?'Lưu Gemini API key':'Thêm & Đăng nhập';
    const addBtn=btn(addLabel,async()=>{
      const label=labelInput.value.trim();
      if(!label){warn('Hãy nhập tên gợi nhớ cho tài khoản.');labelInput.focus();return;}
      const kind=key==='codex'?kindSelect.value:key==='claude'?'claude_cli':key==='gemini'?'gemini_api_key':'muse_web';
      const payload={provider:key,label,kind,activate:true};
      if(modelInput?.value.trim())payload.model=modelInput.value.trim();
      if(kind==='api_key'){
        payload.baseUrl=urlInput.value.trim()||'https://api.openai.com/v1';
        payload.key=keyInput.value.trim();
      }else if(kind==='gemini_api_key'){
        payload.key=keyInput.value.trim();
      }
      try{
        const res=await call('account_add',payload);
        state.accounts=res.accounts;
        preferences();renderInspector();renderTabs();renderPanel();
        notify('Đã thêm tài khoản '+label+'.');
        if(kind==='oauth'||kind==='claude_cli'||kind==='muse_web'){
          try{const loginRes=await call('account_login',{provider:key,id:res.account.id});notify(loginRes.detail||'Đã mở cửa sổ đăng nhập.');}
          catch(e){warn(e);}
        }
      }catch(e){warn(e);}
    },'primary','plus');
    addBtn.id='accAddBtn';
    form.append(addBtn);
    panel.append(form);
  }

  renderTabs();renderPanel();
}
$('accountsBtn').onclick=()=>accountsDialog();
function codexAuthDialog(){
  if(isBusy())return;
  dialog('Kết nối Codex',520);
  const officialUrl='https://api.openai.com/v1';
  const savedUrl=()=>state.codexAuth?.baseUrl||officialUrl;
  const savedModel=()=>state.codexAuth?.model||'';
  const url=create('input','field');url.id='codexApiUrl';url.type='url';url.autocomplete='off';url.spellcheck=false;
  url.placeholder=officialUrl;url.value=savedUrl();
  const urlLabel=create('label','provider','URL API');urlLabel.htmlFor=url.id;
  const model=create('input','field');model.id='codexApiModel';model.autocomplete='off';model.spellcheck=false;
  model.placeholder='Tên model tại nhà cung cấp';model.value=savedModel();
  const modelLabel=create('label','provider','Model API');modelLabel.htmlFor=model.id;
  const field=create('input','field');field.id='codexApiKey';field.type='password';
  field.autocomplete='off';field.spellcheck=false;field.placeholder='Dán API key của URL này';
  const label=create('label','provider','API key');label.htmlFor=field.id;
  const endpoint=()=>url.value.trim().replace(/\/+$/,'')||officialUrl;
  const changed=()=>endpoint()!==savedUrl()||model.value.trim()!==savedModel();
  const note=create('p','helper');
  const status=create('p','codex-api-status');status.id='codexApiStatus';status.setAttribute('role','status');
  const setStatus=(kind,message)=>{status.dataset.state=kind;status.textContent=message;};
  const describe=()=>{
    note.textContent=codexApiActive()&&endpoint()===savedUrl()?'Đã có key cho URL này. Có thể để trống nếu chỉ đổi model.':'Dán key của nhà cung cấp đã nhập. URL mới cần key mới.';
    chatgpt.hidden=check.hidden=probe.hidden=!codexApiActive();
    check.disabled=probe.disabled=writing||!codexApiActive()||changed()||!!field.value;
    url.disabled=model.disabled=field.disabled=chatgpt.disabled=writing;
    save.disabled=writing||(endpoint()!==officialUrl&&!model.value.trim())||
      (!field.value.trim()&&(!codexApiActive()||endpoint()!==savedUrl()||!changed()));
  };
  async function verify(runModel=false){
    setStatus('checking',runModel?'Đang gọi /responses…':'Đang đọc /models…');
    try{const result=await call(runModel?'codex_auth_probe':'codex_auth_check');setStatus(result.state,result.detail);}
    catch(e){setStatus('unknown',e.message);}
  }
  async function update(payload){
    $('err').hidden=true;writing=true;describe();controls();
    try{
      state.codexAuth=await call('codex_auth_config',payload);field.value='';approved.clear();
      url.value=savedUrl();model.value=savedModel();
      if(codexApiActive())await verify();
      else setStatus('changed','Đã xóa API key khỏi Relay. Codex dùng lại phiên ChatGPT trên máy.');
    }catch(e){warn(e);}
    finally{writing=false;describe();controls();}
  }
  const chatgpt=btn('Quay về ChatGPT',async()=>{
    if(writing||!await ask('Xóa API key khỏi Relay?','Relay sẽ dùng lại phiên đăng nhập ChatGPT. Key tại nhà cung cấp vẫn giữ nguyên.','Xóa key và chuyển'))return;
    await update({mode:'chatgpt',removeKey:true});
  },'secondary');
  async function testConnection(runModel){
    writing=true;describe();controls();
    try{await verify(runModel);}finally{writing=false;describe();controls();}
  }
  const check=btn('Đọc danh sách model',async()=>{if(!check.disabled)await testConnection(false);},'secondary','refresh');
  const probe=btn('Chạy thử model',async()=>{
    if(probe.disabled||!await ask('Chạy thử model?','Relay gửi một câu thử ngắn đến '+savedUrl()+'/responses qua Codex CLI. Nhà cung cấp có thể tính phí.','Chạy thử')||probe.disabled)return;
    await testConnection(true);
  },'secondary');
  probe.id='codexApiProbe';
  const save=btn('Lưu và kiểm tra',()=>{
    if(writing||save.disabled)return;
    const key=field.value.trim();
    void update({mode:'api_key',baseUrl:endpoint(),model:model.value.trim(),...(key?{key}:{})});
  },'primary');
  save.id='codexAuthSave';
  for(const input of [url,model,field]){
    input.oninput=()=>{
      if(input!==field&&/^sk-/i.test(input.value.trim())){
        input.value=input===model?savedModel():savedUrl();
        describe();setStatus('invalid','Dán key vào ô API key.');field.focus();return;
      }
      setStatus('','');describe();
    };
    input.onkeydown=e=>{if(e.key==='Enter'){e.preventDefault();save.click();}};
  }
  editorChanged=()=>!!field.value||changed();
  content.append(create('p','','Relay mã hóa key trên Windows. Khi kiểm tra hoặc chạy Codex, Relay dùng URL đã chọn. Nhà cung cấp tại URL đó nhận yêu cầu và có thể tính phí.'),urlLabel,url,modelLabel,model,label,field,note,status);
  actions.append(chatgpt,check,probe,save);describe();url.focus();
  modal.addEventListener('close',()=>{field.value='';},{once:true});
}
const usd=value=>new Intl.NumberFormat('vi-VN',{style:'currency',currency:'USD',minimumFractionDigits:2,maximumFractionDigits:6}).format(value);
async function sparkDialog(){
  if(isBusy())return;
  try{spark=await call('spark_status');}catch(e){warn(e);return;}
  dialog('Muse Spark API',510);
  content.append(create('p','','Muse Spark 1.3 là model dự phòng thứ tư, chỉ trả lời bằng văn bản. Meta tính phí API riêng, không trừ vào hạn mức của tài khoản Muse.'));
  const enabled=create('input');enabled.type='checkbox';enabled.id='sparkEnabled';enabled.checked=spark.enabled;
  const label=create('label','option spark-enabled','Cho phép dùng Muse Spark khi cả ba CLI hết hạn mức');label.prepend(enabled);
  const cap=create('input','field');cap.type='text';cap.inputMode='decimal';cap.autocomplete='off';cap.id='sparkCap';cap.value=(spark.limitCents/100).toFixed(2).replace('.',',');
  const capLabel=create('label','provider','Ngân sách hằng tháng (USD)');capLabel.htmlFor=cap.id;
  const status=create('p','helper',spark.hasKey?'Đã phát hiện khóa API trong môi trường Windows.':'Chưa có khóa. Đặt biến môi trường META_MODEL_API_KEY trong Windows rồi mở lại Relay.');
  content.append(status,label,capLabel,cap);
  content.append(create('p','helper','Tháng '+spark.month+' · Đã dùng '+usd(spark.usedMicros/1e6)+' · Đang giữ '+usd(spark.heldMicros/1e6)));
  content.append(create('p','helper','Relay ước tính chi phí trước mỗi lượt và giữ khoản dự phòng nếu không xác định được số token. Giới hạn chỉ áp dụng trên máy này. Hãy kiểm tra hóa đơn tại Meta.'));
  if(!state.settings.fallback)content.append(create('p','helper','Tự chuyển đang tắt. Bật nút này ở ô nhập để sử dụng chuỗi dự phòng.'));
  editorChanged=()=>enabled.checked!==spark.enabled||cap.value!==(spark.limitCents/100).toFixed(2).replace('.',',');
  formActions(async()=>{
    const raw=cap.value.trim().replace(',','.');
    if(!/^\d{1,9}(?:\.\d{1,2})?$/.test(raw))throw new Error('Nhập số USD có tối đa 2 chữ số thập phân, ví dụ 2,50.');
    const limitCents=Math.round(Number(raw)*100);
    if(enabled.checked&&(!limitCents||!spark.hasKey))throw new Error(!limitCents?'Đặt ngân sách lớn hơn 0 USD trước khi bật.':'Chưa tìm thấy META_MODEL_API_KEY. Hãy đặt biến môi trường và mở lại Relay.');
    if(enabled.checked&&(!spark.enabled||limitCents>spark.limitCents)&&!await ask('Cho phép dùng API tính phí?','Bạn đặt ngân sách '+usd(limitCents/100)+' mỗi tháng cho Muse Spark trên máy này. Khi tự chuyển, Relay có thể gửi nội dung hội thoại và ngữ cảnh của dự án đang mở (nếu có) sang Meta.','Xác nhận ngân sách'))return;
    spark=await call('spark_config',{enabled:enabled.checked,limitCents});approved.clear();preferences();modal.close();notify('Đã lưu cài đặt Muse Spark.');
  },'Lưu ngân sách');
}
async function handoff(){
  if(!state.path||isBusy())return;
  const owner=state;
  let data;
  try{data=await call('project_state');}catch(e){warn(e);return;}
  if(owner!==state||isBusy())return;
  dialog('Tiến độ và bàn giao',620);
  const fields={}, original=data.fields;
  content.append(create('p','','Relay lưu tiến độ theo thư mục và chuyển bản tóm tắt cho model tiếp theo. Kiểm tra thông tin riêng tư trước khi chia sẻ tệp bàn giao.'));
  for(const [key,title] of Object.entries({goal:'Mục tiêu',decisions:'Quyết định đã chốt',unfinished:'Việc còn dở',criteria:'Tiêu chí hoàn thành'})){
    const label=create('label','provider',title);label.htmlFor='state-'+key;
    const area=create('textarea','field scroll');area.id=label.htmlFor;area.rows=2;area.value=original[key];area.placeholder='Thêm nội dung…';
    fields[key]=area;content.append(label,area);
  }
  if(original.updated){
    const details=create('details','snapshot');details.append(create('summary','','Lần lưu gần nhất · '+original.updated));
    for(const [key,title] of Object.entries({provider:'Dịch vụ',lastProgress:'Tiến độ',lastError:'Lý do gián đoạn',changedFiles:'Trạng thái Git',diffStat:'Thống kê thay đổi'})){
      if(original[key])details.append(create('strong','provider',title),create('pre','scroll',original[key]));
    }
    content.append(details);
  }
  if(!data.hasCLI)content.append(create('p','helper','Chưa tìm thấy Muse Code. Bạn có thể xuất handoff.md để dùng với công cụ khác.'));
  editorChanged=()=>Object.keys(fields).some(k=>fields[k].value!==original[k]);
  async function persist(){
    const saved=await call('save_state',Object.fromEntries(Object.entries(fields).map(([k,input])=>[k,input.value])));
    Object.assign(original,saved);for(const k in fields)fields[k].value=saved[k];
  }
  async function transfer(launch){
    if(writing)return;
    writing=true;
    try{
      if(editorChanged())await persist();
      const path=await call(launch?'muse_code':'export_state');
      if(path){modal.close();notify(launch?'Đã mở Muse Code. Hãy yêu cầu Muse đọc tệp '+path:'Đã xuất '+path);}
    }catch(e){warn(e);}finally{writing=false;controls();}
  }
  const exportBtn=btn('Xuất handoff.md',()=>transfer(false),'secondary','export');exportBtn.title='Lưu thay đổi và xuất bản bàn giao Markdown';actions.append(exportBtn);
  const exportJsonBtn=btn('Xuất JSON',async()=>{
    if(writing)return;
    writing=true;
    try{
      if(editorChanged())await persist();
      const path=await call('export_json');
      if(path){modal.close();notify('Đã xuất gói bàn giao JSON: '+path);}
    }catch(e){warn(e);}finally{writing=false;controls();}
  },'secondary','route');exportJsonBtn.title='Xuất gói JSON chuẩn (relay.continuity.v1) cho các AI agent khác';actions.append(exportJsonBtn);
  if(data.hasCLI)actions.append(btn('Mở Muse Code',()=>transfer(true),'secondary','external'));
  actions.append(create('span','spacer'));
  formActions(async()=>{await persist();modal.close();notify('Đã lưu tiến độ dự án.');});
}
$('handoff').onclick=handoff;
async function theme(){
  const next=state.theme==='dark'?'light':'dark';
  try{state.theme=await call('theme',{theme:next});await paintTheme();}catch(e){warn(e);}
}
async function paintTheme(){
  const dark=state.theme==='dark';document.documentElement.dataset.theme=state.theme;
  $('theme').innerHTML=icon(dark?'sun':'moon');help($('theme'),dark?'Chuyển sang giao diện sáng':'Chuyển sang giao diện tối');
  await window.pywebview.api.set_chrome(state.theme);
}
$('theme').onclick=theme;
function meters(){
  const colors={codex:'var(--text)',gemini:'var(--accent)',claude:'light-dark(#c76440,#e6a084)'};
  let low=false;
  for(const key of providers){
    const data=state.quotas[key]||{};
    const pct=data.percent, text=pct==null?'—':pct+'%';
    if(pct!=null&&pct<10)low=true;
    if($('detail-'+key)){
      $('detail-'+key).textContent=data.detail||'Chưa có dữ liệu';
      $('pct-'+key).textContent=text;
    }
    if($('bar-'+key)){
      $('bar-'+key).style.setProperty('--bar',colors[key]);
      $('bar-'+key).style.width=Math.max(0,Math.min(pct||0,100))+'%';
    }
  }
  $('quota').classList.toggle('active',low);
  renderRoutes();
}
function refreshDone(){clearTimeout(refreshTimer);}
async function refresh(){
  refreshTimer=setTimeout(refreshDone,24000);
  try{await call('refresh');}catch(e){warn(e);refreshDone();}
}
function quotaDialog(){
  dialog('Hạn mức & Sức khỏe dịch vụ',560);
  content.append(create('p','','Relay hiển thị mức còn lại thấp nhất trong các kỳ CLI báo về, kèm trạng thái cầu dao (Circuit Breaker) và độ trễ trung bình.'));
  const healthNodes={};
  for(const key of [...providers,'muse_mcp']){
    const block=create('div','quota-block');
    const title=key==='muse_mcp'?'Muse MCP (127.0.0.1:8787)':names[key];
    const head=create('div','provider',title),detail=create('p'),pct=create('strong','end'),meta=create('p','health-meta','Đang tải thống kê…');
    if(key!=='muse_mcp'){detail.id='detail-'+key;pct.id='pct-'+key;}else{detail.textContent='Cầu nối cục bộ (127.0.0.1:8787) cho Muse Web và Orchestrator.';pct.textContent='Bridge';}
    head.prepend(svg(key==='muse_mcp'?'muse':key));head.append(pct);
    block.append(head);
    if(key!=='muse_mcp'){
      const track=create('div','track quota-bar'),fill=create('div');fill.id='bar-'+key;track.append(fill);block.append(track);
    }
    block.append(detail,meta);content.append(block);
    healthNodes[key]=meta;
  }
  const paintHealth=async()=>{
    try{
      const stats=await call('telemetry');
      for(const [k,node] of Object.entries(healthNodes)){
        const s=stats?.[k];if(!s)continue;
        const st=s.state==='open'?'Tạm nghỉ ('+s.cooldownSec+'s)':s.state==='half_open'?'Đang thăm dò':'Ổn định';
        node.className='health-meta'+(s.state==='open'?' open':s.state==='half_open'?' half':'');
        node.textContent='Cầu dao: '+st+' · '+s.ok+'/'+s.calls+' lượt đạt'+(s.avgMs?' · TB '+(s.avgMs/1000).toFixed(1)+'s':'')+(s.quotaHits?' · Hết hạn mức: '+s.quotaHits:'');
      }
    }catch{}
  };
  meters();paintHealth();
  actions.append(
    btn('Đặt lại cầu dao',async()=>{try{await call('reset_circuit');await paintHealth();notify('Đã đặt lại trạng thái cầu dao cho tất cả dịch vụ.');}catch(e){warn(e);}},'secondary','refresh'),
    btn('Cập nhật',()=>{refresh();paintHealth();},'secondary','refresh'),
    btn('Đóng',closeDialog,'primary')
  );
}
$('quota').onclick=quotaDialog;
function keys(){
  dialog('Phím tắt',420);
  for(const [name,key] of [['Hội thoại mới','Ctrl + Shift + N'],['Mở dự án','Ctrl + O'],['Tìm dự án và tin nhắn','Ctrl + K'],['Ẩn hoặc hiện thanh bên','Ctrl + B'],['Bảng điều phối','Ctrl + I'],['Orchestrator (cần dự án)','Ctrl + J'],['Ghi chú dự án','Ctrl + N'],['Xuất hội thoại','Ctrl + E'],['Xoay nhanh model Gemini','Ctrl + Shift + G'],['Cài đặt model','Ctrl + ,'],['Lưu thay đổi','Ctrl + S'],['Gửi yêu cầu','Enter'],['Xuống dòng','Shift + Enter']]){
    const row=create('div','shortcut',name);row.append(create('kbd','',key));content.append(row);
  }
}
$('keys').onclick=keys;
function search(){
  dialog('Tìm kiếm',550);
  const input=create('input','field');input.type='search';input.autocomplete='off';input.spellcheck=false;input.placeholder=state.path?'Tên dự án hoặc tin nhắn trong dự án đang mở…':'Tên dự án hoặc tin nhắn trong Chat trực tiếp…';input.setAttribute('aria-label','Tìm kiếm');
  const results=create('div','scroll');results.id='results';content.append(input,results);
  input.oninput=()=>{
    results.replaceChildren(); const term=input.value.trim().toLocaleLowerCase('vi');
    const paths=state.projects.filter(p=>p.toLocaleLowerCase('vi').includes(term));
    if(paths.length)results.append(create('div','results-heading','Dự án'));
    for(const path of paths.slice(0,24)){
      const row=btn('',()=>{modal.close();openProject(path);},'poprow','folder');row.title=path;
      row.disabled=isBusy()&&path!==state.path;const label=create('span','ellipsis',baseName(path));label.append(create('small','ellipsis',path));row.append(label);results.append(row);
    }
    if(term){
      let found=0;
      for(let i=state.messages.length-1;i>=0&&found<40;i--){
        const msg=state.messages[i],index=msg.text.toLocaleLowerCase('vi').indexOf(term);if(index<0)continue;
        if(found++===0)results.append(create('div','results-heading',state.path?'Tin nhắn trong dự án':'Tin nhắn trong Chat trực tiếp'));
        const row=btn('',()=>{
          modal.close();drawer(false);showConversation();const target=document.querySelector('.relay-thread')?.children[i];
          target?.scrollIntoView({block:'center'});if(!matchMedia('(prefers-reduced-motion: reduce)').matches)target?.animate([{opacity:.4},{opacity:1}],480);
        },'poprow','chat');
        row.append(create('span','hit',(index>35?'…':'')+msg.text.slice(Math.max(0,index-35),index+110)));results.append(row);
      }
    }
    if(!results.children.length)results.append(create('div','blank',term?'Không có kết quả phù hợp.':'Chưa có dự án hoặc tin nhắn.'));
  };
  input.onkeydown=e=>{if(e.key==='Enter')results.querySelector('button:enabled')?.click();if(e.key==='ArrowDown')results.querySelector('button:enabled')?.focus();};
  input.oninput();input.focus();
}
/*%%flow.js%%*/
/*%%inspector.js%%*/
async function poll(){
  if(exiting)return;
  try{
    if(!sending&&!writing){
      const events=await window.pywebview.api.poll();
      for(const {kind,data} of events){
        if(kind==='quota'){state.quotas=data.quotas;state.models=data.models;meters();refreshDone();}
        else if(kind==='accounts'){state.accounts=data;preferences();renderInspector();}
        else if(kind==='status'&&!stopping&&$('flowStatus'))$('flowStatus').textContent=data;
        else if(kind==='plan_ready'&&flowRunning){
          board=data.board;stageReady=true;
          if(flowRunning==='plan')flowGoals.delete(state.path);
          if(flowRunning==='pair_run')renderFlow();
        }else if(kind==='plan_error'&&flowRunning){flowIssue=data;}
        else if(kind==='stream')transcript.stream(data);
        else if(kind==='room_handoff'){pendingHandoff=data;renderHandoffBar();}
        else if(kind==='history'||kind==='done'){
          const cancelled=stopping;
          if(kind==='done'){state.busy=false;stopping=false;}
          history(data);
          if(kind==='done'){renderHandoffBar();refreshConversations();if(flowRunning)await finishStage(cancelled);}
        }else if(kind==='error'){if(flowRunning)flowIssue=data;notify(data,true);}
      }
    }
  }catch(e){if(!exiting)warn(e);}
  if(!exiting) setTimeout(poll,state.busy?50:550);
}
window.relayClose=async()=>{
  if(exiting||writing||sending)return;
  if(confirm.open){$('no').click();return;}
  if(!state){window.pywebview.api.shutdown();return;}
  drafts.set(draftKey(),prompt.value);
  const unsaved=[...drafts.values(),...flowGoals.values()].some(t=>t.trim())||(modal.open&&editorChanged?.());
  if(unsaved&&!await ask('Thoát Relay?','Bản nháp và thay đổi chưa lưu sẽ bị mất.','Thoát','Quay lại'))return;
  if(state.busy&&!await ask('Dừng tác vụ và thoát?',state.path?'Các tệp đã sửa vẫn được giữ lại.':'Phản hồi đang tạo có thể bị gián đoạn.','Dừng và thoát','Tiếp tục chạy'))return;
  exiting=true;shell.inert=true;window.pywebview.api.shutdown();
};
document.addEventListener('keydown',e=>{
  if(!state||e.isComposing||confirm.open||exiting)return;
  if(modal.open){if(e.ctrlKey&&e.key.toLowerCase()==='s'&&saveDialog){e.preventDefault();saveDialog();}return;}
  if(e.key==='Escape'){
    if(menuAnchor){menuAnchor.focus();hideMenu();}
    else if(!wideLayout.matches&&!inspector.hidden)setInspector(false,true);
    else drawer(false);return;
  }
  if(!e.ctrlKey||e.altKey||e.repeat)return;
  hideSlash();
  const key=e.key.toLowerCase();
  if(e.shiftKey&&key==='g'){e.preventDefault();hideMenu();cycleGeminiModel();return;}
  if(e.shiftKey&&key==='n'){e.preventDefault();hideMenu();newConversation();return;}
  if(e.shiftKey)return;
  const action={o:()=>openProject(),k:search,b:sidebar,i:toggleInspector,n:notes,e:exportChat,j:showPlan,',':settings,'/':keys}[key];
  if(action){e.preventDefault();hideMenu();action();}
});
for(const name of ['dragover','drop'])document.addEventListener(name,e=>e.preventDefault());
window.addEventListener('pywebviewready',async()=>{
  try{
    state=await call('init');spark=await call('spark_status');drawProject();await paintTheme();
    if(!flowActive)prompt.focus({preventScroll:true});document.body.dataset.ready='true';poll();
  }catch(e){notify('Không thể khởi động Relay. '+e.message,true);}
},{once:true});
})();
