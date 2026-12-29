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
  server=http.createServer((req,res)=>{
    const file = new URL(req.url, 'http://localhost').pathname;
    if (/^\/brand\/(?:halong\/)?[a-z0-9-]+\.(webp|mp3|woff2)$/.test(file)) {
      const asset = path.join(__dirname, '../assets', file.slice(7));
      if (!fs.existsSync(asset)) {res.writeHead(404);res.end();return;}
      res.setHeader('Content-Type', {'.webp':'image/webp','.mp3':'audio/mpeg','.woff2':'font/woff2'}[path.extname(file)]);
      return fs.createReadStream(asset).pipe(res);
    }
    res.setHeader('Content-Type','text/html; charset=utf-8');
    res.end(fs.readFileSync(path.join(__dirname,'../src/ui.html')));
  });
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  base=`http://127.0.0.1:${server.address().port}`;
  browser=await chromium.launch({executablePath:'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true});
  page=await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1160,height:760}});
  await page.route('**/api/action',route=>{actions.push(route.request().postDataJSON());return route.fulfill({json:{ok:true}});});
  await page.goto(base);
});
after(async()=>{await browser?.close();await new Promise(resolve=>server?.close(resolve));});
async function loadFixture(){await page.evaluate(f=>{demoMode=false;state=f;selectedKey='messenger:fixture:42';renderUI(true);},fixture);}

test('welcome, demo filters, unread clearing, and exit stay local',async()=>{
  const tab=await browser.newPage({viewport:{width:920,height:600}});
  const posts=[];
  await tab.route('**/api/action',route=>{
    posts.push(route.request().postDataJSON());
    return route.fulfill({json:{ok:true}});
  });
  try {
    await tab.goto(base);
    assert.equal(await tab.locator('.arrival-actions button').count(),2);
    assert.equal(await tab.locator('#composerBar').isVisible(),false);
    assert.equal(await tab.locator('.boat:not(.far)').evaluate(el=>getComputedStyle(el).animationName),'sail');
    assert.equal(await tab.locator('.fireflies i').count(),56);
    await tab.locator('.arrival-demo').click();
    assert.equal(await tab.locator('#composerBar').isVisible(),true);
    await tab.locator('[data-list="group"]').click();
    assert.deepEqual(await tab.locator('.thread-title').allTextContents(),['Nhóm thiết kế','Nhà mình']);
    await tab.locator('[data-list="unread"]').click();
    assert.equal(await tab.locator('.thread-item').count(),2);
    await tab.locator('.thread-item').first().click();
    assert.equal(await tab.locator('.thread-item').count(),1);
    await tab.locator('.thread-item').click();
    await tab.locator('[data-sidebar-action="reset"]').click();
    assert.equal(await tab.locator('.thread-item').count(),8);
    await tab.locator('#composeInput').fill('Chỉ trong bản mẫu');
    await tab.locator('#sendBtn').click();
    assert.equal(await tab.locator('.bubble-text').last().textContent(),'Chỉ trong bản mẫu');
    await tab.locator('[data-header-action="exit-demo"]').click();
    assert.equal(await tab.locator('.arrival').isVisible(),true);
    assert.deepEqual(posts,[]);
  } finally { await tab.close(); }
});

test('demo call keeps a single minimize control and releases a capture returned after cancellation',async()=>{
  const tab=await browser.newPage({viewport:{width:1160,height:760},reducedMotion:'reduce'});
  try {
    await tab.goto(base+'/?demo=1');
    await tab.evaluate(()=>{
      Object.defineProperty(navigator.mediaDevices,'getDisplayMedia',{value:()=>new Promise(resolve=>{
        window.finishCapture=()=>resolve({getTracks:()=>[{stop(){window.captureStopped=true}}]});
      })});
      beginTrial('video',true);
    });
    await tab.locator('[data-bay=accept]').click();
    assert.equal(await tab.getByRole('button',{name:/Thu nhỏ/}).count(),1);
    const pip=tab.locator('.stage-pip');
    await pip.press('ArrowLeft');
    assert.ok(await pip.evaluate(el=>el.classList.contains('at-left')));
    await tab.locator('[data-bay=share]').click();
    await tab.locator('#sourcePicker [value=screen]').check();
    await tab.locator('#shareStart').click();
    await tab.locator('#cancelShare').click();
    await tab.evaluate(()=>finishCapture());
    assert.deepEqual(await tab.evaluate(()=>[captureStopped, screenView.srcObject, !!trialCall.share]),[true,null,false]);
    await tab.locator('[data-bay=share]').click();
    await tab.locator('#shareStart').click();
    assert.ok(await tab.locator('#sampleScreen').isVisible());
    assert.ok(await pip.isHidden());
    await tab.locator('[data-bay=compact]').click();
    await tab.locator('[data-mini=stop]').click();
    await tab.locator('[data-mini=return]').click();
    assert.ok(await pip.isVisible());
    await tab.locator('[data-bay=end]').click();
    await tab.locator('[data-bay=dismiss]').click();
    assert.equal(await tab.evaluate(()=>trialCall),null);
  } finally {await tab.close()}
});

test('system and manual motion reduction stop decorative animations, including after reload',async()=>{
  const tab=await browser.newPage({reducedMotion:'reduce'});
  try {
    await tab.goto(base);
    const boat=tab.locator('.boat:not(.far)');
    assert.equal(await boat.evaluate(el=>getComputedStyle(el).animationName),'none');
    await tab.locator('#btnSettings').click();
    assert.equal(await tab.locator('#toggleMotion').isDisabled(),true);
    await tab.emulateMedia({reducedMotion:'no-preference'});
    await tab.locator('#toggleMotion').click();
    await tab.reload();
    assert.equal(await boat.evaluate(el=>getComputedStyle(el).animationName),'none');
    assert.equal(await tab.locator('.fireflies').evaluate(el=>el.getAnimations({subtree:true}).length),0);
    await tab.locator('.arrival-demo').click();
    assert.equal(await tab.locator('#chatViewport').evaluate(el=>el.getAnimations().length),0);
  } finally { await tab.close(); }
});

test('GPU saver defaults on and a saved opt-out takes effect after restart',async()=>{
  const tab=await browser.newPage();
  try {
    await tab.goto(base);
    const toggle=tab.locator('#toggleGpuSaver');
    assert.equal(await toggle.getAttribute('aria-checked'),'true');
    assert.equal(await tab.locator('.boat.far').evaluate(el=>getComputedStyle(el).animationPlayState),'paused');
    await tab.locator('#btnSettings').click();
    await toggle.click();
    assert.equal(await toggle.getAttribute('aria-checked'),'false');
    assert.match(await tab.locator('#gpuSaverNote').textContent(),/Thoát ChatHub/);
    assert.equal(await tab.evaluate(()=>runningGpuSaver),true);
    await tab.reload();
    assert.equal(await tab.evaluate(()=>runningGpuSaver),false);
    assert.equal(await tab.locator('.boat.far').evaluate(el=>getComputedStyle(el).animationPlayState),'running');
  } finally { await tab.close(); }
});

test('wheel batching preserves distance and drops pending input on hide or thread switch',async()=>{
  const tab=await browser.newPage({reducedMotion:'reduce'});
  try {
    await tab.addInitScript(()=>{window.chrome.webview=new EventTarget();});
    await tab.goto(base+'/?demo=1');
    const result=await tab.evaluate(async()=>{
      DEMO_THREADS[0].messages=Array.from({length:80},(_,i)=>({id:String(i),text:'Test '+i,own:true,timestamp:1700000000000+i}));
      renderUI(true);
      const v=chatViewportEl;
      const wait=()=>new Promise(resolve=>setTimeout(resolve,90));
      const wheel=(extra={})=>v.dispatchEvent(new WheelEvent('wheel',{deltaY:-25,cancelable:true,...extra}));
      const visibility=data=>window.chrome.webview.dispatchEvent(new MessageEvent('message',{data}));
      await wait();
      // The scroll height can change as offscreen rows acquire their actual height.
      const distanceFromTail=()=>v.scrollHeight-v.scrollTop-v.clientHeight;
      const initial=distanceFromTail();
      const ignored=[wheel({ctrlKey:true}),wheel({deltaX:50}),wheel({shiftKey:true})];
      for(let i=0;i<6;i++) wheel();
      const immediately=distanceFromTail()-initial;
      await wait();
      const distance=distanceFromTail()-initial;
      wheel();
      visibility('window-hidden');
      const sleeping=document.documentElement.classList.contains('sleeping');
      visibility('window-shown');
      await wait();
      wheel();
      selectedKey=threadKey(DEMO_THREADS[1]);
      await wait();
      return {ignored,immediately,distance,sleeping,hidden:pageHidden(),final:distanceFromTail()-initial};
    });
    assert.deepEqual(result,{ignored:[true,true,true],immediately:0,distance:150,sleeping:true,hidden:false,final:150});
  } finally { await tab.close(); }
});

test('Home counts unread messages without selecting a chat, restores the draft and opens notifications',async()=>{
  const tab=await browser.newPage({reducedMotion:'reduce'});
  const requests=[];
  try {
    await tab.route('**/api/action',route=>{requests.push(route.request().postDataJSON());return route.fulfill({json:{ok:true}});});
    await tab.goto(base+'/?home=1');
    await tab.evaluate(f=>{
      state={...f,profile_name:'<Test & Co>',recent_key:'zalo:fixture:43',selected_key:null};
      state.threads[0].unread_count=3;
      state.threads[1].unread_count=4;
      reconcileIncomingState(state);renderUI(true);
    },fixture);
    assert.equal(await tab.locator('.home-name').textContent(),'<Test & Co>');
    assert.equal(await tab.locator('.home-count').textContent(),'7 tin nhắn chưa đọc');
    assert.equal(await tab.evaluate(()=>selectedKey),null);
    assert.ok(!requests.some(r=>r.action==='select'||r.action==='viewed_messages'));
    await tab.locator('.resume-chat').click();
    assert.equal(await tab.evaluate(()=>selectedKey),'zalo:fixture:43');
    await tab.locator('#composeInput').fill('Bản nháp đang viết');
    await tab.locator('#brandMark').press('Enter');
    assert.equal(await tab.locator('.home-count').textContent(),'3 tin nhắn chưa đọc');
    await tab.locator('.resume-chat').click();
    assert.equal(await tab.locator('#composeInput').inputValue(),'Bản nháp đang viết');
    await tab.locator('#brandMark').click();
    await tab.evaluate(()=>{
      state.live_notifications=[{seq:1,platform:'messenger',account_id:'fixture',thread_id:'42',text:'Hello'}];
      state.threads[0].unread_count++;
      state.profile_name=null;
      state.calls={incoming:{call_id:'in1',platform:'zalo',caller:'Callback',mode:'audio'}};
      reconcileIncomingState(state);renderUI();
    });
    assert.equal(await tab.locator('.home-name').count(),0);
    assert.equal(await tab.locator('.home-count').textContent(),'4 tin nhắn chưa đọc');
    assert.ok(await tab.locator('#incomingCallBanner').isVisible());
    await tab.locator('#msgNotifToast').click({timeout:2500});
    assert.equal(await tab.evaluate(()=>selectedKey),'messenger:fixture:42');
    await tab.locator('#brandMark').click();
    await tab.locator('.home-channel[data-platform=zalo]').click();
    assert.equal(await tab.evaluate(()=>selectedKey),'zalo:fixture:43');
  } finally { await tab.close(); }
});

test('Home keeps the greeting and buttons in place while the account profile loads',async()=>{
  const tab=await browser.newPage({viewport:{width:1164,height:760},reducedMotion:'reduce'});
  try {
    await tab.route('**/api/action',r=>r.fulfill({json:{ok:true}}));
    await tab.goto(base+'/?home=1');
    await tab.evaluate(f=>{
      state={...f,meta_state:1,zalo_state:1,selected_key:null,profile_name:null};
      reconcileIncomingState(state);renderUI(true);
    },fixture);
    const positions=await tab.evaluate(async()=>{
      await document.fonts.ready;
      const measure=()=>['.home-card','.home-card h2','.home-channels','.resume-chat']
        .map(selector=>document.querySelector(selector).getBoundingClientRect().top);
      const before=measure();
      state.profile_name='Tên tài khoản thử';
      state.zalo_state=2;
      state.zalo_sync={stage:'restoring',message:'Đang kiểm tra bản lịch sử Zalo đã lưu trên máy…'};
      reconcileIncomingState(state);renderUI();
      const during=measure();
      state.meta_state=2;state.zalo_sync={stage:'ready'};
      reconcileIncomingState(state);renderUI();
      return [before,during,measure()];
    });
    for (const next of positions.slice(1)) {
      assert.ok(next.every((y,i)=>Math.abs(y-positions[0][i])<=1),JSON.stringify(positions));
    }
    assert.equal(await tab.locator('.home-name').textContent(),'Tên tài khoản thử');
    assert.ok(await tab.locator('#syncBanner').isHidden());
  } finally {await tab.close();}
});

test('long profile names fit the greeting without moving controls across resizes',async()=>{
  const tab=await browser.newPage({reducedMotion:'reduce'});
  try {
    await tab.route('**/api/action',r=>r.fulfill({json:{ok:true}}));
    await tab.goto(base+'/?home=1');
    await tab.evaluate(f=>{
      state={...f,selected_key:null,profile_name:null};
      reconcileIncomingState(state);renderUI(true);
    },fixture);
    for(const width of [1440,840,390]){
      await tab.setViewportSize({width,height:760});
      const positions=await tab.evaluate(async()=>{
        await document.fonts.ready;
        const positions=[];
        for (const name of ['', 'An', 'Nguyễn Thị Hoàng Minh Châu', 'Trần Nguyễn Bảo Ngọc Ánh Tuyết Hà Phương', 'Tên<&"'.repeat(22)]){
          state.profile_name=name;renderUI();
          await new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(done)));
          const slot=document.querySelector('.home-name');
          const card=document.querySelector('.home-card');
          positions.push({
            top:card.querySelector('.home-channels').getBoundingClientRect().top,
            overflow:card.scrollWidth-card.clientWidth,
            intact:!name || (slot.title===name && slot.textContent===name),
            clipped:slot ? slot.firstElementChild.scrollWidth-slot.clientWidth : 0,
            height:slot ? slot.firstElementChild.offsetHeight-slot.offsetHeight : 0,
          });
        }
        return positions;
      });
      positions.forEach((v,i)=>{
        assert.ok(v.intact && Math.abs(v.top-positions[0].top)<=1 && v.overflow<=1 && v.height<=1,JSON.stringify({width,positions}));
        if(i<4) assert.ok(v.clipped<=1,JSON.stringify({width,positions}));
      });
    }
  } finally {await tab.close();}
});

test('long group and sender names keep full tooltips and leave chat actions usable',async()=>{
  const tab=await browser.newPage({viewport:{width:1080,height:690},reducedMotion:'reduce'});
  const name='Nhóm <Ánh & "Hoa"> '+ 'Nguyễn'.repeat(35);
  try {
    await tab.route('**/api/action',r=>r.fulfill({json:{ok:true}}));
    await tab.goto(base);
    await tab.evaluate(({f,name})=>{
      const t=f.threads[1];
      t.title=name;t.kind=1;t.members=[{id:'user',name,role:1}];
      Object.assign(t.messages[0],{sender:name,sender_id:'user'});
      state=f;selectedKey=threadKey(t);drawerUserOverride=true;renderUI(true);
    },{f:fixture,name});
    for (const selector of ['.thread-item.selected','.header-meta h2','.drawer-name','.drawer-member-name','.bubble-sender']){
      assert.equal(await tab.locator(selector).getAttribute('title'),name,selector);
    }
    for (const width of [1080,820,465]){
      await tab.setViewportSize({width,height:690});
      const errors=await tab.evaluate(()=>{
        const overflows=['#infoDrawer','.chat-header','.thread-item.selected','#chatViewport']
          .filter(s=>{const el=document.querySelector(s);return el.scrollWidth>el.clientWidth+1});
        const sender=document.querySelector('.bubble-sender');
        if(sender.clientHeight>24)overflows.push('sender height');
        if(document.querySelector('.header-meta h2').getBoundingClientRect().right>
           document.querySelector('.header-actions').getBoundingClientRect().left+1)overflows.push('header overlap');
        return overflows;
      });
      assert.deepEqual(errors,[],String(width));
    }
  } finally {await tab.close();}
});

test('gallery keeps centered navigation and counts while paging silently across all sections',async()=>{
  const tab=await browser.newPage({viewport:{width:1160,height:630},reducedMotion:'reduce'});
  try{
    await tab.route('**/api/action',r=>r.fulfill({json:{ok:true}}));
    await tab.goto(base);
    await tab.evaluate(f=>{
      const t=f.threads[0];
      t.messages=Array.from({length:120},(_,i)=>({id:String(i+1),sender:'An',timestamp:Date.UTC(2026,11,25)-i*60000,
        attachments:[{kind:'image',index:0,url:'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII='}]}));
      state=f;selectedKey=threadKey(t);drawerUserOverride=true;renderUI(true);
    },fixture);
    for(const [act,label,width] of [['open-gallery','Ảnh & video',1160],['links','Liên kết',900],['files','Tệp',390]]){
      await tab.setViewportSize({width,height:630});
      await tab.locator('[data-drawer-action="'+act+'"]').click();
      await tab.evaluate(()=>{gallerySession.pages=92;renderUI()});
      const head=tab.locator('.drawer-gallery-head');
      assert.equal(await head.locator('h3').textContent(),label);
      assert.doesNotMatch(await head.innerText(),/Đang tìm|trang|lịch sử|Đang tải/i);
      assert.equal(await head.locator('.gallery-count').textContent(),(act==='open-gallery'?120:0)+' mục');
      const geometry=await head.evaluate(el=>{
        const rect=el.getBoundingClientRect(),title=el.querySelector('h3').getBoundingClientRect();
        const list=document.querySelector('.gallery-list');
        list.scrollTop=300;
        return {drift:Math.abs(rect.top-el.getBoundingClientRect().top),offset:Math.abs(title.x+title.width/2-rect.x-rect.width/2),
          extra:el.scrollWidth-el.clientWidth,scroll:list.scrollTop};
      });
      assert.ok(geometry.drift<1 && geometry.offset<1 && geometry.extra<=1,JSON.stringify(geometry));
      if(act==='open-gallery')assert.ok(geometry.scroll>0);
      if(act==='files')await head.getByRole('button',{name:'Đóng'}).click();
      else await head.getByRole('button',{name:'Quay lại'}).click();
    }
    assert.ok(await tab.locator('#infoDrawer').isHidden());
  }finally{await tab.close();}
});

test('Home waits for the correct saved account on startup and updates the scene by hour',async()=>{
  const tab=await browser.newPage({reducedMotion:'reduce'});
  try {
    await tab.route('**/api/action',r=>r.fulfill({json:{ok:true}}));
    await tab.goto(base+'/?home=1');
    await tab.locator('#btnSettings').click();
    await tab.locator('#toggleResumeChat').click();
    await tab.reload();
    const result=await tab.evaluate(f=>{
      const periods=[4,6,10,12,15,17,21].map(h=>timeOfDay(h).sky);
      state={...f,threads:[f.threads[0]],recent_pending:true};
      reconcileIncomingState(state);renderUI();
      const before=selectedKey;
      state={...f,recent_pending:false,recent_key:'zalo:fixture:43'};
      reconcileIncomingState(state);renderUI();
      return {periods,before,selectedKey,onWelcome};
    },fixture);
    assert.deepEqual(result,{periods:['night','sunrise','day','day','day','sunset','night'],before:null,selectedKey:'zalo:fixture:43',onWelcome:false});
  } finally { await tab.close(); }
});

test('the pointer light follows motion in chat and the reduced-rate scenery stops outside Home',async()=>{
  const tab=await browser.newPage({reducedMotion:'no-preference'});
  try {
    await tab.goto(base+'/?home=1&demo=1');
    await tab.mouse.move(112,218);
    await tab.waitForFunction(()=>cursorLight.classList.contains('lit'));
    const start=await tab.locator('#cursorLight').boundingBox();
    await tab.mouse.move(212,218);
    await tab.waitForFunction(x=>cursorLight.getBoundingClientRect().left>x+95,start.x);
    await tab.locator('#brandMark').click();
    await tab.waitForFunction(()=>sceneryTimer && document.querySelector('.boat').getAnimations()[0]?.currentTime>75);
    await tab.locator('.resume-chat').click();
    assert.equal(await tab.evaluate(()=>sceneryTimer),0);
    await tab.emulateMedia({reducedMotion:'reduce'});
    await tab.mouse.move(212,288);
    assert.ok(await tab.locator('#cursorLight').isHidden());
  } finally { await tab.close(); }
});

test('thread and header badges show the Zalo wordmark and Messenger bubble',async()=>{
  await page.reload();await loadFixture();
  assert.equal(await page.locator('.thread-item .plat-badge.zalo svg text').textContent(),'Zalo');
  for(const selector of ['.thread-item','.chat-header']){
    const badge=page.locator(selector+' .plat-badge.meta');
    assert.ok(await badge.isVisible());
    assert.equal(await badge.locator('svg path').getAttribute('d'),await page.locator('#tabMeta svg path').first().getAttribute('d'));
  }
});

test('welcome speaker and music button mute both tracks even during loading',async()=>{
  const tab=await browser.newPage();
  let release;
  const loading=new Promise(resolve=>{release=resolve;});
  await tab.route(/\.mp3(\?|$)/,async route=>{await loading;await route.continue();});
  try {
    await tab.goto(base);
    await tab.waitForFunction(()=>loading.size===2);
    await tab.locator('#bayAudio').click();
    release();
    await tab.waitForFunction(()=>!loading.size);
    assert.deepEqual(await tab.evaluate(()=>[ambienceOn,!!musicNode,!!bayNode]),[false,false,false]);
    assert.equal(await tab.locator('#btnFeedback').getAttribute('aria-pressed'),'false');
    await tab.locator('#btnFeedback').click();
    await tab.waitForFunction(()=>musicNode && bayNode && audioEngine.state==='running');
    await tab.evaluate(()=>{
      window.endedTracks=0;
      for(const node of [musicNode,bayNode])node.addEventListener('ended',()=>window.endedTracks++);
    });
    await tab.locator('#btnFeedback').click();
    await tab.waitForFunction(()=>window.endedTracks===2);
    await tab.locator('#nextSong').click();
    assert.equal(await tab.locator('#bayAudio').getAttribute('aria-pressed'),'false');
    assert.equal(await tab.locator('#bayToggle').getAttribute('aria-checked'),'false');
    await tab.reload();
    assert.deepEqual(await tab.evaluate(()=>[ambienceOn,!!musicNode,!!bayNode,effectsEnabled,soundEnabled]),[false,false,false,true,true]);
    await tab.locator('.arrival-demo').click();
    assert.equal(await tab.locator('#btnFeedback').getAttribute('aria-pressed'),'true');
  } finally {release();await tab.close();}
});

test('interaction volume and mute persist separately from notification audio',async()=>{
  const tab=await browser.newPage();
  try {
    await tab.goto(base);
    await tab.locator('#btnSettings').click();
    await tab.locator('#effectsLevel').press('Home');
    assert.equal(await tab.locator('#toggleEffects').getAttribute('aria-checked'),'false');
    await tab.locator('#effectsLevel').press('ArrowRight');
    assert.equal(await tab.locator('#effectsLevelText').textContent(),'5%');
    await tab.locator('#toggleEffects').click();
    await tab.reload();
    await tab.locator('.arrival-demo').click();
    assert.deepEqual(await tab.evaluate(()=>[effectLevel, effectsEnabled, soundEnabled, effectsBus, !!musicNode]),[5,false,true,null,false]);
    await tab.locator('#btnFeedback').click();
    await tab.waitForFunction(()=>notifAudioCtx?.state==='running');
    const first=await tab.evaluate(()=>lastFeedbackMs);
    await tab.evaluate(()=>{renderUI();renderUI();});
    assert.equal(await tab.evaluate(()=>lastFeedbackMs),first);
    await tab.locator('#btnFeedback').click();
    await tab.locator('#btnTheme').click();
    assert.equal(await tab.evaluate(()=>lastFeedbackMs),first);
    assert.ok(await tab.evaluate(()=>soundEnabled));
  } finally { await tab.close(); }
});

test('settings check and install updates only on request', async()=>{
  const tab=await browser.newPage(), requests=[];
  await tab.route('**/api/action',route=>{
    const body=route.request().postDataJSON();
    if(body.action==='app_update') requests.push(body.op);
    return route.fulfill({json:{ok:true}});
  });
  try {
    await tab.goto(base);
    await tab.evaluate(f=>{demoMode=false;state=f;state.update={current:'v1.0.0'};renderUI()},fixture);
    await tab.locator('#btnSettings').click();
    assert.equal(await tab.locator('[data-render-key="pop-update"] .popover-card-title').textContent(),'ChatHub v1.0.0');
    const button=op=>tab.locator('[data-popover-action="update-'+op+'"]');
    assert.equal(await button('download').count(),0);
    await button('check').click();
    await tab.evaluate(()=>{state.update.latest='1.0.1';renderSettingsPopover()});
    await button('download').click();
    await tab.evaluate(()=>{state.update.ready=true;renderSettingsPopover()});
    await button('restart').click();
    await tab.waitForLoadState('networkidle');
    assert.deepEqual(requests,['check','download','restart']);
  } finally {await tab.close()}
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

test('an older poll cannot undo an acknowledged action', async()=>{
  const isolated=await browser.newPage();
  let rev=1;
  await isolated.route('**/api/state?*',route=>route.fulfill({json:{rev,threads:[]}}));
  await isolated.route('**/api/action',route=>route.fulfill({json:{ok:true,rev:3}}));
  try {
    await isolated.goto(base+'?token=fixture');
    await isolated.waitForFunction(()=>state.rev===1);
    await isolated.evaluate(()=>apiPost({action:'set_notifications',enabled:true},{skipPoll:true}));
    rev=2;
    await isolated.evaluate(()=>pollState());
    assert.equal(await isolated.evaluate(()=>state.rev),1);
    rev=3;
    await isolated.evaluate(()=>pollState());
    await isolated.waitForFunction(()=>state.rev===3);
  } finally { await isolated.close(); }
});

test('revisiting conversations requests the selected message buffer without losing draft',async()=>{
  await page.reload();await loadFixture();
  await page.locator('#composeInput').fill('Bản nháp giữ lại');
  await page.waitForTimeout(50);const start=actions.length;
  await page.evaluate(()=>{selectThread('zalo:fixture:43');selectThread('messenger:fixture:42');});
  await page.waitForTimeout(100);
  assert.deepEqual(actions.slice(start).filter(a=>a.action==='select').map(a=>a.index),[1,0]);
  assert.deepEqual(actions.slice(start).filter(a=>a.action==='select').map(a=>a.key),['zalo:fixture:43','messenger:fixture:42']);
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
test('Messenger PIN opens while connecting on Home and directly from encrypted history',async()=>{
  const tab=await browser.newPage({viewport:{width:920,height:620},reducedMotion:'reduce'});
  const requests=[];
  await tab.route('**/api/action',route=>{
    requests.push(route.request().postDataJSON());
    return route.fulfill({json:{ok:true}});
  });
  try {
    await tab.goto(base);
    await tab.evaluate(()=>{
      state={meta_state:1,meta_has_session:true,threads:[],meta_status:'Đang chờ kết nối mã hóa'};
      renderUI();
    });
    await tab.locator('#btnSettings').click();
    const open=tab.locator('[data-popover-action=restore_history]');
    assert.ok(await open.isVisible());
    assert.match(await tab.locator('#settingsPopoverBody').innerText(),/Đang chờ kết nối mã hóa/);
    const sent=tab.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='restore_history');
    await open.click();await sent;
    await tab.evaluate(()=>{
      state.auth={open:true,history:true,seq:1,platform:'messenger',is_error:true,instructions:'Đang chờ kết nối mã hóa.'};
      renderUI();
    });
    assert.ok(await tab.locator('#authModal').isVisible());
    assert.ok(await tab.locator('#authSubmitBtn').isHidden());
    await tab.evaluate(()=>{
      state.meta_state=2;
      state.auth={open:true,history:true,seq:2,platform:'messenger',submit_label:'Khôi phục lịch sử',
        fields:[{id:'pin',name:'PIN',type:'password',max_length:6,input_mode:'numeric'}]};
      renderUI();
    });
    const boxes=tab.locator('.pin-otp-box');
    assert.equal(await boxes.count(),6);
    assert.ok(await boxes.first().isVisible());
    assert.ok(await boxes.last().isVisible());
    await tab.keyboard.type('01');
    await tab.evaluate(()=>{state.meta_sync_rev=2;renderUI();});
    assert.equal(await tab.locator('[data-field-id=pin]').inputValue(),'01');
    await tab.locator('#authCancelBtn').click();
    await tab.evaluate(f=>{
      state=f;selectedKey=threadKey(f.threads[0]);
      f.threads[0].history={error:'Cần mở bộ nhớ an toàn',pin_required:true};
      renderUI(true);
    },fixture);
    assert.equal(await tab.locator('#historyRetryBtn').innerText(),'Mở PIN');
    const reopen=tab.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='restore_history');
    await tab.locator('#historyRetryBtn').click();await reopen;
    assert.equal(requests.filter(r=>r.action==='restore_history').length,2);
    assert.ok(requests.some(r=>r.action==='auth_cancel'&&r.seq===2));
    assert.ok(!requests.some(r=>r.action==='auth_submit'));
  } finally {await tab.close();}
});

test('PIN dialog masks input, clears submitted PIN and binds submission to dialog sequence',async()=>{
  await loadFixture();
  await page.evaluate(()=>{state.auth={open:true,seq:9,platform:'messenger',history:true,instructions:'PIN giả để kiểm thử',submit_label:'Khôi phục lịch sử',fields:[{id:'pin',name:'PIN',type:'password',max_length:6,input_mode:'numeric'}]};renderUI();});
  const input=page.locator('[data-field-id="pin"]');
  const boxes=page.locator('.pin-otp-box');
  assert.equal(await page.locator('.pin-otp-box[type=password][maxlength="1"]').count(),6);
  await boxes.first().pressSequentially('012345');
  assert.equal(await input.inputValue(),'012345');
  await page.keyboard.press('Backspace');
  assert.equal(await input.inputValue(),'01234');
  await boxes.last().evaluate(el=>{
    const clipboardData=new DataTransfer();
    clipboardData.setData('text/plain','012 345');
    el.dispatchEvent(new ClipboardEvent('paste',{clipboardData,bubbles:true,cancelable:true}));
  });
  assert.equal(await input.inputValue(),'012345');
  await page.locator('.pin-toggle-btn').click();
  assert.equal(await page.locator('.pin-otp-box[type=text]').count(),6);
  await page.locator('.pin-toggle-btn').click();
  assert.equal(await page.locator('.pin-otp-box[type=password]').count(),6);
  const sent=page.waitForRequest(r=>r.url().endsWith('/api/action')&&r.postDataJSON()?.action==='auth_submit');
  await page.locator('#authSubmitBtn').click();await sent;
  assert.equal(await input.inputValue(),'');
  assert.ok(await boxes.evaluateAll(nodes=>nodes.every(box=>!box.value)));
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
test('forward paging keeps advancing through matching timestamps without skipping IDs',async()=>{
  await page.reload();await loadFixture();
  const start=actions.length;
  await page.evaluate(()=>{
    const t=state.threads[0];
    const message=id=>({id,text:id,timestamp:1700000000000});
    t.messages=[message('100')];
    t.history={active:true,loaded:true,has_more:true,messages:[message('9')]};
    loadOlderHistory(true);
    t.history.messages.push(message('10'));
    loadOlderHistory(true);
    loadOlderHistory(true);
  });
  await page.waitForTimeout(100);
  const calls=actions.slice(start).filter(a=>['fetch_older','history_latest'].includes(a.action));
  assert.deepEqual(calls.map(a=>a.reference_id),['9','10']);
  assert.ok(calls.every(a=>a.newer));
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
  await page.locator('.msg-row').first().hover();
  await page.locator('[data-action="copy-msg"]').first().click();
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

test('an open Messenger archive at its live tail scrolls on the next snapshot and plays the alert',async()=>{
  const tab=await browser.newPage({reducedMotion:'reduce'});
  const next=structuredClone(fixture);
  const thread=next.threads[0];
  next.threads=[thread];
  next.rev=1;
  next.selected_key='messenger:fixture:42';
  thread.messages=Array.from({length:35},(_,i)=>({
    id:'old-'+i,timestamp:1700000000000+i*1000,sender:'An',text:'Tin '+i
  }));
  thread.history={active:true,loaded:true,detached_tail:false,messages:[...thread.messages]};
  try {
    await tab.route('**/api/action',r=>r.fulfill({json:{ok:true}}));
    await tab.route('**/api/state?*',r=>r.fulfill({json:next}));
    await tab.goto(base+'/?token=test');
    await tab.waitForFunction(()=>lastStateRev===1 && pinnedToBottom);
    await tab.evaluate(()=>{
      window.chimes=0;
      playMessageChime=()=>{window.chimes++;};
    });
    const incoming={id:'latest',sender:'An',timestamp:1700000035000,text:'Tin đến mới'};
    thread.messages.push(incoming);
    thread.history.messages.push(incoming);
    next.live_notifications=[{seq:1,platform:'messenger',account_id:'fixture',
      thread_id:'42',message_id:incoming.id,sender:incoming.sender,text:incoming.text}];
    next.rev=2;
    await tab.waitForFunction(()=>lastStateRev===2);
    assert.equal(await tab.locator('.bubble-text').last().textContent(),incoming.text);
    assert.ok(await tab.evaluate(()=>chatViewportEl.scrollHeight-chatViewportEl.clientHeight-chatViewportEl.scrollTop<3));
    assert.equal(await tab.evaluate(()=>window.chimes),1);
    assert.ok(await tab.locator('#jumpLatestBtn').isHidden());
  } finally {await tab.close();}
});

test('older saved gallery media appears while the network scan is still pending',async()=>{
  const tab=await browser.newPage({reducedMotion:'reduce'});
  const snapshot={...fixture, rev:1, selected_key:'messenger:fixture:42', threads:[fixture.threads[0]]};
  const items=[{
    id:'saved-gallery',timestamp:1690000000000,text:'https://example.test/archive',
    attachments:[
      {kind:'image',index:0,url:'https://example.test/photo.webp',name:'Ảnh cũ'},
      {kind:'video',index:1,url:'',name:'Video cũ'},
      {kind:'file',index:2,url:'',name:'bao-cao-cu.pdf'}
    ]
  }];
  try {
    await tab.route('**/api/state?*',r=>r.fulfill({json:snapshot}));
    await tab.route('**/api/gallery-cache?*',r=>r.fulfill({json:{items}}));
    await tab.route('https://example.test/photo.webp',r=>r.fulfill({
      contentType:'image/svg+xml',body:'<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"/>'
    }));
    let scanStarted;
    const scan=new Promise(resolve=>{scanStarted=resolve});
    await tab.route('**/api/action',r=>{
      if(r.request().postDataJSON().action==='fetch_media') scanStarted();
      return r.fulfill({json:{ok:true}});
    });
    await tab.goto(base+'/?token=test');
    await tab.locator('[data-drawer-photo-msg="saved-gallery"]').first().waitFor();
    await scan;
    assert.ok(await tab.getByText('bao-cao-cu.pdf',{exact:true}).isVisible());
    assert.ok(await tab.locator('#infoDrawer a[href="https://example.test/archive"]').isVisible());
    assert.equal(await tab.locator('[data-drawer-photo-msg="saved-gallery"]').count(),2);
    assert.ok(await tab.evaluate(()=>!!gallerySession.request));
  } finally {await tab.close();}
});

test('replies preserve drafts, stay in their own thread, and send only text plus the original ID',async()=>{
  const tab=await browser.newPage({reducedMotion:'reduce'});
  const sent=[];
  await tab.route('**/api/action',route=>{
    const body=route.request().postDataJSON();
    if(body.action==='send')sent.push(body);
    return route.fulfill({json:{ok:body.action!=='send'||sent.length!==1}});
  });
  try {
    await tab.goto(base);
    await tab.evaluate(f=>{state=f;selectedKey=threadKey(f.threads[0]);renderUI(true);},fixture);
    const input=tab.locator('#composeInput');
    const preview=tab.locator('#replyPreview');
    const row=tab.locator('[data-msg-id=middle].msg-row');
    const reply=async()=>{await row.hover();await row.locator('[data-action=quote-msg]').click();};
    await input.fill('hehehe');
    await reply();
    assert.equal(await input.inputValue(),'hehehe');
    assert.equal(await preview.locator('span').textContent(),'Tin sáng nay');
    await input.press('Escape');
    assert.ok(await preview.isHidden());
    await reply();
    await tab.locator('#cancelReply').click();
    assert.ok(await preview.isHidden());
    await reply();
    await tab.evaluate(()=>selectThread('zalo:fixture:43'));
    assert.ok(await preview.isHidden());
    await tab.evaluate(()=>selectThread('messenger:fixture:42'));
    assert.ok(await preview.isVisible());
    await tab.locator('#sendBtn').click();
    await tab.waitForFunction(()=>document.getElementById('composeInput').value==='hehehe');
    assert.ok(await preview.isVisible());
    await tab.locator('#sendBtn').click();
    await preview.waitFor({state:'hidden'});
    assert.deepEqual(sent.map(s=>[s.text,s.reply_to]),[['hehehe','middle'],['hehehe','middle']]);
    assert.equal(await input.inputValue(),'');
  } finally {await tab.close();}
});

test('Messenger retries the saved session and enables only the available channel',async()=>{
  const tab=await browser.newPage({viewport:{width:1060,height:700}});
  const sent=[];
  await tab.route('**/api/action',route=>{sent.push(route.request().postDataJSON());return route.fulfill({json:{ok:true}})});
  try {
    await tab.goto(base);
    const checks=await tab.evaluate(f=>{
      state={...f,meta_has_session:true,meta_web_ready:true,meta_encrypted_ready:false};
      selectedKey=threadKey(f.threads[0]);demoMode=false;homeOpen=false;
      renderUI(true);toggleSettingsPopover(true);
      const retry=document.querySelector('[data-popover-action="retry-meta"]');
      const result=[channelReady(f.threads[0]),channelReady({...f.threads[0],kind:1}),!!retry];
      retry?.click();
      state.meta_encrypted_ready=true;
      state.meta_sync_rev=2;
      renderUI(true);
      return [...result,channelReady(f.threads[0])];
    },fixture);
    assert.deepEqual(checks,[false,true,true,true]);
    await tab.waitForTimeout(120);
    assert.equal(sent.filter(a=>a.action==='reconnect_messenger').length,1);
    assert.ok(sent.some(a=>a.action==='fetch_history'&&a.key==='messenger:fixture:42'));
    assert.ok(!sent.some(a=>a.action==='connect'));
  }finally{await tab.close()}
});

for(const platform of ['zalo','messenger'])test('message menu protects ownership, forwards, downloads and recalls on '+platform,async()=>{
  const tab=await browser.newPage({viewport:{width:1024,height:690}});
  const sent=[],uploads=[];
  tab.setDefaultTimeout(4500);
  await tab.route('**/api/action',route=>{sent.push(route.request().postDataJSON());return route.fulfill({json:{ok:true}})});
  await tab.route('**/api/upload?*',route=>{uploads.push(new URL(route.request().url()).searchParams);return route.fulfill({json:{ok:true}})});
  try {
    await tab.goto(base);
    await tab.evaluate(({f,p})=>{
      state=f;
      const src=f.threads[0];
      src.platform=p;
      src.messages[1].attachments=[{kind:'image',name:'ảnh.png',url:'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='}];
      f.threads=[src,{...src,title:'Lan',id:'66',messages:[]},{...src,title:'Khác',id:'55',account_id:'other',messages:[]}];
      selectedKey=threadKey(src);demoMode=false;homeOpen=false;renderUI(true);
    },{f:fixture,p:platform});
    const open=async id=>{
      const row=tab.locator('.msg-row[data-msg-id="'+id+'"]');
      await row.hover();
      await row.locator('[data-action="more-msg"]').click();
      await tab.waitForSelector('#messageMenu:not([hidden])');
    };
    const op=name=>tab.locator('#messageMenu [data-op="'+name+'"]');
    await open('old');
    assert.equal(await op('recall').count(),0);
    const download=tab.waitForEvent('download');
    await op('download').click();
    assert.equal((await download).suggestedFilename(),'ảnh.png');
    await open('old');
    await op('forward').click();
    assert.equal(await tab.locator('#msgTargets button').count(),1);
    await tab.click('#msgTargets button');
    await tab.click('#msgConfirm');
    await tab.waitForTimeout(130);
    assert.equal(uploads[0].get('thread_id'),'66');
    assert.equal(uploads[0].get('forward'),'1');
    await open('middle');
    await op('forward').click();
    await tab.fill('#msgSearch','lan');
    await tab.click('#msgTargets button');
    await tab.click('#msgConfirm');
    await tab.waitForTimeout(70);
    assert.equal(sent.find(a=>a.action==='forward')?.to,platform+':fixture:66');
    assert.equal(await tab.evaluate(()=>selectedKey),platform+':fixture:42');
    await open('new');
    await op('recall').click();
    await tab.click('#msgCancel');
    assert.ok(!sent.some(a=>a.action==='recall_message'));
    await open('new');
    await op('recall').click();
    await tab.click('#msgConfirm');
    await tab.waitForTimeout(70);
    assert.deepEqual(sent.filter(a=>a.action==='recall_message'),[{action:'recall_message',key:platform+':fixture:42',message_id:'new'}]);
    await open('new');
    await tab.evaluate(()=>{state.threads[0].messages[0].text='[Tin nhắn đã được thu hồi]';renderUI(true)});
    assert.equal(await tab.isVisible('#messageMenu'),false);
  } finally {await tab.close()}
});

test('native and older replies render a separate safe quote without changing ordinary text',async()=>{
  await page.reload();await loadFixture();
  await page.evaluate(()=>{
    state.threads[0].messages=[
      {id:'src',sender:'An',text:'hehehe',timestamp:100},
      {id:'legacy',own:true,text:'> hehehe\nhehehe',timestamp:200},
      {id:'normal',own:true,text:'> x\nnguyên văn',timestamp:300},
      {id:'native',own:true,text:'answer',quote:{id:'src'},timestamp:400},
      {id:'remote',sender:'An',text:'ok',quote:{id:'missing',sender:'<b>Test</b>',text:'<img src=x>'},timestamp:500}
    ];
    renderUI(true);
  });
  const row=id=>page.locator('.msg-row[data-msg-id='+id+']');
  for(const id of ['legacy','native']){
    assert.equal(await row(id).locator('.reply-card strong').textContent(),'An');
    assert.equal(await row(id).locator('.reply-card span').textContent(),'hehehe');
    assert.equal(await row(id).locator('.bubble-text').textContent(),id==='legacy'?'hehehe':'answer');
  }
  assert.equal(await row('normal').locator('.reply-card').count(),0);
  assert.equal(await row('normal').locator('.bubble-text').textContent(),'> x\nnguyên văn');
  assert.equal(await row('remote').locator('.reply-card img,.reply-card b').count(),0);
  assert.equal(await row('remote').locator('.reply-card span').textContent(),'<img src=x>');
});

test('long chats preserve the reading position and expose actions on older messages',async()=>{
  const tab=await browser.newPage({viewport:{width:1280,height:780},reducedMotion:'reduce'});
  try {
    await tab.goto(base);
    await tab.evaluate(f=>{
      state=f;
      const thread=state.threads[0];
      selectedKey=threadKey(thread);
      thread.messages=Array.from({length:300},(_,i)=>({
        id:'m'+i,sender:'An',timestamp:1700000000000+i*1000,
        text:i%7?'Tin '+i:'Thử tin nhắn nhiều dòng. '.repeat(16)
      }));
      renderUI(true);
    },fixture);
    const row=tab.locator('.msg-row[data-msg-id=m108]');
    await row.evaluate(el=>el.scrollIntoView({block:'center'}));
    await row.hover();
    const before=await row.boundingBox();
    await tab.evaluate(()=>{
      state.threads[0].messages.push({id:'new',text:'Tin mới',sender:'An',timestamp:1700000300000});
      renderUI();
    });
    await tab.waitForFunction(()=>!suppressHistoryScroll);
    assert.ok(Math.abs((await row.boundingBox()).y-before.y)<=2);
    await row.locator('[data-action=quote-msg]').click();
    assert.equal(await tab.locator('#composeInput').inputValue(),'');
    assert.equal(await tab.locator('#replyPreview span').textContent(),'Tin 108');
    await tab.locator('#jumpLatestBtn').click();
    await tab.waitForFunction(()=>chatViewportEl.scrollHeight-chatViewportEl.clientHeight-chatViewportEl.scrollTop<3);
    assert.equal(await tab.locator('.bubble-text').last().textContent(),'Tin mới');
  } finally {await tab.close()}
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

test('background sync stays in Settings without a loading bar on Home or inside a chat',async()=>{
  const tab=await browser.newPage({reducedMotion:'reduce'});
  await tab.route('**/api/action',route=>route.fulfill({json:{ok:true}}));
  try {
    await tab.goto(base+'/?home=1');
    await tab.evaluate(f=>{
      state={...f,selected_key:null,recent_key:threadKey(f.threads[0])};
      reconcileIncomingState(state);renderUI(true);
    },fixture);
    for(const home of [true,false]){
      if(!home)await tab.locator('.resume-chat').click();
      const stages=await tab.evaluate(()=>{
        return ['preparing','restoring','awaiting_phone','downloading','decoding','publishing'].map(stage=>{
          state.zalo_sync={stage,message:'Tiến trình thử '+stage};
          state.threads[0].history={loading:true};
          reconcileIncomingState(state);renderUI();
          return [document.getElementById('syncBanner').hidden,!!document.getElementById('headerSyncChip'),
            getZaloSyncUiState().active,document.getElementById('historyInfo').textContent.includes('Đang tải')];
        });
      });
      for(const flags of stages)assert.deepEqual(flags,[true,false,true,false]);
      await tab.locator('#btnSettings').click();
      assert.match(await tab.locator('#settingsPopoverBody').innerText(),/Tiến trình thử publishing/);
      await tab.keyboard.press('Escape');
    }
  } finally {await tab.close();}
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
    assert.equal(await isolated.locator('.pin-field .pin-otp-box').first().evaluate(el=>el===document.activeElement),true);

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
  assert.ok(await page.evaluate(()=>document.querySelector('.chat-canvas').getBoundingClientRect().right <= document.querySelector('#infoDrawer').getBoundingClientRect().left));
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

test('profile cover loads and retries in the background without cover controls', async()=>{
  await page.reload();
  const start = actions.length;
  const cover = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=';
  await page.evaluate(f => {
    demoMode = false;
    state = f;
    selectedKey = 'messenger:fixture:42';
    state.threads[0].history = {loading:true};
    state.threads[0].cover_state = 'idle';
    renderUI(true);
  }, fixture);
  await page.waitForFunction(() => profileCoverRequest.attempts === 1 && !profileCoverRequest.pending);
  const requests = actions.slice(start);
  const coverIndex = requests.findIndex(a => a.action === 'fetch_cover' && a.key === 'messenger:fixture:42');
  assert.ok(coverIndex >= 0);
  assert.ok(requests.findIndex(a => a.action === 'fetch_history') > coverIndex);
  const coverBox = page.locator('.drawer-cover');
  assert.equal((await coverBox.innerText()).trim(), '');
  assert.equal(await coverBox.getByRole('button').count(), 1);
  const retry = page.waitForRequest(r => r.url().endsWith('/api/action') && r.postDataJSON()?.action === 'fetch_cover');
  await page.evaluate(() => {
    state.threads[0].cover_state = 'unavailable';
    renderUI();
  });
  assert.equal((await retry).postDataJSON().key, 'messenger:fixture:42');
  assert.equal(await coverBox.getByRole('button').count(), 1);
  await page.evaluate(src => {
    state.threads[0].cover_url = src;
    state.threads[0].cover_state = 'ready';
    renderUI();
  }, cover);
  await page.waitForFunction(() => document.querySelector('.drawer-cover-img')?.naturalWidth > 0);
  assert.equal((await coverBox.innerText()).trim(), '');
});

test('drawer keeps calls and collapse clickable at compact widths and uses the correct friend background',async()=>{
  await page.reload();await loadFixture();
  const photo='data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=';
  try{
    await page.evaluate(src=>{
      state.threads[0].avatar_url=src;
      state.threads[0].title='Tên người dùng '.repeat(12);
      state.threads[1].cover_url=src;
      state.threads[1].avatar_url=src;
      renderUI();
    },photo);
    assert.equal(await page.locator('.drawer-cover-img').count(),0);
    await page.evaluate(src=>{state.threads[0].cover_url=src;renderUI()},photo);
    await page.waitForFunction(()=>document.querySelector('.drawer-cover-img:not(.portrait)')?.naturalWidth>0);
    await page.locator('#btnToggleDrawer').click();
    await page.locator('#btnToggleDrawer').click();
    for(const width of [1168,1060,1024,920,919,904,820,819,768,680,556,420]){
      await page.setViewportSize({width,height:600});
      for(const selector of ['#btnCallAudio','#btnCallVideo','#btnToggleDrawer','.drawer-collapse']){
        const accessible=await page.locator(selector).evaluate(el=>{
          const r=el.getBoundingClientRect();
          return r.width>=28 && r.left>=0 && r.right<=innerWidth && el.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));
        });
        assert.ok(accessible,selector+' at '+width);
      }
      await page.waitForFunction(()=>{
        const drawer=document.getElementById('infoDrawer').getBoundingClientRect();
        const composer=document.getElementById('composerWrap').getBoundingClientRect();
        return drawer.left>=composer.right || drawer.bottom<=composer.top;
      },null,{timeout:1200});
    }
    await page.locator('.drawer-collapse').click();
    assert.equal(await page.locator('#infoDrawer').isVisible(),false);
    await page.evaluate(()=>selectThread('zalo:fixture:43'));
    await page.locator('#btnToggleDrawer').click();
    await page.waitForFunction(()=>document.querySelector('.drawer-cover-img:not(.portrait)')?.naturalWidth>0);
    await page.evaluate(()=>{state.threads[1].cover_url='data:image/png;base64,bad';renderUI()});
    await page.waitForFunction(()=>document.querySelector('.drawer-cover-img.portrait')?.naturalWidth>0);
    await page.locator('#btnToggleDrawer').click();
    assert.equal(await page.locator('#infoDrawer').isVisible(),false);
  }finally{
    await page.setViewportSize({width:1160,height:760});
  }
});

test('typing and outgoing receipts are visible and the privacy switch gates visible incoming messages',async()=>{
  await page.reload();await loadFixture();
  await page.bringToFront();
  const key='messenger:fixture:42';
  await page.evaluate(key=>{
    state.selected_key=key;
    state.hide_read_receipts=true;
    const thread=state.threads[0];
    thread.typing=['An'];
    thread.messages[0].status='Đã xem';
    thread.messages.push({id:'later',own:true,timestamp:thread.messages[0].timestamp+1000,text:'Mới gửi',status:'Đã gửi'});
    renderUI(true);
  },key);
  assert.match(await page.locator('#chatTyping').innerText(),/An đang nhập/);
  assert.deepEqual(await page.locator('.message-receipt').allTextContents(),['Đã xem','Đã gửi']);
  const start=actions.length;
  await page.locator('#btnSettings').click();
  const toggle=page.locator('#toggleHideReadSwitch');
  assert.equal(await toggle.getAttribute('aria-checked'),'true');
  assert.ok(!actions.slice(start).some(a=>a.action==='viewed_messages'));
  await toggle.click();
  await page.waitForFunction(()=>state.hide_read_receipts===false);
  // The renderer marks IDs before fetch reaches the route handler.
  const receipt=page.waitForResponse(r=>r.url().endsWith('/api/action') &&
    r.request().postDataJSON()?.action==='viewed_messages',{timeout:5000});
  await page.locator('#settingsPopoverClose').click();
  await receipt;
  await page.waitForFunction(()=>sentVisibility.ids.size===2);
  assert.deepEqual(actions.slice(start).filter(a=>a.action==='viewed_messages').at(-1),
    {action:'viewed_messages',key,message_ids:['old','middle']});
  await page.locator('#btnSettings').click();
  await toggle.click();
  await page.waitForFunction(()=>state.hide_read_receipts===true);
  await page.locator('#settingsPopoverClose').click();
  await page.evaluate(()=>{
    const t=state.threads[0];
    t.typing=[];
    t.messages.push({id:'private',own:false,timestamp:t.messages.at(-1).timestamp+1000,text:'Hi'});
    renderUI(true);
  });
  assert.equal(await page.locator('#chatTyping').isVisible(),false);
  assert.ok(!actions.slice(start).some(a=>a.message_ids?.includes('private')));
});

test('both platforms restore photos, documents and links without a second gallery scan',async()=>{
  await page.reload(); await loadFixture();
  const start = actions.length;
  for (const [platform, id] of [['messenger','42'],['zalo','43']]) {
    await page.evaluate(({platform,id})=>{
      selectThread(platform+':fixture:'+id);
      state.selected_key=selectedKey;
      renderUI();
    }, {platform,id});
    await page.locator('[data-drawer-action="files"]').click();
    await page.waitForFunction(()=>!!gallerySession.request);
    await page.evaluate(({platform,id})=>{
      state.media_page={platform,account_id:'fixture',thread_id:id,request_id:gallerySession.request,has_more:false,
        items:[{id:'archive-'+id,timestamp:1700000000000,text:'https://example.test/'+id,attachments:[
          {index:0,kind:'image',url:'https://fixture.invalid/'+id+'.jpg'},
          {index:1,kind:'file',name:id+'.pdf',url:'https://example.test/'+id+'.pdf'}]}]};
      renderUI();
    }, {platform,id});
    assert.equal(await page.locator('.drawer-file-name').first().innerText(),id+'.pdf');
    await page.locator('[data-drawer-action="back"]').click();
  }
  for (const [platform, id] of [['messenger','42'],['zalo','43']]) {
    await page.evaluate(key=>selectThread(key),platform+':fixture:'+id);
    assert.equal(await page.locator('.drawer-media-tile').count(),1);
    assert.equal(await page.locator('.drawer-file-item .drawer-file-name').innerText(),id+'.pdf');
    await page.locator('[data-drawer-action="links"]').click();
    assert.equal(await page.locator('.drawer-link-item').getAttribute('href'),'https://example.test/'+id);
    assert.equal(await page.evaluate(()=>gallerySession.done),true);
    await page.locator('[data-drawer-action="back"]').click();
  }
  assert.equal(actions.slice(start).filter(a=>a.action==='fetch_media').length,2);
  await page.evaluate(()=>{state.zalo_generation=2;renderUI()});
  assert.equal(await page.locator('.drawer-link-item').count(),0);
});

test('per-chat mute waits for a matching server update on both channels',async()=>{
  await page.reload(); await loadFixture();
  const start=actions.length;
  for (const [index,key] of ['messenger:fixture:42','zalo:fixture:43'].entries()) {
    await page.evaluate(k=>selectThread(k),key);
    const button=page.locator('[data-drawer-action="mute"]');
    for(const enabled of [true,false]) {
      await button.click();
      assert.equal(await button.isDisabled(),true);
      await page.evaluate(({index,enabled})=>{
        state.threads[index].mute_until=enabled?-1:0;
        renderUI();
      },{index,enabled});
      assert.equal(await button.getAttribute('aria-pressed'),String(enabled));
      assert.equal(await button.isDisabled(),false);
    }
  }
  const changes=actions.slice(start).filter(a=>a.action==='set_thread_mute');
  assert.deepEqual(changes.map(a=>[a.key,a.enabled]),[
    ['messenger:fixture:42',true],['messenger:fixture:42',false],
    ['zalo:fixture:43',true],['zalo:fixture:43',false]]);
});

test('gallery follows empty pages, merges old albums, preserves chat and ignores stale pages after switching',async()=>{
  await page.reload();await loadFixture();
  const requests=()=>actions.slice(start).filter(a=>a.action==='fetch_media');
  const start=actions.length;
  const photo='data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=';
  await page.evaluate(()=>{
    state.threads[0].messages[0].attachments=[{kind:'video',url:'',preview_url:'https://fixture.invalid/poster.jpg'}];
    renderUI();
  });
  const transcript=await page.locator('#chatViewport').textContent();
  await page.locator('#composeInput').fill('Bản nháp');
  const open=page.locator('[data-drawer-action="open-gallery"]');
  await open.click();
  const receive=async (result)=>{
    await page.waitForFunction(()=>!!gallerySession.request);
    await page.evaluate(result=>{
      const t=state.threads.find(t=>threadKey(t)===selectedKey);
      state.media_page={platform:t.platform,account_id:t.account_id,thread_id:t.id,request_id:gallerySession.request,...result};
      renderUI();
    },result);
  };
  await receive({before:Date.UTC(2020,1),cursor:'open:7',has_more:true,items:[]});
  await receive({before:Date.UTC(2015,1),cursor:'open:7:fb',reference_id:'10',has_more:true,items:[
    {id:'10',timestamp:Date.UTC(2015,1),attachments:[{kind:'image',index:2,url:photo},{kind:'video',index:3,url:base+'/clip.webm',preview_url:photo}]},
    {id:'new',timestamp:Date.UTC(2026,10),attachments:[{kind:'video',index:0,url:base+'/clip.webm',preview_url:photo}]}
  ]});
  await receive({has_more:false,items:[
    {id:'10',timestamp:Date.UTC(2015,1),attachments:[{kind:'image',index:2,url:photo}]},
    {id:'1',timestamp:Date.UTC(2009,1),attachments:[{kind:'file',index:0,name:'old.jpg',url:photo}]}
  ]});
  await page.waitForFunction(()=>gallerySession.done);
  assert.equal(requests().length,3);
  assert.equal(requests()[2].reference_id,'10');
  assert.equal(requests()[1].cursor,'open:7');
  assert.equal(await page.locator('.drawer-media-tile').count(),4);
  assert.match(await page.locator('.gallery-list').innerText(),/2009/);
  assert.equal(await page.locator('#chatViewport').textContent(),transcript);
  assert.equal(await page.locator('#composeInput').inputValue(),'Bản nháp');
  await page.locator('[data-drawer-photo-msg="10"][data-drawer-photo-idx="2"]').click();
  assert.equal(await page.locator('#imgLightboxTarget').isVisible(),true);
  await page.locator('#lightboxNextBtn').click();
  assert.equal(await page.locator('#videoLightboxTarget').getAttribute('src'),base+'/clip.webm');
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#videoLightboxTarget').getAttribute('src'),null);
  await page.evaluate(()=>{state.threads[0].messages.push({id:'10',text:'[Tin nhắn đã được thu hồi]'});renderUI()});
  assert.equal(await page.locator('[data-drawer-photo-msg="10"]').count(),0);
  await page.evaluate(()=>{state.meta_sync_rev=1;renderUI()});
  await page.waitForFunction(()=>!!gallerySession.request);
  await page.evaluate(()=>{state.media_page.request_id=gallerySession.request;selectThread('zalo:fixture:43')});
  assert.equal(await page.locator('.drawer-media-tile').count(),0);
  assert.equal(await page.locator('.gallery-list').count(),0);
});

test('Zalo photo retry restores only unavailable images without restarting history',async()=>{
  await page.reload(); await loadFixture();
  const png=Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=','base64');
  let missing=true,goodLoads=0;
  await page.route('**/zalo-test/*',route=>{
    if(route.request().url().endsWith('/ok'))goodLoads++;
    else if(missing) return route.fulfill({status:404,body:''});
    return route.fulfill({status:200,contentType:'image/png',body:png});
  });
  try {
    await page.evaluate(base=>{
      state.threads[1].messages.push(...['ok','missing'].map(id=>({id,sender:'Bình',timestamp:1700000000000,
        attachments:[{kind:'image',url:base+'/zalo-test/'+id}]})));
      selectThread('zalo:fixture:43');
      drawerUserOverride=true;renderUI();
    },base);
    await page.locator('[data-drawer-action="open-gallery"]').click();
    await page.waitForFunction(()=>gallerySession.request);
    await page.evaluate(()=>{
      state.media_page={platform:'zalo',thread_id:'43',account_id:'fixture',request_id:gallerySession.request,has_more:false,items:[]};
      renderUI();
    });
    const retry=page.locator('[data-drawer-action="retry-photos"]');
    await retry.waitFor({timeout:4000});
    assert.equal(await page.locator('.gallery-list .drawer-media-tile').count(),1);
    const start=actions.length,initial=goodLoads;
    missing=false;
    await retry.click();
    await page.waitForFunction(()=>document.querySelector('[data-drawer-photo-msg="missing"] img')?.naturalWidth===1,null,{timeout:4000});
    assert.equal(await page.locator('.gallery-list .drawer-media-tile').count(),2);
    assert.equal(goodLoads,initial);
    assert.equal(actions.slice(start).filter(a=>a.action==='fetch_media').length,0);
  }finally{await page.unroute('**/zalo-test/*');}
});

test('Zalo gallery resumes a failed page, loads past 90 items and plays a local WebM',async()=>{
  await page.reload();
  await loadFixture();
  const clip=await page.evaluate(async()=>{
    const canvas=document.createElement('canvas');
    canvas.width=160;canvas.height=90;
    const stream=canvas.captureStream(15);
    const recorder=new MediaRecorder(stream,{mimeType:'video/webm;codecs=vp8'});
    const data=new Promise(resolve=>recorder.ondataavailable=e=>resolve(e.data));
    recorder.start();
    const ctx=canvas.getContext('2d');
    for(let i=0;i<6;i++){
      ctx.fillStyle=i%2?'red':'blue';ctx.fillRect(0,0,160,90);
      await new Promise(r=>setTimeout(r,80));
    }
    recorder.stop();
    stream.getTracks().forEach(track=>track.stop());
    return Array.from(new Uint8Array(await (await data).arrayBuffer()));
  });
  assert.ok(clip.length>0);
  await page.route('**/test-gallery.webm',route=>route.fulfill({contentType:'video/webm',body:Buffer.from(clip)}));
  try{
    await page.evaluate(()=>{
      selectThread('zalo:fixture:43');
      drawerUserOverride=true;renderUI();
    });
    const start=actions.length;
    await page.locator('[data-drawer-action="open-gallery"]').click();
    const receive=async fields=>{
      await page.waitForFunction(()=>gallerySession.request);
      await page.evaluate(fields=>{
        state.media_page={platform:'zalo',thread_id:'43',account_id:'fixture',request_id:gallerySession.request,...fields};
        renderUI();
      },fields);
    };
    const src='data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=';
    await receive({before:Date.UTC(2019,5),reference_id:'100',has_more:true,items:Array.from({length:95},(_,i)=>({
      id:String(i+100),timestamp:Date.UTC(2019,5)+i,attachments:[{kind:'image',index:0,url:src}]
    }))});
    await receive({error:'Thử lại'});
    assert.equal(await page.locator('.gallery-list .drawer-media-tile').count(),90);
    await page.locator('[data-drawer-action="retry"]').click();
    await receive({has_more:false,items:[{id:'1',timestamp:Date.UTC(2012,5),attachments:[
      {kind:'video',index:0,url:base+'/test-gallery.webm',preview_url:src}
    ]}]});
    const requests=actions.slice(start).filter(a=>a.action==='fetch_media');
    assert.equal(requests.length,3);
    assert.equal(requests[2].reference_id,'100');
    assert.equal(requests[1].before,requests[2].before);
    await page.locator('[data-drawer-action="more"]').click();
    assert.equal(await page.locator('.gallery-list .drawer-media-tile').count(),96);
    await page.locator('[data-drawer-photo-msg="1"]').click();
    await page.waitForFunction(()=>{const v=document.querySelector('#videoLightboxTarget');return v.videoWidth===160 && v.currentTime>0},null,{timeout:4000});
    await page.keyboard.press('Escape');
    await page.locator('[data-drawer-action="back"]').click();
    assert.equal(await page.locator('.drawer-collapse').isVisible(),true);
  }finally{
    await page.unroute('**/test-gallery.webm');
  }
});

test('recalled messages are collapsed, escaped and scoped to the open conversation', async()=>{
  const isolated = await browser.newPage();
  try {
    await isolated.goto(base);
    await isolated.evaluate(f => {
      demoMode = false;
      state = f;
      for (const t of state.threads) t.messages = [
        {id:'r',sender:t.title,text:'[Tin nhắn đã được thu hồi]',recalled_text:'<img src=x> '+t.title,own:false,timestamp:1000},
        {id:'unknown',text:'[Tin nhắn đã được thu hồi]',timestamp:2000}
      ];
    },fixture);
    for (const [key,name] of [['messenger:fixture:42','An'],['zalo:fixture:43','Bình']]) {
      await isolated.evaluate(k=>{selectedKey=k;renderUI(true)},key);
      const details = isolated.locator('#chatViewport details.recall');
      assert.equal(await details.count(),1);
      assert.equal(await details.locator('.bubble-text').isVisible(),false);
      await details.locator('summary').click();
      await isolated.evaluate(()=>{state.threads.forEach(t=>t.messages[1].timestamp+=60000);renderUI(true)});
      assert.equal(await details.locator('.bubble-text').isVisible(),true);
      assert.equal(await details.locator('img').count(),0);
      assert.equal(await details.locator('.bubble-text').textContent(),'<img src=x> '+name);
      await details.locator('summary').click();
      assert.equal(await details.locator('.bubble-text').isVisible(),false);
    }
  } finally { await isolated.close(); }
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

    // Native calls use worker audio. Only WebRTC has a browser speaker control.
    await isolated.locator('#btnCallMute').click();
    assert.equal(await isolated.locator('#btnCallMute').getAttribute('aria-pressed'), 'true');
    assert.equal(await isolated.locator('#btnCallSpeaker').isVisible(), false);
    await isolated.locator('#btnCallMinimize').click();
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), false);
    assert.match(await isolated.locator('#headerActiveCallChip').textContent(), /Đang gọi/);
    await isolated.locator('#headerActiveCallChip').click();
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), true);

    await isolated.locator('#btnCallHangup').click();
    await isolated.waitForTimeout(60);
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), false);
    assert.deepEqual(reqs.at(-1), { action: 'end_call', call_id: '' });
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

    // Updating history alone must not trigger a toast.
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
    assert.equal(await isolated.locator('#msgNotifToast').isVisible(), false);
    await isolated.evaluate(() => {
      const m = state.threads[1].messages.at(-1);
      state.live_notifications = [{seq:1,platform:'zalo',account_id:'fixture',thread_id:'43',message_id:m.id,sender:m.sender,text:m.text}];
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
      const m = state.threads[0].messages.at(-1);
      state.live_notifications.push({seq:2,platform:'messenger',account_id:'fixture',thread_id:'42',message_id:m.id,sender:m.sender,text:m.text});
      reconcileIncomingState(state);
      renderUI();
    });
    assert.equal(await isolated.locator('#msgNotifToast').isVisible(), false);
  } finally {
    await isolated.close();
  }
});

test('call overlay omits the Zalo PC button even when the desktop app is installed',async()=>{
  const isolated = await browser.newPage({timezoneId:'Asia/Ho_Chi_Minh',viewport:{width:1280,height:800}});
  await isolated.route('**/api/action', route => route.fulfill({json:{ok:true}}));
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
    assert.equal(await isolated.locator('#btnCallOpenZaloPc').count(), 0);
    await isolated.evaluate(() => {
      state.calls.active = null;
      renderUI();
      state.calls.zalo_pc = true;
      state.calls.active = { platform: 'zalo', account_id: 'fixture', thread_id: '43', title: 'Bình', mode: 'audio', started_at: Date.now(), state: 'open' };
      renderUI();
    });
    assert.equal(await isolated.locator('#btnCallOpenZaloPc').count(), 0);
    assert.equal(await isolated.getByText('Mở Zalo PC').count(), 0);
    assert.equal(await isolated.locator('#btnCallHangup').isVisible(), true);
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
    assert.equal(await isolated.locator('#btnCallStartP2p').isVisible(), false);
    await isolated.evaluate(() => {
      state.calls = {active:{...getEffectiveActiveCall(),call_id:'native-43'}};
      renderUI();
    });
    assert.equal(await isolated.locator('#btnCallStartP2p').isVisible(), true);

    // Explicit opt-in click on #btnCallStartP2p gathers ICE and sends send_call_signal(offer)
    await isolated.locator('#btnCallStartP2p').click();
    await isolated.waitForTimeout(180);
    assert.equal(await isolated.locator('#btnCallStartP2p').isVisible(), false);
    const offerReq = reqs.find(r => r.action === 'send_call_signal');
    assert.ok(offerReq, 'expected send_call_signal after clicking #btnCallStartP2p');
    const ended = reqs.find(r => r.action === 'end_call');
    assert.equal(ended?.call_id,'native-43');
    assert.ok(reqs.indexOf(ended) < reqs.indexOf(offerReq));
    await isolated.locator('#btnCallSpeaker').click();
    assert.equal(await isolated.locator('#btnCallSpeaker').getAttribute('aria-pressed'), 'true');
    assert.equal(await isolated.locator('#callRemoteAudio').evaluate(el=>el.muted),true);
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

    // P2P hangup must not end a second native call.
    await isolated.locator('#btnCallHangup').click();
    await isolated.waitForTimeout(150);
    assert.equal(await isolated.locator('#inAppCallOverlay').isVisible(), false);
    assert.equal(await isolated.evaluate(() => window.__pcClosed), true);
    assert.ok(await isolated.evaluate(() => window.__stoppedTracks >= 1), 'expected local media tracks to be stopped');
    const sigReqs = reqs.filter(r => r.action === 'send_call_signal');
    const lastSig = await isolated.evaluate(p => window.decodeCallSignal(p), sigReqs.at(-1).payload);
    assert.equal(lastSig.t, 'hangup');
    assert.equal(lastSig.cid, decodedOffer.cid);
    assert.equal(reqs.filter(r => r.action === 'end_call').length,1);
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

test('separate call window preserves controls, hides without ending, and reconnects to the main window',async()=>{
  const win = await browser.newPage({viewport:{width:344,height:284}});
  try {
    const actions = [];
    await win.route('**/api/action', route=>{
      actions.push(route.request().postDataJSON());
      return route.fulfill({json:{ok:true}});
    });
    await win.goto(base+'/?callWindow=1');
    await win.evaluate(()=>{
      state.calls={can_detach:true,window:true,active:{
        platform:'messenger',call_id:'resizable',thread_id:'42',mode:'video',state:'open',
        title:'Tên người gọi rất dài để kiểm tra cửa sổ thu nhỏ',camera_enabled:true,started_at:Date.now()
      }};
      renderUI();
    });
    await win.waitForFunction(()=>callWindowReady);
    assert.equal(await win.locator('.app-shell').isVisible(),false);
    assert.equal(await win.locator('#callLocalMjpeg').isVisible(),false);
    assert.equal(await win.locator('#callVideoPlaceholder').isVisible(),true);
    for (const [width,height] of [[344,284],[620,370],[1280,760]]) {
      await win.setViewportSize({width,height});
      for (const selector of ['#btnCallMute','#btnCallCam','#btnCallScreenShare','#btnCallHangup','[data-call-ctrl="hide"]']) {
        const box = await win.locator(selector).boundingBox();
        assert.ok(box && box.x>=0 && box.y>=0 && box.x+box.width<=width && box.y+box.height<=height,selector+' clipped');
      }
    }
    await win.locator('[data-call-ctrl="hide"]').click();
    await win.locator('[data-call-ctrl="dock"]').click();
    assert.deepEqual(actions.map(a=>a.command),['ready','hide','dock']);
    assert.ok(actions.every(a=>a.action==='call_window' && a.call_id==='resizable'));
    await win.evaluate(()=>{state.calls.active=null;renderUI()});
    assert.equal(await win.locator('#inAppCallOverlay').isVisible(),false);
  } finally {await win.close()}
});

test('Messenger supports separate and reused video senders, preserves portrait resolution and signals hangup', {timeout:55000},async()=>{
  const win = await browser.newPage({viewport:{width:860,height:600}});
  const engine = await browser.newPage();
  try {
    await engine.goto(base);
    await engine.evaluate(()=>{
      window.events=[];
      window.framesByKind={};
      window.frameCounts={remote:0,local:0};
      // In a cloaked WebView2 the idle JPEG callback can stay queued indefinitely.
      HTMLCanvasElement.prototype.toBlob=()=>{};
      window.__chathubCallConfig={mode:'video'};
      window.__chathubCallEvent=raw=>events.push(JSON.parse(raw));
      window.__chathubVideoFrame=raw=>{
        const {kind,b64}=JSON.parse(raw);
        framesByKind[kind]=b64;
        frameCounts[kind]++;
      };
      window.makeVideo=(color,w=160,h=120)=>{
        const canvas=document.createElement('canvas');
        canvas.width=w;
        canvas.height=h;
        const ctx=canvas.getContext('2d');
        const paint=()=>{ctx.fillStyle=color;ctx.fillRect(0,0,w,h)};
        paint();
        setInterval(paint,60);
        return canvas.captureStream(15);
      };
      window.camera=makeVideo('red');
      navigator.mediaDevices.getUserMedia=async()=>camera;
      window.otherSide=new RTCPeerConnection({iceServers:[]});
      const decoy=document.createElement('video');
      decoy.muted=true;decoy.srcObject=makeVideo('black');
      document.body.append(decoy);decoy.play();
    });
    await engine.addScriptTag({path:path.join(__dirname,'../workers/messenger/call_bridge.js')});
    await engine.evaluate(async()=>{
      window.callPeer=new RTCPeerConnection({iceServers:[]});
      const camera=await navigator.mediaDevices.getUserMedia({video:true});
      callPeer.addTrack(camera.getVideoTracks()[0],camera);
      const remote=makeVideo('blue',540,960);
      remote.getVideoTracks()[0].contentHint='detail';
      otherSide.addTrack(remote.getVideoTracks()[0],remote);
      window.phone=document.createElement('video');
      phone.muted=true;
      window.slides=document.createElement('video');
      slides.muted=true;
      otherSide.ontrack=e=>{
        const tile=phone.srcObject?slides:phone;
        tile.srcObject=e.streams[0];tile.play();
      };
      window.present=document.createElement('button');
      present.textContent='Chia sẻ màn hình';
      present.onclick=async()=>{
        if (window.slideSender) {
          callPeer.removeTrack(slideSender);
          window.slideSender=null;
          present.remove();
          return;
        }
        const stream=await navigator.mediaDevices.getDisplayMedia({video:true});
        const presentation=stream.clone();
        window.slideSender=callPeer.addTrack(presentation.getVideoTracks()[0],presentation);
        await callPeer.setLocalDescription(await callPeer.createOffer());
        await otherSide.setRemoteDescription(callPeer.localDescription);
        await otherSide.setLocalDescription(await otherSide.createAnswer());
        await callPeer.setRemoteDescription(otherSide.localDescription);
        present.textContent='Dừng chia sẻ màn hình';
      };
      document.body.append(present);
      callPeer.onicecandidate=e=>{if(e.candidate)otherSide.addIceCandidate(e.candidate)};
      otherSide.onicecandidate=e=>{if(e.candidate)callPeer.addIceCandidate(e.candidate)};
      await callPeer.setLocalDescription(await callPeer.createOffer());
      await otherSide.setRemoteDescription(callPeer.localDescription);
      await otherSide.setLocalDescription(await otherSide.createAnswer());
      await callPeer.setRemoteDescription(otherSide.localDescription);
      window.colorOf=el=>{
        const ctx=document.createElement('canvas').getContext('2d');
        ctx.drawImage(el,0,0,1,1);
        return [...ctx.getImageData(0,0,1,1).data];
      };
    });
    await engine.waitForFunction(()=>framesByKind.local && framesByKind.remote && phone.readyState>=2);
    await engine.waitForFunction(()=>frameCounts.remote>=5 && frameCounts.local>=5);
    const colors=await engine.evaluate(async()=>Promise.all(['local','remote'].map(async kind=>{
      const img=new Image();
      img.src='data:image/jpeg;base64,'+framesByKind[kind];
      await img.decode();
      return colorOf(img);
    })));
    assert.ok(colors[0][0]>220 && colors[0][2]<20,'local camera must be red');
    assert.ok(colors[1][2]>220 && colors[1][0]<20,'remote video must be blue');
    await engine.waitForFunction(async()=>{
      const img=new Image();
      img.src='data:image/jpeg;base64,'+framesByKind.remote;
      await img.decode();
      return img.height===960;
    },null,{timeout:8000});
    const portrait=await engine.evaluate(async()=>{
      const img=new Image();
      img.src='data:image/jpeg;base64,'+framesByKind.remote;
      await img.decode();
      return [img.width,img.height];
    });
    assert.deepEqual(portrait,[540,960]);
    let shareEvents=0;
    await win.route('**/api/action',async route=>{
      const a=route.request().postDataJSON();
      if(a.action==='toggle_call_screen_share') {
        shareEvents++;
        await engine.evaluate(a=>a.enabled ? __chathubBridge.startShare(a.share_id,a.offer,a.via_camera) :
          __chathubBridge.stopShare(a.share_id),a);
      }
      await route.fulfill({json:{ok:true}});
    });
    await win.goto(base+'/?callWindow=1');
    await win.evaluate(()=>{
      state.calls={window:true,can_share_messenger:true,active:{
        platform:'messenger',call_id:'loop',thread_id:'42',mode:'video',state:'open',
        title:'An',started_at:Date.now(),camera_enabled:true,screen_sharing:false
      }};
      navigator.mediaDevices.getDisplayMedia=async options=>{
        window.captureOptions=options;
        const c=document.createElement('canvas');
        c.width=160;c.height=120;
        const ctx=c.getContext('2d');
        ctx.fillStyle='lime';
        setInterval(()=>ctx.fillRect(0,0,160,120),60);
        window.screenTrack=c.captureStream(15).getVideoTracks()[0];
        return new MediaStream([screenTrack]);
      };
      renderUI();
    });
    await win.locator('#btnCallScreenShare').click();
    await engine.waitForFunction(()=>events.some(e=>e.kind==='share' && e.answer),null,{timeout:8000});
    assert.deepEqual(await win.evaluate(()=>[captureOptions.video.cursor,captureOptions.video.resizeMode]),['always','none']);
    const answer=await engine.evaluate(()=>events.find(e=>e.answer));
    await win.evaluate(answer=>{state.share=answer;renderUI()},answer);
    await engine.waitForFunction(()=>events.some(e=>e.sharing) && slides.readyState>=2 &&
      colorOf(slides)[1]>210 && colorOf(phone)[0]>210,null,{timeout:10000});
    assert.equal(await engine.evaluate(()=>callPeer.getSenders().some(s=>s.track===camera.getVideoTracks()[0])),true);
    await engine.evaluate(()=>__chathubBridge.setCamera(false));
    await engine.waitForFunction(()=>colorOf(phone)[0]<20 && colorOf(slides)[1]>210);
    await engine.evaluate(()=>__chathubBridge.setCamera(true));
    await engine.waitForFunction(()=>colorOf(phone)[0]>210 && colorOf(slides)[1]>210);
    await win.evaluate(()=>{state.calls.active.screen_sharing=true;renderUI()});
    assert.equal(await win.locator('#callScreenPreview').isVisible(),true);
    assert.equal(await win.locator('#btnCallCam').isEnabled(),true);
    assert.equal(await win.locator('[data-call-ctrl="screen-focus"]').count(),0);
    await win.locator('#callScreenPreview').dblclick();
    assert.equal(await win.evaluate(()=>screenTrack.readyState),'live');
    assert.ok(await engine.evaluate(()=>colorOf(phone)[0]>210 && colorOf(slides)[1]>210));
    await win.keyboard.press('Escape');
    assert.equal(await win.locator('.screen-focus').count(),0);
    await win.locator('#btnCallScreenShare').click();
    await engine.waitForFunction(()=>events.some(e=>e.sharing===false) && colorOf(phone)[0]>210);
    assert.equal(await win.evaluate(()=>screenTrack.readyState),'ended');
    assert.equal(shareEvents,2);
    await win.evaluate(()=>{state.calls.active.screen_sharing=false;state.share=null;renderUI()});
    // Messenger can put the selected display on its existing video sender.
    // The old bridge stopped a working stream after 80 polls in this case.
    await engine.evaluate(()=>{
      window.videoSender=callPeer.getSenders().find(s=>s.track===camera.getVideoTracks()[0]);
      present.textContent='Chia sẻ màn hình';
      present.onclick=async()=>{
        if (present.textContent.startsWith('Dừng')) {
          present.textContent='Chia sẻ màn hình';
          return;
        }
        const stream=await navigator.mediaDevices.getDisplayMedia({video:true});
        const display=stream.getVideoTracks()[0].clone();
        await videoSender.replaceTrack(display);
        present.textContent='Dừng chia sẻ màn hình';
      };
      document.body.append(present);
    });
    await win.locator('#btnCallScreenShare').click();
    await engine.waitForFunction(()=>events.filter(e=>e.answer).length===2);
    const reused=await engine.evaluate(()=>events.filter(e=>e.answer).at(-1));
    await win.evaluate(answer=>{state.share=answer;renderUI()},reused);
    await engine.waitForFunction(()=>colorOf(phone)[1]>210);
    await engine.waitForFunction(id=>events.some(e=>e.id===id && typeof e.sharing==='boolean'),reused.id,{timeout:11000});
    const published=await engine.evaluate(id=>events.find(e=>e.id===id && typeof e.sharing==='boolean'),reused.id);
    assert.equal(published.sharing,true,published.detail);
    assert.equal(published.via_camera,true);
    await win.evaluate(e=>{state.share.via_camera=e.via_camera;state.calls.active.screen_sharing=e.sharing;renderUI()},published);
    assert.equal(await win.locator('#btnCallCam').isEnabled(),false);
    assert.match(await win.locator('#callScreenTitle').textContent(),/thay camera/);
    await win.waitForTimeout(9000);
    assert.ok(await engine.evaluate(()=>colorOf(phone)[1]>210 && videoSender.track.readyState==='live'));
    await win.locator('#btnCallScreenShare').click();
    assert.equal(await win.locator('#callScreenShareStage').isVisible(),false);
    await engine.waitForFunction(id=>events.some(e=>e.id===id && e.sharing===false) &&
      videoSender.track===camera.getVideoTracks()[0] && colorOf(phone)[0]>210,reused.id,{timeout:5000});
    assert.equal(await win.evaluate(()=>screenTrack.readyState),'ended');
    await win.evaluate(()=>{state.calls.active.screen_sharing=false;state.share=null;renderUI()});
    // A processed presentation has a different track identity. Its native stop
    // action owns camera restoration.
    await engine.evaluate(()=>{
      present.onclick=async()=>{
        if (present.textContent.startsWith('Dừng')) {
          clearInterval(window.paintScreen);
          processed.stop();
          present.textContent='Chia sẻ màn hình';
          await videoSender.replaceTrack(camera.getVideoTracks()[0]);
          return;
        }
        const input=document.createElement('video');
        input.muted=true;
        input.srcObject=await navigator.mediaDevices.getDisplayMedia({video:true});
        await input.play();
        const canvas=document.createElement('canvas');
        canvas.width=160;canvas.height=120;
        const ctx=canvas.getContext('2d');
        window.paintScreen=setInterval(()=>ctx.drawImage(input,0,0,160,120),60);
        window.processed=canvas.captureStream(15).getVideoTracks()[0];
        await videoSender.replaceTrack(processed);
        present.textContent='Dừng chia sẻ màn hình';
      };
    });
    await win.locator('#btnCallScreenShare').click();
    await engine.waitForFunction(()=>events.filter(e=>e.answer).length===3);
    const mixed=await engine.evaluate(()=>events.filter(e=>e.answer).at(-1));
    await win.evaluate(answer=>{state.share=answer;renderUI()},mixed);
    await engine.waitForFunction(id=>events.some(e=>e.id===id && e.sharing && e.via_camera) &&
      colorOf(phone)[1]>210,mixed.id,{timeout:6000});
    await win.evaluate(()=>screenTrack.dispatchEvent(new Event('ended')));
    await engine.waitForFunction(id=>events.some(e=>e.id===id && e.sharing===false) &&
      videoSender.track===camera.getVideoTracks()[0] && colorOf(phone)[0]>210,mixed.id,{timeout:5000});
    assert.equal(await win.evaluate(()=>screenTrack.readyState),'ended');
    await win.evaluate(()=>{state.share=null;renderUI()});
    // Even a stop button and advancing camera frames are insufficient if only
    // the unmodified webcam is being sent.
    await engine.evaluate(()=>{
      present.textContent='Chia sẻ màn hình';
      present.onclick=async()=>{
        if (present.textContent.startsWith('Dừng')) {
          present.textContent='Chia sẻ màn hình';
          return;
        }
        window.unpublished=await navigator.mediaDevices.getDisplayMedia({video:true});
        present.textContent='Dừng chia sẻ màn hình';
      };
      document.body.append(present);
    });
    await win.locator('#btnCallScreenShare').click();
    await engine.waitForFunction(()=>events.filter(e=>e.answer).length===4);
    const second=await engine.evaluate(()=>events.filter(e=>e.answer).at(-1));
    await win.evaluate(answer=>{state.share=answer;renderUI()},second);
    await engine.waitForFunction(id=>events.some(e=>e.id===id && e.sharing===false &&
      e.detail.includes('chưa phát màn hình')),second.id,{timeout:11000});
    assert.equal(await engine.evaluate(()=>unpublished.getVideoTracks()[0].readyState),'ended');
    assert.ok(await engine.evaluate(()=>colorOf(phone)[0]>210));
    await win.evaluate(id=>{state.share={id:'',ended_id:id,error:'Unavailable'};renderUI()},second.id);
    assert.equal(await win.evaluate(()=>screenTrack.readyState),'ended');
    await win.locator('[data-call-ctrl="screen-via-camera"]').click();
    await engine.waitForFunction(()=>events.filter(e=>e.answer).length===5);
    // A poll can deliver the previous attempt's error before the new SDP answer.
    await win.evaluate(()=>renderUI());
    assert.equal(await win.evaluate(()=>screenTrack.readyState),'live');
    const retry=await engine.evaluate(()=>events.filter(e=>e.answer).at(-1));
    await win.evaluate(answer=>{state.share=answer;renderUI()},retry);
    await engine.waitForFunction(id=>events.some(e=>e.id===id && e.sharing) && colorOf(phone)[1]>210,
      retry.id,{timeout:6000});
    await win.evaluate(()=>{state.calls.active.screen_sharing=true;renderUI()});
    assert.equal(await win.locator('#btnCallCam').isEnabled(),false);
    assert.match(await win.locator('#callScreenTitle').textContent(),/thay camera/);
    await win.locator('#btnCallScreenShare').click();
    await engine.waitForFunction(id=>events.some(e=>e.id===id && e.sharing===false) &&
      colorOf(phone)[0]>210 && callPeer.getSenders().some(s=>s.track===camera.getVideoTracks()[0]),retry.id);
    assert.equal(await win.evaluate(()=>screenTrack.readyState),'ended');
    const ended=await engine.evaluate(async()=>{
      const end=document.createElement('button');
      end.setAttribute('aria-label','Kết thúc cuộc gọi (Alt + E)');
      document.body.append(end);
      let signalled=false;
      end.onclick=()=>setTimeout(()=>{signalled=callPeer.connectionState==='connected';end.remove()},100);
      await __chathubBridge.hangup();
      return {signalled,closed:callPeer.connectionState,stopped:camera.getVideoTracks()[0].readyState};
    });
    assert.deepEqual(ended,{signalled:true,closed:'closed',stopped:'ended'});
  } finally { await win.close();await engine.close() }
});

test('Messenger incoming dialog waits for manual answer, handles cancel and never redials',async()=>{
  const tab=await browser.newPage();
  try {
    await tab.route('https://www.facebook.com/**',r=>r.fulfill({contentType:'text/html',body:'<button>Voice call</button><button>Accept</button>'}));
    await tab.goto('https://www.facebook.com/');
    await tab.evaluate(()=>{
      window.events=[];
      window.clicks=[];
      window.__chathubCallConfig={listening:true};
      window.__chathubCallEvent=s=>events.push(JSON.parse(s));
      document.addEventListener('click',e=>clicks.push(e.target.innerText));
      window.showRing=()=>{
        const box=document.createElement('div');
        box.role='dialog';
        box.innerHTML='<h2>Minh</h2><p>Cuộc gọi video đến</p><div><button>Từ chối</button><button>Nhận cuộc gọi</button></div>';
        document.body.append(box);
      };
    });
    await tab.addScriptTag({path:path.join(__dirname,'../workers/messenger/call_bridge.js')});
    await tab.evaluate(()=>showRing());
    await tab.waitForFunction(()=>events.some(e=>e.kind==='ring'));
    const first=await tab.evaluate(()=>events.find(e=>e.kind==='ring'));
    assert.equal(first.caller,'Minh');
    assert.equal(first.video,true);
    await tab.evaluate(()=>document.querySelector('[role=dialog]').remove());
    await tab.waitForFunction(id=>events.some(e=>e.kind==='ring_end' && e.id===id),first.id);
    await tab.evaluate(()=>showRing());
    await tab.waitForFunction(()=>events.filter(e=>e.kind==='ring').length===2);
    await tab.evaluate(id=>__chathubBridge.respond(id,true),first.id);
    assert.deepEqual(await tab.evaluate(()=>clicks),[]);
    await tab.evaluate(()=>__chathubBridge.respond(events.filter(e=>e.kind==='ring').at(-1).id,true));
    assert.deepEqual(await tab.evaluate(()=>clicks),['Nhận cuộc gọi']);
    assert.equal(await tab.evaluate(()=>events.at(-1).state),'connecting');
  } finally {await tab.close()}
});

test('Zalo hides the local camera during sharing and restores it when sharing stops',async()=>{
  const win=await browser.newPage();
  try {
    await win.route('**/api/action',r=>r.fulfill({json:{ok:true}}));
    await win.route('**/tile/*',r=>r.fulfill({contentType:'image/svg+xml',body:'<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360"><rect width="640" height="360" fill="blue"/></svg>'}));
    await win.goto(base+'/?callWindow=1');
    await win.evaluate(()=>{
      state.calls={window:true,zalo_pc:true,active:{
        platform:'zalo',call_id:'z-screen',thread_id:'42',mode:'video',state:'open',title:'Minh',started_at:Date.now(),
        status_note:'video source updated',
        camera_enabled:true,screen_sharing:true,local_video_url:location.origin+'/tile/camera',
        screen_video_url:location.origin+'/tile/display',remote_video_url:location.origin+'/tile/phone'
      }};
      renderUI();
    });
    await win.waitForFunction(()=>['callScreenMjpeg','callRemoteMjpeg'].every(id=>!document.getElementById(id).hidden));
    assert.equal(await win.locator('#callLocalMjpeg').isHidden(),true);
    assert.equal(await win.locator('#callLocalMjpeg').getAttribute('src'),null);
    assert.equal(await win.locator('#btnCallCam').isDisabled(),true);
    assert.equal(await win.locator('#btnCallOpenZaloPc').count(),0);
    for(const [width,height] of [[344,284],[660,460],[661,461],[960,540],[1100,640],[1280,760],[1917,991]]) {
      await win.setViewportSize({width,height});
      for (const [selector,source] of [['#callRemoteMjpeg','phone'],['#callScreenMjpeg','display']]) {
        assert.equal(await win.locator(selector).getAttribute('src'),base+'/tile/'+source);
        const box=await win.locator(selector).boundingBox();
        assert.ok(box && box.width>0 && box.height>0 && box.x>=0 && box.y>=0 && box.x+box.width<=width && box.y+box.height<=height,selector+' clipped');
      }
      const screen=await win.locator('#callScreenMjpeg').boundingBox();
      const remote=await win.locator('#callRemoteMjpeg').boundingBox();
      assert.ok(screen.y+screen.height<=remote.y);
      assert.equal(screen.width,width);
      assert.ok(screen.height>=height-(width>=1100 ? 82 : 102));
      assert.equal(await win.locator('#callScreenMjpeg').evaluate(el=>getComputedStyle(el).objectFit),'contain');
      assert.equal(await win.locator('#callStatusNote').isVisible(),false);
      for(const ctrl of ['screen-focus','screen-pick','hangup','hide','cam','mute','screen-share']) {
        const target=win.locator('[data-call-ctrl="'+ctrl+'"]');
        const button=await target.boundingBox();
        assert.ok(button && button.x>=0 && button.x+button.width<=width && button.y+button.height<=height,ctrl);
        assert.ok(button.y+button.height<=remote.y || button.x>=remote.x+remote.width ||
          button.x+button.width<=remote.x,ctrl+' overlaps camera at '+width);
      }
    }
    await win.evaluate(()=>{window.originalCamera=document.getElementById('callLocalMjpeg')});
    await win.locator('[data-call-ctrl="screen-focus"]').click();
    await win.evaluate(()=>renderUI());
    assert.deepEqual(await win.locator('#callScreenMjpeg').boundingBox(),{x:0,y:0,width:1917,height:991});
    assert.equal(await win.locator('#callVideoWrap').isVisible(),true);
    assert.equal(await win.evaluate(()=>originalCamera===document.getElementById('callLocalMjpeg') && state.calls.active.camera_enabled),true);
    await win.waitForFunction(()=>getComputedStyle(document.querySelector('.call-topbar')).opacity==='0',null,{timeout:4000});
    const cameras=win.locator('#callVideoWrap');
    const start=await cameras.boundingBox();
    assert.ok(start.x>1500 && start.y<100);
    await win.mouse.move(start.x+20,start.y+20);
    await win.mouse.down();
    await win.mouse.move(start.x-80,start.y+80,{steps:4});
    const dragging=await cameras.boundingBox();
    assert.ok(Math.abs(dragging.x-start.x+100)<2 && Math.abs(dragging.y-start.y-60)<2);
    await win.mouse.move(50,900,{steps:5});
    await win.mouse.up();
    await cameras.evaluate(tile=>Promise.all(tile.getAnimations().map(a=>a.finished)));
    const moved=await cameras.boundingBox();
    assert.ok(moved.x<20 && moved.y>600);
    assert.ok(await win.locator('#callRemoteMjpeg').isVisible());
    assert.ok(await win.locator('#callLocalMjpeg').isHidden());
    await win.setViewportSize({width:344,height:284});
    const compact=await cameras.boundingBox();
    assert.ok(compact.x>=0 && compact.y>=36 && compact.y+compact.height<=284-50);
    await win.setViewportSize({width:1917,height:991});
    await win.mouse.move(700,400);
    await win.waitForFunction(()=>getComputedStyle(document.querySelector('.call-topbar')).opacity==='1');
    await win.keyboard.press('Escape');
    assert.equal(await win.locator('#callVideoWrap').isVisible(),true);
    await win.locator('#callScreenMjpeg').dblclick();
    assert.equal(await win.locator('.screen-focus').count(),1);
    assert.equal(await win.locator('#callVideoWrap').isVisible(),true);
    await win.locator('#callScreenMjpeg').dblclick();
    assert.equal(await win.locator('#callVideoWrap').isVisible(),true);
    await win.evaluate(()=>{state.calls.active.camera_enabled=false;renderUI()});
    assert.equal(await win.locator('#callLocalMjpeg').isVisible(),false);
    assert.equal(await win.locator('#callScreenMjpeg').isVisible(),true);
    await win.evaluate(()=>{state.calls.active.remote_video_url='';renderUI()});
    assert.equal(await win.locator('#callVideoWrap').isVisible(),false);
    assert.equal((await win.locator('#callScreenMjpeg').boundingBox()).width,1917);
    await win.locator('[data-call-ctrl="screen-focus"]').click();
    assert.equal((await win.locator('#callScreenMjpeg').boundingBox()).width,1917);
    await win.evaluate(()=>{state.calls.active.camera_enabled=true;state.calls.active.screen_sharing=false;renderUI()});
    await win.locator('#callLocalMjpeg').waitFor();
    assert.equal(await win.locator('.screen-focus').count(),0);
    assert.equal(await win.locator('#callScreenMjpeg').isVisible(),false);
  }finally{await win.close()}
});
