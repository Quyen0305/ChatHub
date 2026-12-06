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

test('XSS payloads, apostrophes, and unsafe attachment URLs are neutralized',async()=>{
  await page.reload();await loadFixture();
  const payload = "It's fine')-eval(atob('d2luZG93Ll9feHNzPTE'))-('";
  const badThreadId = "42');window.__xss=2;//";
  const imgData = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=';
  await page.evaluate(({payload,badThreadId,imgData})=>{
    window.__xss = 0;
    state.threads[0].id = badThreadId;
    state.threads[0].messages = [
      {
        id: 'xss-1',
        sender: 'An',
        text: payload,
        own: false,
        timestamp: Date.parse('2026-11-09T10:00:00+07:00'),
        attachments: [
          { kind: 'file', url: 'javascript:window.__xss=4', name: 'evil.pdf' },
          { kind: 'image', url: imgData, preview_url: imgData, name: "pic'1.png" }
        ]
      }
    ];
    selectedKey = threadKey(state.threads[0]);
    renderUI(true);
  },{payload,badThreadId,imgData});

  // File with javascript: URL must NOT render as an anchor with href
  assert.equal(await page.locator('a.msg-attachment-card').count(), 0);
  assert.equal(await page.locator('span.msg-attachment-card').count(), 1);

  // Clicking thread item with single quote in ID works without XSS
  await page.locator('.thread-item').first().click();

  // Clicking copy action copies exact apostrophe payload without XSS
  const copyReq = page.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='copy');
  await page.locator('[data-action="copy-msg"]').first().click({force:true});
  const req = await copyReq;
  assert.equal(req.postDataJSON().text, payload);
  assert.equal(await page.evaluate(()=>window.__xss), 0);
});

test('300-message ring buffer keeps auto-scrolling via tail message ID',async()=>{
  await page.reload();await loadFixture();
  const result = await page.evaluate(()=>{
    const t = state.threads[0];
    t.messages = Array.from({length:300},(_,i)=>({id:'m-'+i,sender:'An',text:'Msg '+i,own:false,timestamp:1700000000000+i*1000}));
    renderUI(true);
    const vp = document.getElementById('chatViewport');
    vp.scrollTop = vp.scrollHeight;
    // Evict oldest and append newest (length remains 300)
    t.messages.shift();
    t.messages.push({id:'m-300',sender:'An',text:'Msg 300',own:false,timestamp:1700000000000+300*1000});
    renderUI();
    return {
      dist: vp.scrollHeight - vp.scrollTop - vp.clientHeight,
      lastText: document.querySelectorAll('.bubble-text')[299]?.textContent
    };
  });
  assert.equal(result.lastText, 'Msg 300');
  assert.ok(result.dist <= 4, `expected bottom scroll, got dist=${result.dist}`);
});

test('scrolling to bottom exits history.active even before new live messages arrive',async()=>{
  await page.reload();await loadFixture();
  await page.evaluate(()=>{
    const t = state.threads[0];
    t.messages = Array.from({length:40},(_,i)=>({id:'r'+i,sender:'An',text:'Recent '+i,timestamp:1700000000000+i*60000}));
    t.history = {
      active:true, loaded:true, has_more:true, before:1699999000000,
      messages:[...Array.from({length:10},(_,i)=>({id:'o'+i,sender:'An',text:'Old '+i,timestamp:1699999000000+i*60000})), ...t.messages]
    };
    renderUI();
  });
  await page.waitForFunction(()=>!suppressHistoryScroll);
  const latest = page.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='history_latest');
  await page.locator('#chatViewport').evaluate(el=>{el.scrollTop=el.scrollHeight;el.dispatchEvent(new Event('scroll'));});
  await latest;
  await page.evaluate(()=>{
    state.threads[0].messages.push({id:'live-after',sender:'An',text:'Tin mới sau khi về cuối',timestamp:1700005000000});
    renderUI();
  });
  assert.equal(await page.locator('.bubble-text').last().textContent(), 'Tin mới sau khi về cuối');
});

test('selected_key hydration guards premature fetch_older and sync_rev re-seeds fetch_history',async()=>{
  await page.reload();await loadFixture();
  const start = actions.length;
  await page.evaluate(()=>{
    const t = state.threads[0];
    state.selected_key = 'zalo:fixture:43'; // backend has not hydrated thread 42 yet
    t.messages = [{id:'preview',sender:'An',text:'Preview only',timestamp:1700005000000}];
    renderUI(true);
  });
  await page.waitForFunction(()=>!suppressHistoryScroll);
  await page.locator('#chatViewport').dispatchEvent('wheel',{deltaY:-120});
  await page.waitForTimeout(80);
  assert.equal(actions.slice(start).filter(a=>a.action==='fetch_older').length, 0);

  // Advancing meta_sync_rev (e.g. E2EE PIN unlock) re-triggers fetch_history
  const reseed = page.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='fetch_history');
  await page.evaluate(()=>{state.meta_sync_rev = 2; renderUI();});
  await reseed;
});

test('Zalo phone-sync banner surfaces stage and triggers retry_zalo_sync',async()=>{
  await page.reload();await loadFixture();
  await page.evaluate(()=>{
    state.zalo_sync = {stage:'failed',message:'Không tải được bản sao Zalo từ điện thoại',reason:'BACKUP_DOWNLOAD',can_retry:true,imported_threads:0,imported_messages:0};
    renderUI();
  });
  assert.equal(await page.locator('#syncBanner').isVisible(), true);
  assert.match(await page.locator('#syncBannerText').textContent(), /Không tải được bản sao Zalo/);
  const retryReq = page.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='retry_zalo_sync');
  await page.locator('#syncRetryBtn').click();
  await retryReq;
  await page.evaluate(()=>{state.zalo_sync = {stage:'ready',message:'Hoàn tất',can_retry:false};renderUI();});
  assert.equal(await page.locator('#syncBanner').isVisible(), false);
});

test('PIN modal auto-focuses input, supports Enter/Esc, blocks background Alt+G, and re-enables on error',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1160,height:760}});
  const reqs = [];
  let failAuth = true;
  await isolated.route('**/api/action', route => {
    const body = route.request().postDataJSON();
    reqs.push(body);
    if (body.action === 'auth_submit' && failAuth) {
      return route.fulfill({json:{ok:false,error:'Không gửi được bước đăng nhập.'}});
    }
    return route.fulfill({json:{ok:true}});
  });
  try {
    await isolated.goto(base);
    await isolated.evaluate(f=>{demoMode=false;state=f;selectedKey='messenger:fixture:42';renderUI(true);}, fixture);
    await isolated.locator('#composeInput').fill('Không được gửi khi mở modal');
    await isolated.locator('#composeInput').focus();
    await isolated.evaluate(()=>{
      state.auth = {open:true,seq:12,platform:'messenger',history:true,instructions:'Nhập PIN',submit_label:'Xác nhận',fields:[{id:'pin',name:'PIN',type:'password',max_length:6,input_mode:'numeric'}]};
      renderUI();
    });
    // Auto-focused PIN input, not composer
    const activeField = await isolated.evaluate(()=>document.activeElement?.getAttribute('data-field-id'));
    assert.equal(activeField, 'pin');

    // Alt+G must be blocked while modal is open
    await isolated.keyboard.press('Alt+g');
    await isolated.waitForTimeout(50);
    assert.equal(reqs.filter(r=>r.action==='send').length, 0);

    // Enter submits form; on API error, button re-enables for retry
    await isolated.keyboard.type('654321');
    await isolated.keyboard.press('Enter');
    await isolated.waitForTimeout(80);
    assert.equal(reqs.filter(r=>r.action==='auth_submit').length, 1);
    assert.equal(await isolated.locator('#authSubmitBtn').isDisabled(), false);

    // Escape triggers auth_cancel
    await isolated.keyboard.press('Escape');
    await isolated.waitForTimeout(60);
    assert.equal(reqs.filter(r=>r.action==='auth_cancel').length, 1);
  } finally {
    await isolated.close();
  }
});

test('failed send restores draft into composer',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1160,height:760}});
  await isolated.route('**/api/action', route => {
    const body = route.request().postDataJSON();
    if (body.action === 'send') return route.fulfill({json:{ok:false,error:'Kênh này chưa kết nối.'}});
    return route.fulfill({json:{ok:true}});
  });
  try {
    await isolated.goto(base);
    await isolated.evaluate(f=>{demoMode=false;state=f;selectedKey='messenger:fixture:42';renderUI(true);}, fixture);
    await isolated.locator('#composeInput').fill('Tin quan trọng cần giữ nháp');
    await isolated.locator('#sendBtn').click();
    await isolated.waitForTimeout(80);
    assert.equal(await isolated.locator('#composeInput').inputValue(), 'Tin quan trọng cần giữ nháp');
  } finally {
    await isolated.close();
  }
});

test('lightbox opens on image click, closes on Escape, and clears img src to free RAM',async()=>{
  await page.reload();await loadFixture();
  const imgData = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=';
  await page.evaluate(src=>{
    state.threads[0].messages[1].attachments = [{kind:'image',url:src,preview_url:src,name:'photo.png'}];
    renderUI(true);
  }, imgData);
  await page.locator('.msg-image').first().click();
  assert.equal(await page.locator('#imgLightbox.open').count(), 1);
  assert.ok((await page.locator('#imgLightboxTarget').getAttribute('src') || '').startsWith('data:image/png'));
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#imgLightbox.open').count(), 0);
  assert.equal(await page.locator('#imgLightboxTarget').getAttribute('src'), null);
});

test('dark mode persists in localStorage, diacritic-insensitive search works, and Zalo group isolates member avatars',async()=>{
  await page.reload();await loadFixture();
  await page.locator('#btnTheme').click();
  assert.equal(await page.evaluate(()=>document.documentElement.getAttribute('data-theme')), 'dark');
  assert.equal(await page.evaluate(()=>localStorage.getItem('chathub_theme')), 'dark');
  await page.reload();
  assert.equal(await page.evaluate(()=>document.documentElement.getAttribute('data-theme')), 'dark');
  // Reset back to light for subsequent tests
  await page.locator('#btnTheme').click();

  await loadFixture();
  await page.locator('#searchInput').fill('binh');
  await page.waitForTimeout(180);
  assert.deepEqual(await page.locator('.thread-title').allTextContents(), ['Bình']);
  await page.locator('#searchClear').click();

  // Zalo group (kind === 1) must NOT copy group avatar_url onto member without sender_avatar, and MUST show sender name
  const photo = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=';
  await page.evaluate(photo=>{
    const z = state.threads[1];
    z.kind = 1;
    z.avatar_url = photo;
    z.messages = [{id:'g1',sender:'Minh',sender_avatar:'',text:'Chào nhóm',own:false,timestamp:Date.parse('2026-11-09T11:00:00+07:00')}];
    selectedKey = threadKey(z);
    renderUI(true);
  }, photo);
  assert.equal(await page.locator('#chatViewport .avatar-img').count(), 0);
  assert.equal(await page.locator('#chatViewport .bubble-sender').textContent(), 'Minh');
});

test('polling sends rev parameter and handles 304 Not Modified without re-parsing',async()=>{
  const isolated = await browser.newPage();
  const seenUrls = [];
  let calls = 0;
  await isolated.route('**/api/state?*', async route => {
    calls++;
    seenUrls.push(route.request().url());
    if (calls === 1) {
      await route.fulfill({status:200, json:{...fixture, rev: 7}});
    } else {
      await route.fulfill({status:304, body:''});
    }
  });
  try {
    await isolated.goto(base + '?token=revtest');
    await isolated.waitForTimeout(900);
    assert.ok(calls >= 2);
    assert.ok(seenUrls[1].includes('rev=7'), `expected rev=7 in ${seenUrls[1]}`);
    assert.equal(await isolated.locator('.thread-title').count(), 2);
  } finally {
    await isolated.close();
  }
});

test('Option 4 left rail filters channels and right info drawer toggles with shared media and files',async()=>{
  await page.reload();await loadFixture();
  const imgData = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=';
  await page.evaluate(src => {
    state.threads[0].messages[1].attachments = [
      { kind: 'image', url: src, preview_url: src, name: 'preview.png' },
      { kind: 'file', url: 'https://example.com/Spec.pdf', name: 'Spec.pdf' }
    ];
    renderUI(true);
  }, imgData);

  // Left rail channel filters
  await page.locator('#tabZalo').click();
  assert.deepEqual(await page.locator('.thread-title').allTextContents(), ['Bình']);
  await page.locator('#tabMeta').click();
  assert.deepEqual(await page.locator('.thread-title').allTextContents(), ['An']);
  await page.locator('#tabAll').click();
  assert.deepEqual(await page.locator('.thread-title').allTextContents(), ['An', 'Bình']);

  // Right info drawer open by default at 1160px with media & file items
  assert.equal(await page.locator('#infoDrawer').isVisible(), true);
  assert.equal(await page.locator('.drawer-media-tile').count(), 1);
  assert.equal(await page.locator('.drawer-file-item').count(), 1);

  // Clicking drawer photo opens gallery Lightbox
  await page.locator('.drawer-media-tile').first().click();
  assert.equal(await page.locator('#imgLightbox.open').count(), 1);
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#imgLightbox.open').count(), 0);

  // Toggle right drawer closed & open
  await page.locator('#btnToggleDrawer').click();
  assert.equal(await page.locator('#infoDrawer').isVisible(), false);
  await page.locator('#btnToggleDrawer').click();
  assert.equal(await page.locator('#infoDrawer').isVisible(), true);
});

test('unified calling UI renders call-log cards, incoming banner, and dedicated in-app call overlay without external popups',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1280,height:800}});
  const reqs = [];
  await isolated.route('**/api/action', route => {
    const body = route.request().postDataJSON();
    reqs.push(body);
    return route.fulfill({json:{ok:true}});
  });
  try {
    await isolated.goto(base);
    await isolated.evaluate(f => {
      demoMode = false;
      state = JSON.parse(JSON.stringify(f));
      state.threads[0].messages.push(
        { id: 'c1', sender: 'An', text: 'Cuộc gọi video nhỡ', own: false, timestamp: Date.parse('2026-11-09T10:05:00+07:00'), call: { mode: 'video', state: 'missed', duration_sec: 0 } },
        { id: 'c2', sender: 'Bạn', text: 'Cuộc gọi thoại', own: true, timestamp: Date.parse('2026-11-09T10:10:00+07:00'), call: { mode: 'audio', state: 'ended', duration_sec: 324 } }
      );
      state.calls = {
        incoming: { platform: 'messenger', account_id: 'fixture', thread_id: '42', call_id: 'call-99', caller: 'An', caller_avatar: '', mode: 'video', timestamp: Date.now() },
        active: null,
        capabilities: {
          messenger: { can_start: true, can_answer_in_app: true, can_reject: true, has_incoming_ring: true },
          zalo: { can_start: true, can_answer_in_app: true, can_reject: false, has_incoming_ring: false }
        }
      };
      selectedKey = 'messenger:fixture:42';
      renderUI(true);
    }, fixture);

    // Call-log cards (missed + 05:24 duration) & zero legacy external fallback banner
    assert.equal(await isolated.locator('#callFallbackBanner').count(), 0);
    assert.equal(await isolated.locator('.call-log-card.missed').count(), 1);
    assert.match(await isolated.locator('.call-log-sub').nth(1).textContent(), /05:24/);
    assert.equal(await isolated.locator('#btnCallAudio').getAttribute('title'), 'Gọi thoại');

    // Incoming call banner: Messenger supports both answer & reject, never shows Zalo PC prompt
    assert.equal(await isolated.locator('#incomingCallBanner').isVisible(), true);
    assert.equal(await isolated.locator('#btnDismissCall').isVisible(), true);
    assert.doesNotMatch(await isolated.locator('#btnAnswerCall').textContent(), /Zalo PC/);
    await isolated.locator('#btnAnswerCall').click();
    await isolated.waitForTimeout(50);
    assert.deepEqual(reqs.at(-1), { action: 'answer_call', call_id: 'call-99' });

    // Dedicated in-app call overlay opens with live controls & status_note
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), true);
    await isolated.evaluate(() => {
      state.calls.incoming = null;
      state.calls.active = {
        platform: 'zalo',
        account_id: 'fixture',
        thread_id: '43',
        title: 'Bình',
        avatar_url: '',
        mode: 'video',
        started_at: Date.now() - 5000,
        state: 'open',
        status_note: 'Phiên gọi trực tiếp trong ChatHub (micro/camera cục bộ).'
      };
      renderUI();
    });
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), true);
    assert.match(await isolated.locator('#inAppCallOverlay .call-peer-name').textContent(), /Bình/);
    assert.match(await isolated.locator('#callStatusNote').textContent(), /ChatHub/);

    // Mute, Speaker, Minimize -> chip restores overlay, Hangup sends end_call & closes overlay
    await isolated.locator('#btnCallMute').click();
    assert.equal(await isolated.locator('#btnCallMute').getAttribute('aria-pressed'), 'true');
    await isolated.locator('#btnCallSpeaker').click();
    assert.equal(await isolated.locator('#btnCallSpeaker').getAttribute('aria-pressed'), 'true');
    await isolated.locator('#btnCallMinimize').click();
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), false);
    assert.match(await isolated.locator('#headerActiveCallChip').textContent(), /Đang gọi/);
    await isolated.locator('#headerActiveCallChip').click();
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), true);

    await isolated.locator('#btnCallHangup').click();
    await isolated.waitForTimeout(60);
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), false);
    assert.deepEqual(reqs.at(-1), { action: 'end_call' });
    assert.equal(reqs.filter(r => r.action === 'send').length, 0, 'calling must never auto-send chat messages');
  } finally {
    await isolated.close();
  }
});

test('1-click login/sync works even with cached threads and right drawer omits sync status card',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1280,height:800}});
  const reqs = [];
  await isolated.route('**/api/action', route => {
    reqs.push(route.request().postDataJSON());
    return route.fulfill({json:{ok:true}});
  });
  try {
    await isolated.goto(base);
    await isolated.evaluate(f => {
      demoMode = false;
      state = JSON.parse(JSON.stringify(f));
      state.meta_state = 0;
      state.zalo_state = 0;
      selectedKey = 'messenger:fixture:42';
      renderUI(true);
    }, fixture);

    // Right drawer must NOT contain "Trạng thái đồng bộ"
    assert.equal(await isolated.locator('#infoDrawer').isVisible(), true);
    assert.doesNotMatch(await isolated.locator('#infoDrawer').textContent(), /Trạng thái đồng bộ/);

    // 1 single click on disconnected rail icons immediately triggers connect (even when cached threads exist)
    await isolated.locator('#tabMeta').click();
    await isolated.waitForTimeout(40);
    assert.ok(reqs.some(r => r.action === 'connect' && r.platform === 'messenger'), '1st click on #tabMeta must connect');
    await isolated.locator('#tabZalo').click();
    await isolated.waitForTimeout(40);
    assert.ok(reqs.some(r => r.action === 'connect' && r.platform === 'zalo'), '1st click on #tabZalo must connect');

    // Settings popover buttons stay stable across renderUI ticks and fire on 1st click
    await isolated.evaluate(() => { state.zalo_state = 2; renderUI(); });
    await isolated.locator('#btnSettings').click();
    assert.equal(await isolated.locator('#settingsPopover').isVisible(), true);
    const sameBtnNode = await isolated.evaluate(() => {
      const beforeBtn = document.querySelector('[data-popover-action="retry_zalo_sync"]');
      renderUI();
      const afterBtn = document.querySelector('[data-popover-action="retry_zalo_sync"]');
      return beforeBtn !== null && beforeBtn === afterBtn;
    });
    assert.equal(sameBtnNode, true, 'renderUI() must not destroy popover buttons between mousedown and mouseup');
    await isolated.locator('[data-popover-action="retry_zalo_sync"]').click();
    await isolated.waitForTimeout(40);
    assert.deepEqual(reqs.at(-1), { action: 'retry_zalo_sync' });
  } finally {
    await isolated.close();
  }
});

test('real presence replaces fake online status and renders typing, last_active_ts, and group members',async()=>{
  await page.reload();await loadFixture();

  // Default fixture has no online flag -> must NOT fake "Đang hoạt động" or green dot
  const defaultSub = await page.locator('#chatHeader .header-sub').textContent();
  assert.doesNotMatch(defaultSub, /Đang hoạt động/);
  assert.equal(await page.locator('#chatHeader .inline-dot.online').count(), 0);
  assert.equal(await page.locator('#infoDrawer .drawer-online-dot').count(), 0);

  // Explicit online: true shows real active status + green dot
  await page.evaluate(() => { state.threads[0].online = true; renderUI(); });
  assert.match(await page.locator('#chatHeader .header-sub').textContent(), /Đang hoạt động/);
  assert.equal(await page.locator('#chatHeader .inline-dot.online').count(), 1);
  assert.equal(await page.locator('#infoDrawer .drawer-online-dot').count(), 1);

  // Offline with last_active_ts shows relative activity without green dot
  await page.evaluate(() => {
    state.threads[0].online = false;
    state.threads[0].last_active_ts = Date.now() - 12 * 60000;
    renderUI();
  });
  assert.match(await page.locator('#chatHeader .header-sub').textContent(), /Hoạt động 12 phút trước/);
  assert.equal(await page.locator('#chatHeader .inline-dot.online').count(), 0);

  // Typing takes priority
  await page.evaluate(() => { state.threads[0].typing = ['An']; renderUI(); });
  assert.match(await page.locator('#chatHeader .header-sub').textContent(), /An đang nhập/);
  assert.equal(await page.locator('#chatHeader .inline-dot.typing').count(), 1);

  // Group chat renders member count in header and Thành viên nhóm section in right drawer
  await page.evaluate(() => {
    const z = state.threads[1];
    z.kind = 1;
    z.title = 'Nhóm Dev ChatHub';
    z.member_count = 3;
    z.members = [
      { id: 'u1', name: 'Trưởng Nhóm A', avatar_url: '', role: 'owner' },
      { id: 'u2', name: 'Thành Viên B', avatar_url: '', role: 'admin' },
      { id: 'u3', name: 'Thành Viên C', avatar_url: '', role: 'member' }
    ];
    selectThread(threadKey(z));
  });
  assert.match(await page.locator('#chatHeader .header-sub').textContent(), /3 thành viên/);
  assert.match(await page.locator('#infoDrawer').textContent(), /Thành viên nhóm/);
  assert.equal(await page.locator('.drawer-member-row').count(), 3);
  assert.match(await page.locator('.drawer-member-role').first().textContent(), /Trưởng nhóm/);
});

test('composer paperclip attaches files, previews chips, and uploads via POST /api/upload',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1280,height:800}});
  const uploads = [];
  await isolated.route('**/api/upload?*', async route => {
    const req = route.request();
    const u = new URL(req.url());
    const buf = req.postDataBuffer();
    uploads.push({
      params: Object.fromEntries(u.searchParams.entries()),
      contentType: req.headers()['content-type'] || '',
      bytes: buf ? buf.length : 0
    });
    await route.fulfill({json:{ok:true, rev: 12, client_id: 'up-1'}});
  });
  await isolated.route('**/api/action', route => route.fulfill({json:{ok:true}}));
  await isolated.route('**/api/state?*', route => route.fulfill({status:304, body:''}));
  try {
    await isolated.goto(base + '?token=uptok');
    await isolated.evaluate(f => {
      demoMode = false;
      state = JSON.parse(JSON.stringify(f));
      selectedKey = 'messenger:fixture:42';
      renderUI(true);
    }, fixture);

    assert.equal(await isolated.locator('#btnAttach').isDisabled(), false);
    const pngBytes = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=', 'base64');
    await isolated.locator('#attachFileInput').setInputFiles([
      { name: 'bao-cao.png', mimeType: 'image/png', buffer: pngBytes },
      { name: 'ghi-chu.txt', mimeType: 'text/plain', buffer: Buffer.from('hello world') }
    ]);

    assert.equal(await isolated.locator('#attachmentTray').isVisible(), true);
    assert.equal(await isolated.locator('.att-chip').count(), 2);
    assert.match(await isolated.locator('.att-chip-name').first().textContent(), /bao-cao\.png/);

    // Remove second chip -> 1 chip remains
    await isolated.locator('.att-chip-remove').nth(1).click();
    assert.equal(await isolated.locator('.att-chip').count(), 1);

    // Add caption and send -> POST /api/upload with exact query params & binary body
    await isolated.locator('#composeInput').fill('Ảnh đính kèm');
    await isolated.locator('#sendBtn').click();
    await isolated.waitForTimeout(120);

    assert.equal(uploads.length, 1);
    assert.equal(uploads[0].params.token, 'uptok');
    assert.equal(uploads[0].params.platform, 'messenger');
    assert.equal(uploads[0].params.account_id, 'fixture');
    assert.equal(uploads[0].params.thread_id, '42');
    assert.equal(uploads[0].params.filename, 'bao-cao.png');
    assert.equal(uploads[0].params.mime, 'image/png');
    assert.equal(uploads[0].params.caption, 'Ảnh đính kèm');
    assert.equal(uploads[0].bytes, pngBytes.length);
    assert.equal(await isolated.locator('#attachmentTray').isVisible(), false);
  } finally {
    await isolated.close();
  }
});

test('filtered Messenger/Zalo virtualized lists render 100% of threads and normalize mixed sec/ms timestamps',async()=>{
  await page.reload();
  await page.evaluate(() => {
    demoMode = false;
    const baseSec = 1760000000; // 10-digit unix seconds
    const threads = [];
    for (let i = 0; i < 150; i++) {
      const isZ = i % 2 === 1;
      // Mix 10-digit seconds and 13-digit milliseconds intentionally
      const ts = i % 3 === 0 ? (baseSec + i * 60) : (baseSec + i * 60) * 1000;
      threads.push({
        platform: isZ ? 'zalo' : 'messenger',
        account_id: 'bulk',
        id: `t-${i}`,
        kind: 0,
        title: `${isZ ? 'Zalo' : 'Meta'} #${String(i).padStart(3, '0')}`,
        timestamp: ts,
        unread_count: 0,
        messages: [
          { id: 'm-new', sender: 'A', text: 'Tin mới', own: false, timestamp: (baseSec + i * 60) },           // 10-digit sec (newer)
          { id: 'm-old', sender: 'A', text: 'Tin cũ', own: false, timestamp: (baseSec + i * 60 - 120) * 1000 } // 13-digit ms (older)
        ]
      });
    }
    state = { meta_state: 2, zalo_state: 2, threads };
    selectedKey = 'zalo:bulk:t-149';
    renderUI(true);
  });

  // All 150 threads: newest (t-149) must be first, messages inside must be oldest -> newest across mixed units
  assert.equal(await page.locator('#threadTotalCount').textContent(), '150');
  assert.equal(await page.locator('.thread-title').first().textContent(), 'Zalo #149');
  assert.deepEqual(await page.locator('.bubble-text').allTextContents(), ['Tin cũ', 'Tin mới']);

  // Scroll all the way to the bottom of the virtualized list and verify the very oldest thread (#000) renders
  await page.evaluate(() => {
    const el = document.getElementById('threadList');
    el.scrollTop = el.scrollHeight;
    el.dispatchEvent(new Event('scroll'));
  });
  await page.waitForTimeout(80);
  const bottomTitles = await page.locator('.thread-title').allTextContents();
  assert.ok(bottomTitles.includes('Meta #000'), `expected Meta #000 at bottom, got: ${bottomTitles.slice(-5)}`);

  // Switching to Messenger filter resets scrollTop to 0 and shows count 75 with Meta #148 at top
  await page.locator('#tabMeta').click();
  assert.equal(await page.locator('#threadTotalCount').textContent(), '75');
  assert.equal(await page.evaluate(() => document.getElementById('threadList').scrollTop), 0);
  assert.equal(await page.locator('.thread-title').first().textContent(), 'Meta #148');

  // Switching to Zalo filter shows count 75 with Zalo #149 at top
  await page.locator('#tabZalo').click();
  assert.equal(await page.locator('#threadTotalCount').textContent(), '75');
  assert.equal(await page.locator('.thread-title').first().textContent(), 'Zalo #149');
});

test('unread badges strictly follow backend unread_count without false 1 badges on synced threads',async()=>{
  await page.reload();
  await page.evaluate(f => {
    demoMode = false;
    state = JSON.parse(JSON.stringify(f));
    state.threads.forEach(t => { t.unread_count = 0; });
    selectedKey = 'messenger:fixture:42';
    reconcileIncomingState(state);
    renderUI(true);
  }, fixture);

  // Simulate new synced historical threads arriving with unread_count: 0 -> MUST NOT invent badge "1"
  await page.evaluate(() => {
    state.threads.push(
      { platform: 'messenger', account_id: 'fixture', id: '99', kind: 15, title: 'Đã Đọc Rồi', unread_count: 0, messages: [{ id: 'r1', sender: 'Đã Đọc Rồi', text: 'Tin cũ đã đọc', own: false, timestamp: Date.now() - 5000 }] },
      { platform: 'zalo', account_id: 'fixture', id: '100', kind: 0, title: 'Zalo Đã Đọc', messages: [{ id: 'r2', sender: 'Zalo Đã Đọc', text: 'Không có trường unread', own: false, timestamp: Date.now() - 4000 }] }
    );
    reconcileIncomingState(state);
    renderUI();
  });
  assert.equal(await page.locator('.unread-badge').count(), 0);
  assert.equal(await page.locator('#railMetaUnread').isVisible(), false);
  assert.equal(await page.locator('#railZaloUnread').isVisible(), false);

  // Backend sets real unread_count -> badges render accurately on rows and left rail, then clear on select
  await page.evaluate(() => {
    state.threads[1].unread_count = 3; // Bình (zalo)
    state.threads[2].unread_count = 2; // Đã Đọc Rồi (messenger)
    reconcileIncomingState(state);
    renderUI();
  });
  assert.equal(await page.locator('.unread-badge').count(), 2);
  assert.equal(await page.locator('#railZaloUnread').textContent(), '3');
  assert.equal(await page.locator('#railMetaUnread').textContent(), '2');

  await page.locator('.thread-item', { hasText: 'Bình' }).click();
  assert.equal(await page.locator('#railZaloUnread').isVisible(), false);
  assert.equal(await page.locator('#railMetaUnread').textContent(), '2');
});

test('broken images cascade through fallbackSrc and /api/media proxy to clean placeholder, and shared files exclude links',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1280,height:800}});
  const proxyUrls = [];
  const validPng = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=', 'base64');
  await isolated.route('https://f-zdn.zdn.vn/**', route => route.fulfill({status:403, body:'forbidden'}));
  await isolated.route('**/api/media?*', route => {
    const u = new URL(route.request().url());
    const target = u.searchParams.get('url') || '';
    proxyUrls.push(target);
    if (target.includes('recoverable.jpg')) {
      return route.fulfill({status:200, contentType:'image/png', body: validPng});
    }
    return route.fulfill({status:502, body:'bad gateway'});
  });
  await isolated.route('**/api/action', route => route.fulfill({json:{ok:true}}));
  await isolated.route('**/api/state?*', route => route.fulfill({status:304, body:''}));
  try {
    await isolated.goto(base + '?token=m5');
    await isolated.evaluate(f => {
      demoMode = false;
      state = JSON.parse(JSON.stringify(f));
      state.threads[0].messages.push({
        id: 'img-test',
        sender: 'An',
        text: 'Ảnh và tài liệu',
        own: false,
        timestamp: Date.parse('2026-11-09T11:30:00+07:00'),
        attachments: [
          { kind: 'image', preview_url: 'https://f-zdn.zdn.vn/bad-thumb.jpg', url: 'https://f-zdn.zdn.vn/recoverable.jpg', name: 'ok.jpg' },
          { kind: 'image', url: 'https://f-zdn.zdn.vn/totally-gone.jpg', name: 'gone.jpg' },
          { kind: 'link', url: 'https://share.gemini.google/aimode/abc123', name: 'https://share.gemini.google/aimode/abc123' },
          { kind: 'file', url: 'https://share.gemini.google/share/xyz999', name: '' },
          { kind: 'file', url: 'https://example.com/BaoCao.pdf', name: 'BaoCao.pdf' }
        ]
      });
      selectedKey = 'messenger:fixture:42';
      renderUI(true);
    }, fixture);

    await isolated.waitForTimeout(350);

    // Proxy must have been retried for external HTTPS CDN URLs
    assert.ok(proxyUrls.some(u => u.includes('recoverable.jpg')), `expected /api/media retry for recoverable.jpg, got ${JSON.stringify(proxyUrls)}`);
    assert.ok(proxyUrls.some(u => u.includes('totally-gone.jpg')), `expected /api/media retry for totally-gone.jpg, got ${JSON.stringify(proxyUrls)}`);

    // Recoverable drawer tile loads cleanly; unrecoverable tile hides broken img and shows clean placeholder
    const tileStates = await isolated.evaluate(() =>
      Array.from(document.querySelectorAll('.drawer-media-tile')).map(tile => {
        const img = tile.querySelector('.drawer-media-img');
        const fb = tile.querySelector('.drawer-media-fallback');
        return {
          broken: tile.classList.contains('broken'),
          imgHidden: getComputedStyle(img).display === 'none',
          fbVisible: getComputedStyle(fb).display !== 'none',
          fbText: fb.textContent.trim()
        };
      })
    );
    assert.equal(tileStates.length, 2);
    assert.equal(tileStates.filter(t => !t.broken && !t.imgHidden).length, 1, '1 tile should recover via /api/media');
    assert.equal(tileStates.filter(t => t.broken && t.imgHidden && t.fbVisible && /Ảnh không khả dụng/.test(t.fbText)).length, 1, '1 tile should cleanly hide img and show placeholder');

    // Shared files in right drawer must exclude Gemini web links and keep only BaoCao.pdf
    assert.equal(await isolated.locator('.drawer-file-item').count(), 1);
    assert.match(await isolated.locator('.drawer-file-name').first().textContent(), /BaoCao\.pdf/);
  } finally {
    await isolated.close();
  }
});

test('switching between 200-thread virtualized Zalo list and 5-thread Messenger list leaves zero spacers or glitches',async()=>{
  await page.reload();
  await page.evaluate(() => {
    demoMode = false;
    const nowMs = Date.now();
    const threads = [];
    for (let i = 0; i < 200; i++) {
      threads.push({
        platform: 'zalo',
        account_id: 'z',
        id: `z-${i}`,
        kind: 0,
        title: `Zalo #${String(i).padStart(3, '0')}`,
        timestamp: nowMs - (200 - i) * 1000,
        unread_count: 0,
        messages: [{ id: `zm-${i}`, sender: 'Z', text: 'hi', own: false, timestamp: nowMs - (200 - i) * 1000 }]
      });
    }
    for (let i = 0; i < 5; i++) {
      threads.push({
        platform: 'messenger',
        account_id: 'm',
        id: `m-${i}`,
        kind: 15,
        title: `Meta #${i}`,
        timestamp: nowMs - (5 - i) * 1000,
        unread_count: 0,
        messages: [{ id: `mm-${i}`, sender: 'M', text: 'hi', own: false, timestamp: nowMs - (5 - i) * 1000 }]
      });
    }
    state = { meta_state: 2, zalo_state: 2, threads };
    selectedKey = 'zalo:z:z-199';
    renderUI(true);
  });

  // Switch to Zalo (200 threads -> virtualized) and scroll deep
  await page.locator('#tabZalo').click();
  assert.equal(await page.locator('#threadTotalCount').textContent(), '200');
  await page.evaluate(() => {
    const el = document.getElementById('threadList');
    el.scrollTop = 9000;
    el.dispatchEvent(new Event('scroll'));
  });
  await page.waitForTimeout(80);
  assert.equal(await page.locator('#threadList [data-render-key="vtop"]').count(), 1);

  // Switch to Messenger (5 threads -> non-virtualized): scrollTop resets to 0, ZERO vtop/vbot spacers, all 5 rows visible
  await page.locator('#tabMeta').click();
  assert.equal(await page.locator('#threadTotalCount').textContent(), '5');
  assert.equal(await page.evaluate(() => document.getElementById('threadList').scrollTop), 0);
  assert.equal(await page.locator('#threadList [data-render-key="vtop"], #threadList [data-render-key="vbot"]').count(), 0);
  assert.equal(await page.locator('.thread-item').count(), 5);
  assert.equal(await page.locator('.thread-title').first().textContent(), 'Meta #4');

  // Switch back to Zalo: scrollTop is 0 and newest Zalo #199 is at the top
  await page.locator('#tabZalo').click();
  assert.equal(await page.evaluate(() => document.getElementById('threadList').scrollTop), 0);
  assert.equal(await page.locator('.thread-title').first().textContent(), 'Zalo #199');
});

test('in-app message notification toast jumps to thread on click and settings toggles persist and send set_notifications',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1280,height:800}});
  const reqs = [];
  await isolated.route('**/api/action', route => {
    reqs.push(route.request().postDataJSON());
    return route.fulfill({json:{ok:true}});
  });
  try {
    await isolated.goto(base);
    // Initial hydration must NOT trigger notification toast
    await isolated.evaluate(f => {
      localStorage.removeItem('chathub_notif_enabled');
      localStorage.removeItem('chathub_sound_enabled');
      initNotificationPrefs();
      demoMode = false;
      state = JSON.parse(JSON.stringify(f));
      selectedKey = 'messenger:fixture:42';
      reconcileIncomingState(state);
      renderUI(true);
    }, fixture);
    assert.equal(await isolated.locator('#msgNotifToast').isVisible(), false);

    // Live incoming message on non-selected Zalo thread triggers floating toast
    await isolated.evaluate(() => {
      state.threads[1].unread_count = 1;
      state.threads[1].messages.push({
        id: 'live-z-99',
        sender: 'Bình',
        text: 'Tin nhắn live mới tinh!',
        own: false,
        timestamp: Date.now()
      });
      reconcileIncomingState(state);
      renderUI();
    });
    assert.equal(await isolated.locator('#msgNotifToast').isVisible(), true);
    assert.match(await isolated.locator('#msgNotifToast').textContent(), /Bình.*Zalo.*Tin nhắn live mới tinh!/s);

    // Clicking toast jumps directly to Bình's conversation and hides toast
    await isolated.locator('#msgNotifToast').click();
    assert.equal(await isolated.locator('#msgNotifToast').isVisible(), false);
    assert.equal(await isolated.evaluate(() => selectedKey), 'zalo:fixture:43');

    // Toggle notifications & sound in settings popover
    await isolated.locator('#btnSettings').click();
    await isolated.locator('#toggleNotifSwitch').click();
    await isolated.waitForTimeout(50);
    assert.equal(await isolated.locator('#toggleNotifSwitch').getAttribute('aria-checked'), 'false');
    assert.ok(reqs.some(r => r.action === 'set_notifications' && r.enabled === false), 'must send set_notifications action');
    assert.equal(await isolated.evaluate(() => localStorage.getItem('chathub_notif_enabled')), '0');

    await isolated.locator('#toggleSoundSwitch').click();
    assert.equal(await isolated.locator('#toggleSoundSwitch').getAttribute('aria-checked'), 'false');
    assert.equal(await isolated.evaluate(() => localStorage.getItem('chathub_sound_enabled')), '0');

    // With notifications disabled, new incoming messages do NOT pop the toast
    await isolated.evaluate(() => {
      state.threads[0].unread_count = 1;
      state.threads[0].messages.push({
        id: 'live-m-100',
        sender: 'An',
        text: 'Không nên hiện toast khi đã tắt',
        own: false,
        timestamp: Date.now()
      });
      reconcileIncomingState(state);
      renderUI();
    });
    assert.equal(await isolated.locator('#msgNotifToast').isVisible(), false);
  } finally {
    await isolated.close();
  }
});

test('in-app call overlay shows Zalo PC escape hatch only for Zalo calls and dispatches call_open_zalo_pc',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1280,height:800}});
  const reqs = [];
  await isolated.route('**/api/action', route => {
    reqs.push(route.request().postDataJSON());
    return route.fulfill({json:{ok:true}});
  });
  try {
    await isolated.goto(base);
    await isolated.evaluate(f => {
      demoMode = false;
      state = JSON.parse(JSON.stringify(f));
      selectedKey = 'messenger:fixture:42';
      state.calls = {
        incoming: null,
        active: { platform: 'messenger', account_id: 'fixture', thread_id: '42', title: 'An', mode: 'audio', started_at: Date.now(), state: 'open' }
      };
      renderUI(true);
    }, fixture);
    assert.equal(await isolated.locator('#btnCallOpenZaloPc').count(), 0, 'Messenger call must not show Zalo PC button');

    await isolated.evaluate(() => {
      state.calls.active = { platform: 'zalo', account_id: 'fixture', thread_id: '43', title: 'Bình', mode: 'audio', started_at: Date.now(), state: 'open', status_note: 'Phiên gọi trong ChatHub' };
      renderUI();
    });
    assert.equal(await isolated.locator('#btnCallOpenZaloPc').isVisible(), true);
    await isolated.locator('#btnCallOpenZaloPc').click();
    await isolated.waitForTimeout(50);
    assert.deepEqual(reqs.at(-1), { action: 'call_open_zalo_pc', thread_id: '43', kind: 0 });
  } finally {
    await isolated.close();
  }
});

test('P2P WebRTC signal messages are masked as Call-Log Cards with zero raw base64 in bubbles or sidebar',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1280,height:800}});
  await isolated.route('**/api/action', route => route.fulfill({json:{ok:true}}));
  try {
    await isolated.goto(base);
    await isolated.evaluate(async f => {
      demoMode = false;
      state = JSON.parse(JSON.stringify(f));
      const offerPayload = await window.encodeCallSignal({ t: 'offer', cid: 'cid-mask-1', m: 'video', sdp: 'v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\n' });
      const answerPayload = await window.encodeCallSignal({ t: 'answer', cid: 'cid-mask-1', m: 'video', sdp: 'v=0\r\no=- 2 2 IN IP4 127.0.0.1\r\n' });
      const hangupPayload = await window.encodeCallSignal({ t: 'hangup', cid: 'cid-mask-1', m: 'video' });
      state.threads[0].snippet = hangupPayload;
      state.threads[0].messages.push(
        { id: 'sig-offer', sender: 'An', text: offerPayload, own: false, timestamp: Date.parse('2026-11-09T11:00:00+07:00') },
        { id: 'sig-answer', sender: 'Bạn', text: answerPayload, own: true, timestamp: Date.parse('2026-11-09T11:01:00+07:00') },
        { id: 'sig-hangup', sender: 'An', text: hangupPayload, own: false, timestamp: Date.parse('2026-11-09T11:02:00+07:00') }
      );
      selectedKey = 'messenger:fixture:42';
      reconcileIncomingState(state);
      renderUI(true);
    }, fixture);
    await isolated.waitForTimeout(150);

    // Zero raw [CHATHUB_CALL:v1: text anywhere in viewport or sidebar
    const vpText = await isolated.locator('#chatViewport').textContent();
    const listText = await isolated.locator('#threadList').textContent();
    assert.doesNotMatch(vpText, /CHATHUB_CALL:v1:/);
    assert.doesNotMatch(listText, /CHATHUB_CALL:v1:/);
    assert.match(listText, /Cuộc gọi P2P ChatHub/);
    // Offer renders as a clean Call-Log Card, while answer/hangup control signals are suppressed
    assert.equal(await isolated.locator('.call-log-card').count(), 1);
    assert.match(await isolated.locator('.call-log-title').first().textContent(), /Cuộc gọi video P2P ChatHub/);
    // Initial hydration of historical offer must NOT ring incoming call banner
    assert.equal(await isolated.locator('#incomingCallBanner').isVisible(), false);
  } finally {
    await isolated.close();
  }
});

test('outgoing P2P call gathers ICE, sends offer via send_call_signal, connects on answer, and hangup sends hangup and stops tracks',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1280,height:800}});
  const reqs = [];
  await isolated.route('**/api/action', route => {
    reqs.push(route.request().postDataJSON());
    return route.fulfill({json:{ok:true}});
  });
  try {
    await isolated.addInitScript(() => {
      window.__stoppedTracks = 0;
      window.__remoteDescSet = null;
      window.__pcClosed = false;
      const makeTrack = (kind) => ({
        kind,
        enabled: true,
        readyState: 'live',
        stop() { this.readyState = 'ended'; window.__stoppedTracks++; }
      });
      Object.defineProperty(navigator, 'mediaDevices', {
        configurable: true,
        value: {
          async getUserMedia(constraints) {
            const tracks = [makeTrack('audio')];
            if (constraints && constraints.video) tracks.push(makeTrack('video'));
            return {
              getTracks: () => tracks,
              getAudioTracks: () => tracks.filter(t => t.kind === 'audio'),
              getVideoTracks: () => tracks.filter(t => t.kind === 'video')
            };
          }
        }
      });
      window.RTCPeerConnection = class MockPC {
        constructor() {
          this.iceGatheringState = 'complete';
          this.connectionState = 'new';
          this.localDescription = null;
          this.remoteDescription = null;
          this._listeners = {};
        }
        addTrack() {}
        addEventListener(ev, fn) { (this._listeners[ev] ||= []).push(fn); }
        removeEventListener() {}
        async createOffer() { return { type: 'offer', sdp: 'v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n' }; }
        async createAnswer() { return { type: 'answer', sdp: 'v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n' }; }
        async setLocalDescription(desc) { this.localDescription = desc; }
        async setRemoteDescription(desc) { this.remoteDescription = desc; window.__remoteDescSet = desc; }
        close() { window.__pcClosed = true; }
      };
    });
    await isolated.goto(base);
    await isolated.evaluate(f => {
      demoMode = false;
      state = JSON.parse(JSON.stringify(f));
      selectedKey = 'zalo:fixture:43';
      reconcileIncomingState(state);
      renderUI(true);
    }, fixture);

    // Normal Call click sends action:'call' with ZERO send_call_signal spam
    await isolated.locator('#btnCallAudio').click();
    await isolated.waitForTimeout(160);
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), true);
    assert.ok(reqs.some(r => r.action === 'call' && r.platform === 'zalo' && r.thread_id === '43'), 'normal call must dispatch action:call');
    assert.equal(reqs.filter(r => r.action === 'send_call_signal').length, 0, 'normal call must NOT auto-send [CHATHUB_CALL:v1:...]');
    assert.equal(await isolated.locator('#btnCallStartP2p').isVisible(), true);

    // Explicit opt-in click on #btnCallStartP2p gathers ICE and sends send_call_signal(offer)
    await isolated.locator('#btnCallStartP2p').click();
    await isolated.waitForTimeout(180);
    assert.equal(await isolated.locator('#btnCallStartP2p').isVisible(), false);
    const offerReq = reqs.find(r => r.action === 'send_call_signal');
    assert.ok(offerReq, 'expected send_call_signal after clicking #btnCallStartP2p');
    assert.equal(offerReq.platform, 'zalo');
    assert.equal(offerReq.thread_id, '43');
    assert.ok(offerReq.payload.startsWith('[CHATHUB_CALL:v1:'));

    const decodedOffer = await isolated.evaluate(p => window.decodeCallSignal(p), offerReq.payload);
    assert.equal(decodedOffer.t, 'offer');
    assert.equal(decodedOffer.m, 'audio');
    assert.ok(decodedOffer.cid);

    // Peer responds with matching answer signal -> sets remote description & shows connected P2P state
    await isolated.evaluate(async (cid) => {
      const ans = await window.encodeCallSignal({ t: 'answer', cid, m: 'audio', sdp: 'v=0\r\nm=audio 9 answer\r\n' });
      state.threads[1].messages.push({ id: 'peer-ans-1', sender: 'Bình', text: ans, own: false, timestamp: Date.now() });
      reconcileIncomingState(state);
      renderUI();
    }, decodedOffer.cid);
    await isolated.waitForTimeout(120);
    assert.equal(await isolated.evaluate(() => window.__remoteDescSet?.type), 'answer');
    assert.match(await isolated.locator('#callStateLabel').textContent(), /Đã kết nối P2P/);

    // Hangup sends hangup signal, closes PC, stops all media tracks, and dispatches end_call
    await isolated.locator('#btnCallHangup').click();
    await isolated.waitForTimeout(150);
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), false);
    assert.equal(await isolated.evaluate(() => window.__pcClosed), true);
    assert.ok(await isolated.evaluate(() => window.__stoppedTracks >= 1), 'expected local media tracks to be stopped');
    const sigReqs = reqs.filter(r => r.action === 'send_call_signal');
    const lastSig = await isolated.evaluate(p => window.decodeCallSignal(p), sigReqs.at(-1).payload);
    assert.equal(lastSig.t, 'hangup');
    assert.equal(lastSig.cid, decodedOffer.cid);
    assert.ok(reqs.some(r => r.action === 'end_call'));
  } finally {
    await isolated.close();
  }
});

test('incoming live P2P offer triggers incomingCallBanner and clicking Answer sends answer signal and opens call overlay',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1280,height:800}});
  const reqs = [];
  await isolated.route('**/api/action', route => {
    reqs.push(route.request().postDataJSON());
    return route.fulfill({json:{ok:true}});
  });
  try {
    await isolated.addInitScript(() => {
      Object.defineProperty(navigator, 'mediaDevices', {
        configurable: true,
        value: {
          async getUserMedia() {
            const track = { kind: 'audio', enabled: true, readyState: 'live', stop() { this.readyState = 'ended'; } };
            return { getTracks: () => [track], getAudioTracks: () => [track], getVideoTracks: () => [] };
          }
        }
      });
      window.RTCPeerConnection = class MockPC {
        constructor() { this.iceGatheringState = 'complete'; this.localDescription = null; }
        addTrack() {}
        addEventListener() {}
        removeEventListener() {}
        async setRemoteDescription(d) { this.remoteDescription = d; }
        async createAnswer() { return { type: 'answer', sdp: 'v=0\r\nm=audio 9 peer-answer\r\n' }; }
        async setLocalDescription(d) { this.localDescription = d; }
        close() {}
      };
    });
    await isolated.goto(base);
    await isolated.evaluate(f => {
      demoMode = false;
      state = JSON.parse(JSON.stringify(f));
      selectedKey = 'messenger:fixture:42';
      reconcileIncomingState(state);
      renderUI(true);
    }, fixture);

    // Live incoming offer arrives from Bình
    await isolated.evaluate(async () => {
      const offer = await window.encodeCallSignal({ t: 'offer', cid: 'in-p2p-77', m: 'audio', sdp: 'v=0\r\nm=audio 9 incoming-offer\r\n' });
      state.threads[1].messages.push({ id: 'live-offer-77', sender: 'Bình', text: offer, own: false, timestamp: Date.now() });
      reconcileIncomingState(state);
      renderUI();
    });
    await isolated.waitForTimeout(150);

    assert.equal(await isolated.locator('#incomingCallBanner').isVisible(), true);
    assert.match(await isolated.locator('#incomingCallBanner').textContent(), /Bình.*P2P ChatHub/s);

    // Click Answer -> opens #inAppCallOverlay and dispatches send_call_signal(answer)
    await isolated.locator('#btnAnswerCall').click();
    await isolated.waitForTimeout(180);
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), true);
    const ansReq = reqs.find(r => r.action === 'send_call_signal');
    assert.ok(ansReq, 'expected send_call_signal(answer)');
    const decodedAns = await isolated.evaluate(p => window.decodeCallSignal(p), ansReq.payload);
    assert.equal(decodedAns.t, 'answer');
    assert.equal(decodedAns.cid, 'in-p2p-77');
    assert.match(await isolated.locator('#callStateLabel').textContent(), /Đã kết nối P2P/);
  } finally {
    await isolated.close();
  }
});
