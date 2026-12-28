// Shared navigation and local projections of the current chat or plan. No provider calls here.
const inspector=$('inspector'), wideLayout=matchMedia('(min-width:1080px)');
let preferInspector=true, routeSignature='';
function setInspector(open,restoreFocus=false){
  if(inspector.contains(menuAnchor))hideMenu();
  inspector.hidden=!open;
  $('inspectToggle').setAttribute('aria-expanded',String(open));
  if(wideLayout.matches)preferInspector=open;
  if(open&&!wideLayout.matches){drawer(false);$('inspectClose').focus();}
  if(restoreFocus)$('inspectToggle').focus();
}
function toggleInspector(){hideSlash();setInspector(inspector.hidden,!inspector.hidden);}
$('inspectToggle').onclick=toggleInspector;
$('inspectClose').onclick=()=>setInspector(false,true);
wideLayout.onchange=()=>setInspector(wideLayout.matches&&preferInspector);
setInspector(wideLayout.matches);
function dismissFloatingInspector(event){
  if(!wideLayout.matches&&!inspector.hidden&&!modal.open&&!confirm.open&&
      ![inspector,$('inspectToggle'),menu].some(node=>node.contains(event.target)))setInspector(false);
}
document.addEventListener('pointerdown',dismissFloatingInspector);
document.addEventListener('focusin',dismissFloatingInspector);
$('searchNav').onclick=()=>{drawer(false);search();};
$('routeEdit').onclick=()=>modelsMenu($('routeEdit'));
$('switchFallback').onclick=()=>configure({fallback:!state.settings.fallback});
$('switchLead').onclick=toggleLeadWorker;
$('inspectCompact').onclick=compactChat;
$('providerCheck').hidden=!window.__TAURI__;
$('providerCheck').onclick=openProviderDiagnostics;
function openProviderDiagnostics(){
  if(!state||!window.__TAURI__)return;
  drawer(false);
  dialog('Kiểm tra kết nối',520);
  const services=[['codex','Codex','codex'],['antigravity','Antigravity','gemini'],['muse','Muse Bridge','muse']];
  const labels={ready:'Sẵn sàng',missing:'Chưa tìm thấy CLI',login_required:'Cần đăng nhập',unreachable:'Chưa kết nối',unknown:'Chưa xác minh'};
  const list=create('ul','provider-results');list.id='providerResults';
  const notice=create('p','helper');notice.setAttribute('role','status');
  const retry=btn('Kiểm tra lại',check,'secondary','refresh');retry.id='providerRetry';
  const present=()=>modal.open&&list.isConnected;
  function render(reports,pending=false){
    list.replaceChildren(...services.map(([id,name,iconName])=>{
      const result=reports.find(item=>item.id===id);
      const item=create('li','provider-result');item.dataset.provider=id;
      item.dataset.state=pending?'checking':Object.hasOwn(labels,result?.state)?result.state:'unknown';
      const header=create('div','provider-result-head');
      const heading=create('strong','',name);heading.prepend(svg(iconName,18));
      const badge=create('span','provider-result-badge',labels[item.dataset.state]||'Đang kiểm tra');
      header.append(heading,badge);item.append(header);
      if(result?.detail)item.append(create('p','',result.detail));
      return item;
    }));
  }
  async function check(){
    if(retry.disabled||!present())return;
    retry.disabled=true;list.setAttribute('aria-busy','true');
    notice.textContent='Đang kiểm tra 3 dịch vụ…';render([],true);
    try{
      const report=await call('provider_diagnostics');
      if(!present())return;
      render(report.providers);
      const ready=report.providers.filter(item=>item.state==='ready').length;
      notice.textContent=ready+' trong 3 dịch vụ sẵn sàng.';
    }catch{
      if(!present())return;
      render([]);
      notice.textContent='Chưa lấy được kết quả. Hãy đợi vài giây rồi bấm Kiểm tra lại.';
    }finally{
      list.setAttribute('aria-busy','false');retry.disabled=false;
    }
  }
  content.append(create('p','','Relay kiểm tra đăng nhập và trạng thái dịch vụ. Thao tác này không gửi nội dung chat hay dùng lượt model.'),list,notice);
  actions.append(btn('Đóng',closeDialog,'secondary'),retry);
  void check();
}
$('bridgeCheck').onclick=async()=>{
  if(isBusy()||!state.path)return;
  writing=true;controls();$('bridgeLabel').textContent='Đang kiểm tra…';
  try{await call('mcp_status');updateBridgeLabel('success');}
  catch(e){updateBridgeLabel('error');warn(e);}
  finally{writing=false;controls();}
};

// A quick start only prepares a new draft. Never replace an existing one or submit it.
const starters={
  plan:'Hãy chia mục tiêu sau thành các bước, nêu rủi ro và cách kiểm tra kết quả. Mục tiêu của tôi là ',
  code:'Hãy viết mã kèm ví dụ và cách kiểm thử cho yêu cầu sau. Tôi muốn ',
  analyze:'Hãy phân tích vấn đề sau, giải thích nguyên nhân và đề xuất cách xử lý. Vấn đề tôi gặp là ',
};
for(const b of $('quickStart').children){
  const text=starters[b.dataset.starter]; b.title=text+'…';
  b.onclick=()=>{
    if(!state||isBusy()||prompt.value||state.messages.length||flowActive)return;
    prompt.value=text;prompt.focus();prompt.setSelectionRange(text.length,text.length);
    prompt.dispatchEvent(new Event('input',{bubbles:true}));
  };
}
// A single quiet, static ribbon keeps the mark crisp at any Windows display scale.
for(let i=0;i<19;i++){
  const t=i/18, path=document.createElementNS('http://www.w3.org/2000/svg','path');
  path.setAttribute('d',[
    'M0',55+16*t,'C93',65-80*t,123,13+106*t,196,52-26*t,
    'S264',54+6*t,290,48,'S365',9+109*t,421,40+12*t,
    'S514',83-87*t,580,27+23*t,
  ].join(' '));
  path.setAttribute('opacity',String(.32+.48*Math.sin(t*Math.PI)));
  $('tideLines').append(path);
}
function updateBridgeLabel(tone){
  // Show the result of the last explicit operation, never infer login from the bridge.
  const label=$('bridgeLabel');label.dataset.tone=tone;
  label.textContent=tone==='success'?'Bridge phản hồi':'Không kết nối được';
}
function renderRoutes(){
  const cfg=state.settings, rows=route().map((key,i)=>{
    const model=key==='gemini'?(state.leadWorker?'Neon High / Medium':geminiLabel(cfg.gemini)):
      key==='spark'?'API tính phí':cfg[key]?.replace(/^claude-sonnet-(\d+)-(\d+)-([a-z]+)$/i,(_,v,m,level)=>'Sonnet '+v+'.'+m+' · '+level[0].toUpperCase()+level.slice(1))||'Mặc định CLI';
    return {key,model,percent:state.quotas[key]?.percent??null,first:i===0};
  });
  const signature=JSON.stringify(rows);
  if(signature===routeSignature)return;
  routeSignature=signature;
  const list=$('routeList');list.replaceChildren();
  for(const {key,model,percent,first} of rows){
    const row=create('div','route-step');row.dataset.provider=key;
    const logo=svg(key,19);logo.className='route-logo';
    const line=create('div','route-label');
    const name=create('strong','',names[key]);
    const sub=create('small','ellipsis',model);sub.title=key==='claude'&&cfg[key]?cfg[key]:model;
    line.append(name,sub);row.append(logo,line);
    if(first)row.append(create('span','lead-flag','Ưu tiên'));
    if(percent!=null){
      const pct=create('small','route-percent',percent+'%');
      pct.classList.toggle('low',percent<10);pct.title='Hạn mức còn lại theo CLI';row.append(pct);
    }
    list.append(row);
  }
}
function renderPlanOverview(newPlan=false){
  if(!state.path)return;
  const list=$('planList'), tasks=newPlan?[]:board?.tasks||[];
  list.replaceChildren();
  $('planTotal').textContent=tasks.length?tasks.filter(t=>t.status==='done').length+' / '+tasks.length:'';
  if(!tasks.length){
    const message=!state.path?'Chưa gắn thư mục':flowRunning==='plan'?'Đang lập kế hoạch…':'Chưa có kế hoạch';
    list.append(create('strong','plan-label',message));
    if(state.path)list.append(create('small','',levelTitle(flowLevel)));
    return;
  }
  const active=tasks.findIndex(t=>t.status!=='done');
  tasks.forEach((task,index)=>{
    const jump=btn('',()=>{
      if(isBusy())return;
      if(!flowActive)showPlan();
      const target=flow.querySelectorAll('details.task')[index];if(!target)return;
      if(!wideLayout.matches)setInspector(false);
      target.open=true;target.querySelector('summary').focus({preventScroll:true});target.scrollIntoView({block:'start'});
    },'jump-task');
    jump.disabled=!!flowRunning;
    jump.setAttribute('aria-current',active===index?'step':'false');
    const number=create('span','task-number',String(index+1));
    if(task.status==='done')number.replaceChildren(svg('check',14));
    const labels=create('span','route-label');
    const phase=task.handoff?.verdict==='needs_human'&&task.status==='sent'?'Cần bạn trả lời':
      ({pending:active===index?'Sẵn sàng':'Chờ đến lượt',sent:'Đang thực hiện',review:'Chờ duyệt',done:'Đã duyệt'})[task.status];
    labels.append(create('strong','ellipsis',task.title),create('small','',phase));jump.title=task.title;
    jump.append(number,labels);list.append(jump);
  });
}
function renderInspector(){
  $('projectPlan').setAttribute('aria-current',flowActive?'page':'false');
  $('planOverview').hidden=$('bridgeInfo').hidden=!state.path;
  $('switchLead').hidden=flowActive;
  for(const id of ['routingInfo','usageInfo'])$(id).hidden=flowActive;
  renderRoutes();
  for(const [id,on] of [['switchFallback',state.settings.fallback],['switchLead',state.leadWorker]]){
    $(id).setAttribute('aria-checked',String(!!on));
  }
  const {percent,chars,count}=contextUsage();
  $('usageCount').textContent=count+' tin · '+chars.toLocaleString('vi-VN')+' ký tự';
  $('usagePercent').textContent=chars&&!percent?'<1%':percent+'%';
  $('usageTrack').setAttribute('aria-valuenow',String(percent));
  $('usageTrack').firstElementChild.style.width=percent+'%';
  $('usageInfo').title='Ước tính theo mốc nén 60.000 ký tự trong Relay. Mỗi model có giới hạn token riêng.';
  $('inspectCompact').hidden=count<4;
}
