const {test,before,after}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const http=require('node:http');
const {chromium}=require(process.env.CHATHUB_PLAYWRIGHT || 'C:/Users/PC/.cache/codex-runtimes/codex-primary-runtime/dependencies/node/node_modules/playwright');
let browser,server,page,base;
const actions=[];
const fixture={meta_state:2,zalo_state:2,threads:[
  {platform:'messenger',account_id:'fixture',id:'42',kind:15,title:'An',avatar_url:'',messages:[
    {id:'new',sender:'Bạn',sender_id:'fixture',text:'Tin mới nhất từ bạn',own:true,timestamp:Date.parse('2026-11-09T10:00:00+07:00')},
    {id:'old',sender:'An',sender_id:'42',text:'Tin hôm trước',own:false,timestamp:Date.parse('2026-11-08T20:00:00+07:00')},
    {id:'middle',sender:'An',sender_id:'42',text:'Tin sáng nay',own:false,timestamp:Date.parse('2026-11-09T09:00:00+07:00')},
  ]},
  {platform:'zalo',account_id:'fixture',id:'43',kind:0,title:'Bình',messages:[{id:'other',sender:'Bình',text:'Tin lúc 9:30',own:false,timestamp:Date.parse('2026-11-09T09:30:00+07:00')}]}
]};
before(async()=>{
  server=http.createServer((req,res)=>{res.setHeader('Content-Type','text/html; charset=utf-8');res.end(fs.readFileSync(path.join(__dirname,'../src/ui.html')));});
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  base=`http://127.0.0.1:${server.address().port}`;
  browser=await chromium.launch({executablePath:'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true});
  page=await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1160,height:760}});
  await page.route('**/api/action',route=>{actions.push(route.request().postDataJSON());return route.fulfill({json:{ok:true}});});
  await page.goto(base);
});
after(async()=>{await browser?.close();await new Promise(resolve=>server?.close(resolve));});
async function loadFixture(){await page.evaluate(f=>{demoMode=false;state=f;selectedKey='messenger:fixture:42';renderUI(true);},fixture);}

test('connected channel never implies peer online; activity and receipts preserve draft and order',async()=>{
  await loadFixture();
  assert.match(await page.locator('#chatHeader').textContent(),/Chưa có trạng thái hoạt động/);
  await page.locator('#composeInput').fill('Giữ bản nháp hoạt động');
  await page.evaluate(()=>{state.threads[0].presence={state:'online',until:Date.now()+60000};state.threads[0].typing=['An'];state.threads[0].messages[0].status='Đã xem';renderUI();});
  assert.match(await page.locator('#chatHeader').textContent(),/An đang nhập/);
  assert.match(await page.locator('.bubble-meta').last().textContent(),/Đã xem/);
  assert.doesNotMatch(await page.locator('.bubble-meta').last().textContent(),/⚠/);
  assert.equal(await page.locator('#composeInput').inputValue(),'Giữ bản nháp hoạt động');
  assert.deepEqual(await page.locator('.thread-title').allTextContents(),['An','Bình']);
  await page.evaluate(()=>{state.threads[0].typing=[];renderUI();});
  assert.match(await page.locator('#chatHeader').textContent(),/Đang hoạt động/);
  await page.evaluate(()=>{selectedKey='zalo:fixture:43';renderUI();});
  assert.doesNotMatch(await page.locator('#chatHeader').textContent(),/Đang hoạt động|An đang nhập/);
});
test('group receipt means some member and expired or disconnected presence never appears online',async()=>{
  await loadFixture();
  await page.evaluate(()=>{state.threads[0].kind=2;state.threads[0].presence={state:'online',until:Date.now()+60000};state.threads[0].messages[0].status='Đã nhận';renderUI();});
  assert.match(await page.locator('#chatHeader').textContent(),/Nhóm trò chuyện/);
  assert.match(await page.locator('.bubble-meta').last().textContent(),/Có thành viên đã nhận/);
  await page.evaluate(()=>{state.threads[0].kind=15;state.threads[0].presence.until=Date.now()-1;renderUI();});
  assert.doesNotMatch(await page.locator('#chatHeader').textContent(),/Đang hoạt động/);
  await page.evaluate(()=>{state.threads[0].presence.until=Date.now()+60000;state.meta_state=0;renderUI();});
  assert.doesNotMatch(await page.locator('#chatHeader').textContent(),/Đang hoạt động/);
});

test('slow state reads never overlap and resume after completion',async()=>{
  const isolated=await browser.newPage();
  let calls=0,active=0,maxActive=0,release;
  const held=new Promise(resolve=>{release=resolve;});
  await isolated.route('**/api/state?*',async route=>{calls++;active++;maxActive=Math.max(maxActive,active);await held;active--;await route.fulfill({json:fixture});});
  try {
    await isolated.goto(base+'?token=fixture');
    await isolated.waitForTimeout(1100);
    assert.equal(maxActive,1);
    release();await isolated.waitForTimeout(500);
    assert.ok(calls>=2);
  }finally{release();await isolated.close();}
});

test('revisiting conversations requests the selected message buffer without losing draft',async()=>{
  await page.reload();await loadFixture();
  await page.locator('#composeInput').fill('Bản nháp giữ lại');
  await page.waitForTimeout(50);const start=actions.length;
  await page.evaluate(()=>{selectThread('zalo:fixture:43');selectThread('messenger:fixture:42');});
  await page.waitForTimeout(100);
  assert.deepEqual(actions.slice(start).filter(a=>a.action==='select').map(a=>a.index),[1,0]);
  assert.equal(await page.locator('#composeInput').inputValue(),'Bản nháp giữ lại');
});

test('inbox places most recent outgoing or incoming message first even after out of order history',async()=>{
  await loadFixture();
  assert.deepEqual(await page.locator('.thread-title').allTextContents(),['An','Bình']);
  assert.match(await page.locator('.thread-preview').first().textContent(),/Bạn: Tin mới nhất từ bạn/);
});
test('All and Zalo filters move latest sent or received conversation to top and preserve draft',async()=>{
  await loadFixture();
  await page.locator('#composeInput').fill('Giữ bản nháp');
  await page.evaluate(()=>{
    state.threads.push({platform:'zalo',account_id:'fixture',id:'44',kind:1,title:'Nhóm',messages:[{id:'group',sender:'Chi',text:'Tin nhóm',timestamp:Date.parse('2026-11-09T09:45:00+07:00')}]});
    setFilter('all');
  });
  assert.deepEqual(await page.locator('.thread-title').allTextContents(),['An','Nhóm','Bình']);
  await page.locator('#tabZalo').click();
  assert.deepEqual(await page.locator('.thread-title').allTextContents(),['Nhóm','Bình']);
  await page.evaluate(()=>{
    state.threads[1].messages.push({id:'sent',sender:'Bạn',text:'Tin gửi mới',own:true,timestamp:Date.parse('2026-11-09T10:30:00+07:00')});renderUI();
  });
  assert.deepEqual(await page.locator('.thread-title').allTextContents(),['Bình','Nhóm']);
  await page.locator('#tabAll').click();
  assert.deepEqual(await page.locator('.thread-title').allTextContents(),['Bình','An','Nhóm']);
  await page.evaluate(()=>{
    state.threads[2].messages.push({id:'received',sender:'Chi',text:'Tin nhận mới',own:false,timestamp:Date.parse('2026-11-09T11:00:00+07:00')});renderUI();
  });
  assert.deepEqual(await page.locator('.thread-title').allTextContents(),['Nhóm','Bình','An']);
  assert.equal(await page.locator('#composeInput').inputValue(),'Giữ bản nháp');
});
test('transcript sorts both directions chronologically and separates calendar days',async()=>{
  await loadFixture();
  assert.deepEqual(await page.locator('.bubble-text').allTextContents(),['Tin hôm trước','Tin sáng nay','Tin mới nhất từ bạn']);
  assert.equal(await page.locator('.date-divider').count(),2);
});
test('PIN dialog masks input, clears submitted PIN and binds submission to dialog sequence',async()=>{
  await loadFixture();
  await page.evaluate(()=>{state.auth={open:true,seq:9,platform:'messenger',history:true,instructions:'PIN giả để kiểm thử',submit_label:'Khôi phục lịch sử',fields:[{id:'pin',name:'PIN',type:'password',max_length:6,input_mode:'numeric'}]};renderUI();});
  const input=page.locator('[data-field-id="pin"]');
  assert.equal(await input.getAttribute('type'),'password');
  assert.equal(await input.getAttribute('maxlength'),'6');
  await input.fill('012345');
  const sent=page.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='auth_submit');
  await page.locator('#authSubmitBtn').click();await sent;
  assert.equal(await input.inputValue(),'');
  assert.deepEqual(actions.at(-1),{action:'auth_submit',seq:9,fields:{pin:'012345'}});
  await page.evaluate(()=>{state.auth.open=false;renderUI();});
  assert.equal(await page.locator('[data-field-id="pin"]').count(),0);
});
test('profile photo updates reach sidebar, header and message without changing selected recipient or draft',async()=>{
  await loadFixture();
  await page.locator('#composeInput').fill('Bản nháp kiểm thử');
  await page.evaluate(()=>{const t=state.threads[0];t.avatar_url='data:image/png;base64,fixture';t.messages.forEach(m=>{if(!m.own)m.sender_avatar=t.avatar_url});renderUI();});
  assert.match(await page.locator('#chatHeader .avatar-img').getAttribute('src'),/^data:image\/png/);
  assert.equal(await page.locator('#composeInput').inputValue(),'Bản nháp kiểm thử');
  assert.match(await page.locator('#chatHeader h2').textContent(),/An/);
});

test('loaded photos and media survive incoming messages, status updates and inbox reorder',async()=>{
  await loadFixture();
  const result=await page.evaluate(()=>{
    const photo='data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=';
    const t=state.threads[0];t.avatar_url=photo;t.messages[1].sender_avatar=photo;
    t.messages[1].attachments=[{kind:'image',url:photo}];renderUI();
    const selectors=['#threadList .avatar-img','#chatHeader .avatar-img','#chatViewport .avatar-img','#chatViewport .msg-image'];
    const originals=selectors.map(s=>document.querySelector(s));
    state.threads[1].messages[0].timestamp=Date.now();
    t.messages.push({id:'incoming',sender:'An',text:'Tin vừa đến',timestamp:Date.now(),own:false});
    t.messages[0].status='Đã gửi';renderUI();
    return originals.map((el,i)=>el && el===document.querySelector(selectors[i]));
  });
  assert.deepEqual(result,[true,true,true,true]);
});
test('manual photo reload control is removed',async()=>{
  await loadFixture();
  assert.equal(await page.getByRole('button',{name:'↻ Ảnh',exact:true}).count(),0);
});
test('refreshed photo becomes visible after previous image failed',async()=>{
  await loadFixture();
  await page.evaluate(()=>{
    state.threads[0].avatar_url='data:image/png;base64,bad';renderUI();
    avatarFailed(document.querySelector('#chatHeader .avatar-img'));
    state.threads[0].avatar_url='data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=';
    renderUI();
  });
  await page.waitForFunction(()=>document.querySelector('#chatHeader .avatar-img').naturalWidth>0);
  assert.notEqual(await page.locator('#chatHeader .avatar-img').evaluate(el=>getComputedStyle(el).display),'none');
});
test('scrolling up automatically loads older personal and group history without load controls',async()=>{
  await loadFixture();
  assert.equal(await page.getByRole('button',{name:/Tải tin cũ hơn|Xem trước ngày|Về tin mới|Khôi phục lịch sử Messenger/}).count(),0);
  for(const [platform,kind] of [['messenger',16],['zalo',1]]) {
    await page.evaluate(({platform,kind})=>{
      const t=state.threads[0];t.platform=platform;t.kind=kind;t.history=null;
      t.messages=Array.from({length:40},(_,i)=>({id:'recent-'+i,text:'Dòng '+i,sender:'An',timestamp:1700000000000+i*60000}));
      selectedKey=threadKey(t);renderUI(true);
    },{platform,kind});
    await page.waitForFunction(()=>!suppressHistoryScroll);
    const sent=page.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='fetch_older');
    await page.locator('#chatViewport').evaluate(el=>{el.scrollTop=0;el.dispatchEvent(new Event('scroll'));});const request=await sent;
    assert.equal(request.postDataJSON().platform,platform);assert.equal(request.postDataJSON().thread_id,'42');
    assert.equal(request.postDataJSON().before,1700000000000);
  }
});

test('equal timestamps use stable numeric ID order so older paging references smallest visible ID',async()=>{
  await loadFixture();
  await page.evaluate(()=>{state.threads[0].messages=[{id:'100',text:'100',timestamp:1700000000000},{id:'9',text:'9',timestamp:1700000000000},{id:'10',text:'10',timestamp:1700000000000}];renderUI(true);});
  assert.deepEqual(await page.locator('.bubble-text').allTextContents(),['9','10','100']);
});
test('empty final archive page stays empty rather than showing recent messages',async()=>{
  await loadFixture();
  await page.evaluate(()=>{state.threads[0].messages=[];state.threads[0].history={active:true,loaded:true,loading:false,before:0,has_more:false,messages:[]};renderUI();});
  assert.equal(await page.locator('.bubble-text').count(),0);
  assert.match(await page.locator('#historyInfo').textContent(),/Đã tới cuối/);
});
test('prepending history keeps visible message position and scrolling down returns to recent messages',async()=>{
  await loadFixture();
  const anchor=await page.evaluate(()=>{
    const t=state.threads[0];t.messages=Array.from({length:40},(_,i)=>({id:'m'+i,sender:'An',text:'Recent '+i,timestamp:1700000000000+i*60000}));
    renderUI(true);const v=document.getElementById('chatViewport');v.scrollTop=30;
    const first=Array.from(v.querySelectorAll('.msg-row')).find(el=>el.getBoundingClientRect().bottom>v.getBoundingClientRect().top);
    const top=first.getBoundingClientRect().top,key=first.dataset.renderKey;
    t.history={active:true,loaded:true,has_more:true,before:1699999000000,messages:[...Array.from({length:10},(_,i)=>({id:'old'+i,sender:'An',text:'Old '+i,timestamp:1699999000000+i*60000})),...t.messages]};renderUI();
    return {same:first===Array.from(v.querySelectorAll('.msg-row')).find(el=>el.dataset.renderKey===key),offset:first.getBoundingClientRect().top-top};
  });
  assert.equal(anchor.same,true);assert.ok(Math.abs(anchor.offset)<=2);
  await page.evaluate(()=>{state.threads[0].messages.push({id:'latest',text:'New while reading',timestamp:1700005000000});renderUI();});
  const latest=page.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='history_latest');
  await page.locator('#chatViewport').evaluate(el=>{el.scrollTop=el.scrollHeight;el.dispatchEvent(new Event('scroll'));});await latest;
  assert.equal(await page.locator('.bubble-text').first().textContent(),'Recent 0');
});
test('exhausted archive gap switches to recent buffer on downward scroll instead of repeated fetching',async()=>{
  await loadFixture();
  await page.evaluate(()=>{state.threads[0].history={active:true,loaded:true,newer_end:true,has_more:true,messages:Array.from({length:40},(_,i)=>({id:'gap'+i,text:'Archive '+i,timestamp:1600000000000+i*60000}))};renderUI(true);});
  const latest=page.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='history_latest');
  await page.locator('#chatViewport').evaluate(el=>{el.scrollTop=el.scrollHeight;el.dispatchEvent(new Event('scroll'));});await latest;
  assert.match(await page.locator('#historyInfo').textContent(),/thiếu đoạn nối/);
  assert.deepEqual(await page.locator('.bubble-text').allTextContents(),['Tin hôm trước','Tin sáng nay','Tin mới nhất từ bạn']);
});

test('reopening chats seeds once per worker generation',async()=>{
  await page.reload();await loadFixture();
  await page.evaluate(()=>{selectThread('zalo:fixture:43');selectThread('messenger:fixture:42');});
  await page.waitForTimeout(100);
  const start=actions.length;
  await page.evaluate(()=>{selectThread('zalo:fixture:43');selectThread('messenger:fixture:42');});
  await page.waitForTimeout(100);
  assert.equal(actions.slice(start).filter(a=>a.action==='fetch_history').length,0);
  const sent=page.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='fetch_history');
  await page.evaluate(()=>{state.meta_generation=2;renderUI();});await sent;
});

test('idle short chats do not page history on timers; upward wheel still pages',async()=>{
  await page.reload();await page.clock.install();
  await page.evaluate(()=>{window.historyActions=[];apiPost=async body=>{historyActions.push(body);};});
  await loadFixture();
  await page.clock.runFor(6500);
  assert.equal(await page.evaluate(()=>document.getElementById('chatViewport').scrollTop),0);
  assert.equal(await page.evaluate(()=>historyActions.filter(a=>a.action==='fetch_older').length),0);
  await page.locator('#chatViewport').dispatchEvent('wheel',{deltaY:-120});
  assert.equal(await page.evaluate(()=>historyActions.filter(a=>a.action==='fetch_older').length),1);
});
