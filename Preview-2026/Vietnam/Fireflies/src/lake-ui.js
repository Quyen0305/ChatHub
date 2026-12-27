// Pointer capture belongs to the original button, preserving a normal click and keyboard navigation.
function installSelector(host,vertical) {
  const items=Array.from(host.querySelectorAll('button'));
  const axis=vertical?'clientY':'clientX';
  const chosen=()=>items.findIndex(item=>item.getAttribute(vertical?'aria-selected':'aria-pressed')==='true');
  const centers=()=>items.map(item=>{
    const r=item.getBoundingClientRect();
    return vertical?r.top+r.height/2:r.left+r.width/2;
  });
  let press=null,ignoreClick=false,resetTimer;
  const reset=()=>{
    host.classList.remove('tracking');
    host.style.removeProperty('--grip');
    for(const item of items)item.classList.remove('in-range');
    press=null;
  };
  const abort=()=>{
    if(!press)return;
    ignoreClick=true;
    reset();
  };
  function update(e){
    const delta=e[axis]-press.origin;
    if(!press.dragged && Math.abs(delta)<4)return;
    press.dragged=true;
    const points=press.points;
    const px=Math.min(points.at(-1),Math.max(points[0],points[press.index]+delta));
    const near=points.reduce((i,point,j)=>Math.abs(point-px)<Math.abs(points[i]-px)?j:i,0);
    host.classList.add('tracking');
    host.style.setProperty('--grip',(px-points[0])+'px');
    if(near!==press.hot){
      press.hot=near;
      items.forEach((it,i)=>it.classList.toggle('in-range',i===near));
    }
  }
  host.addEventListener('pointerdown',e=>{
    if(press||!e.isPrimary||e.button!==0)return;
    const item=e.target.closest('button');
    if(!item||item.disabled)return;
    clearTimeout(resetTimer); ignoreClick=false;
    press={id:e.pointerId,item,index:items.indexOf(item),points:centers(),origin:e[axis],hot:-1,dragged:false};
    item.setPointerCapture(e.pointerId);
  });
  host.addEventListener('pointermove',e=>{if(press?.id===e.pointerId)update(e)});
  host.addEventListener('pointerup',e=>{
    if(press?.id!==e.pointerId)return;
    update(e);
    const {dragged,hot}=press;
    if(dragged) {
      ignoreClick=true;
      resetTimer=setTimeout(()=>ignoreClick=false,350);
      // Commit once on release. Hide the synthetic click from the original button.
      const item=items[hot];
      if(chosen()!==hot) {
        if(vertical) setFilter(item.dataset.filter);
        else chooseList(item.dataset.list);
      }
      item.focus({preventScroll:true});
    }
    reset();
  });
  host.addEventListener('click',e=>{
    if(e.detail>0&&ignoreClick){e.preventDefault();e.stopImmediatePropagation();ignoreClick=false;}
  },true);
  for(const type of ['pointercancel','lostpointercapture'])host.addEventListener(type,e=>{if(press?.id===e.pointerId)abort()});
  for(const type of ['blur','resize','pagehide'])window.addEventListener(type,abort);
  host.addEventListener('keydown',e=>{
    if(e.key==='Escape'&&press){e.stopPropagation();abort();return;}
    const i=items.indexOf(e.target);
    if(i<0)return;
    let next=i;
    if(e.key===(vertical?'ArrowDown':'ArrowRight'))next=(i+1)%items.length;
    else if(e.key===(vertical?'ArrowUp':'ArrowLeft'))next=(i+items.length-1)%items.length;
    else if(e.key==='Home')next=0;
    else if(e.key==='End')next=items.length-1;
    else return;
    e.preventDefault();
    items[next].focus({preventScroll:true});
    if(chosen()!==next)items[next].click();
  });
}
// Delegate to the settings panel because the account switches are re-rendered.
function installSwitchDrag(panel) {
  let held=null,suppress=null;
  function end(cancel){
    const {button,start,value,moved}=held;
    held=null;
    button.classList.remove('sliding');
    button.style.removeProperty('--thumb');
    if(!moved&&!cancel)return;
    suppress=button;
    if(!cancel && start!==(value>=.5))button.click();
  }
  panel.addEventListener('pointerdown',e=>{
    const button=e.target.closest('.toggle-switch');
    if(held||!button||button.disabled||e.button!==0||!e.isPrimary)return;
    suppress=null;
    const start=button.getAttribute('aria-checked')==='true';
    held={id:e.pointerId,button,x:e.clientX,start,moved:false};
    button.setPointerCapture(e.pointerId);
  });
  function slide(e){
    if(held?.id!==e.pointerId)return;
    const dx=e.clientX-held.x;
    if(!held.moved && Math.abs(dx)<3)return;
    held.moved=true;
    held.value=Math.min(1,Math.max(0,Number(held.start)+dx/14));
    held.button.classList.add('sliding');
    held.button.style.setProperty('--thumb',held.value);
  }
  panel.addEventListener('pointermove',slide);
  panel.addEventListener('pointerup',e=>{
    if(e.pointerId!==held?.id)return;
    slide(e);
    end(false);
  });
  panel.addEventListener('click',e=>{
    if(suppress&&e.detail>0&&suppress===e.target.closest('.toggle-switch')){
      suppress=null;
      e.stopImmediatePropagation();
      e.preventDefault();
    }
  },true);
  for(const type of ['pointercancel','lostpointercapture'])panel.addEventListener(type,e=>{if(e.pointerId===held?.id)end(true)});
  panel.addEventListener('keydown',e=>{if(held&&e.key==='Escape'){end(true);e.stopPropagation()}});
  for(const type of ['blur','resize','pagehide'])window.addEventListener(type,()=>{if(held)end(true)});
}
function chooseList(mode){
  if(listFilter===mode)return;
  listFilter=mode;
  playFeedback('select');
  renderUI();
  shiftList();
}
function leaveWelcome(){
  if(reduced()||document.hidden)return;
  // Keep only the outgoing panel for the short interval when the inbox fades up.
  const panel=document.querySelector('.arrival-copy');
  if(!panel)return;
  const r=panel.getBoundingClientRect();
  const layer=document.createElement('div');
  layer.inert=true;
  layer.setAttribute('aria-hidden','true');
  layer.className='welcome-exit';
  layer.innerHTML='<div class="app-shell"><div class="no-thread"><div class="arrival"></div></div></div>';
  const copy=panel.cloneNode(true);
  for(const item of copy.querySelectorAll('button'))item.removeAttribute('data-action');
  Object.assign(copy.style,{position:'fixed',left:r.left+'px',top:r.top+'px',width:r.width+'px',height:r.height+'px',margin:0});
  layer.querySelector('.arrival').append(copy);
  document.body.append(layer);
  moveSurface(copy,[{opacity:1,transform:'none'},{opacity:0,transform:'translateX(-18px) scale(.97)'}],195);
  const motion=surfaceMotion.get(copy);
  const remove=()=>layer.remove();
  if(motion)motion.finished.then(remove,remove);else remove();
}
function welcomeMotion(){
  if(reduced()||demoMode)return;
  const q=s=>document.querySelector(s);
  const scene=q('.bay');
  moveSurface(scene,[{opacity:.15,transform:'scale(1.083)'},{opacity:1,offset:.58},{opacity:1,transform:'scale(1)'}],1750,0,'cubic-bezier(.16,.71,.14,1)');
  const reveal=(el,delay,dy=12,ms=570)=>moveSurface(el,[{opacity:0,transform:'translateY('+dy+'px)'},{opacity:1,transform:'none'}],ms,delay);
  moveSurface(q('#brandMark'),[{opacity:0,transform:'translateY(9px) scale(.45) rotate(-25deg)'},{opacity:1,transform:'scale(1.064) rotate(2deg)',offset:.68},{opacity:1,transform:'none'}],695,100);
  q('.brand-name').querySelectorAll('span').forEach((letter,i)=>reveal(letter,241+i*37,10,465));
  reveal(q('.rail-bottom'),230,-10);
  reveal(q('.arrival-copy'),220,22,720);
  reveal(q('.lotus'),315,12);
  q('.lotus')?.querySelectorAll('path').forEach((path,i)=>{
    path.setAttribute('pathLength','1');
    moveSurface(path,[{strokeDasharray:'1',strokeDashoffset:'1'},{strokeDasharray:'1',strokeDashoffset:'0'}],735,350+i*107);
  });
  reveal(q('.arrival-copy h2'),410,16,690);
  reveal(q('.arrival-copy p'),490);
  document.querySelectorAll('.arrival-actions button').forEach((el,i)=>reveal(el,565+i*69,12,550));
  reveal(q('.arrival-demo'),705);
  moveSurface(q('.arrival-foot'),[{opacity:0},{opacity:.89}],520,510);
  reveal(q('.bay-caption'),690,8);

  // The first paint of the backdrop filter may take several frames on a cold GPU.
  // Advance the first 350 ms only on painted frames, then hand back to the compositor.
  const intro=[...surfaceMotion].filter(([node])=>node===scene||node.closest('.arrival,.nav-rail'));
  for(const [,motion] of intro)motion.pause();
  let elapsed=0,last;
  function firstFrames(now){
    elapsed+=Math.min(34,now-(last??now));
    last=now;
    let playing=false;
    for(const [node,motion] of intro){
      if(surfaceMotion.get(node)!==motion)continue;
      motion.currentTime=elapsed;
      if(elapsed>=350)motion.play();
      playing=true;
    }
    if(playing&&elapsed<350)requestAnimationFrame(firstFrames);
  }
  requestAnimationFrame(firstFrames);
}
function enterInbox(priorLogo){
  if(reduced())return;
  const q=s=>document.querySelector(s);
  const reveal=(sel,x,y,delay,duration=455)=>moveSurface(q(sel),[
    {opacity:0,transform:`translate3d(${x}px,${y}px,0) scale(.986)`},
    {opacity:1,transform:'none'}],duration,delay);
  const brand=q('#brandMark'), box=brand.getBoundingClientRect();
  if(priorLogo?.width&&box.width) {
    const dx=priorLogo.left+priorLogo.width/2-box.left-box.width/2;
    const dy=priorLogo.top+priorLogo.height/2-box.top-box.height/2;
    moveSurface(brand,[{transform:`translate(${dx}px,${dy}px) scale(${priorLogo.width/box.width})`},{transform:'none'}],530);
  } else reveal('#brandMark',0,-12,35);
  reveal('.rail-nav',-8,15,72);
  reveal('.rail-bottom',0,14,120);
  reveal('.conv-pane',-19,0,111);
  reveal('.chat-header',0,-18,100);
  reveal('.info-drawer',18,0,165);
  reveal('.composer-bar',0,17,202);
  reveal('#chatViewport',0,6,108,285);
  document.querySelectorAll('#threadList .thread-item').forEach((el,i)=>{
    if(i<10)moveSurface(el,[{opacity:.02,transform:'translateX(-11px)'},{opacity:1,transform:'none'}],340,120+i*27);
  });
  const rows=[...document.querySelectorAll('#chatViewport .msg-row')].slice(-8);
  rows.forEach((el,i)=>{
    const dx=el.classList.contains('outgoing')?9:-9;
    moveSurface(el,[{opacity:0,transform:'translate('+dx+'px,12px) scale(.982)'},{opacity:1,transform:'none'}],360,160+i*43);
  });
}
const ambientButton=document.getElementById('bayAudio');
const ambientLevel=document.getElementById('bayLevel');
const ambientOutput=document.getElementById('bayValue');
const ambientToggle=document.getElementById('bayToggle');
const songSelector=document.getElementById('musicChoice');
const nextSong=document.getElementById('nextSong');
let ambienceOn=true,ambienceVolume=38,musicChoice='sails';
let bayNode=null,bayGain=null,musicNode=null,musicGain=null,bayBuffer=null;
let audioEngine=null;
const decoded=new Map();
const loading=new Set(),failed=new Set();
function shouldHearBay(){return ambienceOn && ambienceVolume>0 && !demoMode && !document.hidden}
function paintSound(){
  const playing=Boolean((bayNode||musicNode) && notifAudioCtx?.state==='running' && shouldHearBay());
  songSelector.value=musicChoice;
  const title=songSelector.selectedOptions[0].textContent;
  const unavailable=failed.has(musicChoice);
  ambientButton.dataset.playing=String(playing);
  ambientButton.querySelector('.audio-caption').textContent=playing?(musicChoice==='sea'||unavailable?'Tiếng vịnh':title):unavailable?'Thiếu âm thanh':'Phát nhạc';
  ambientButton.setAttribute('aria-pressed',String(playing));
  ambientButton.title=(playing?'Tắt âm thanh · ':'Phát · ')+title;
  ambientButton.setAttribute('aria-label',ambientButton.title);
  ambientToggle.setAttribute('aria-checked',String(ambienceOn&&ambienceVolume>0));
  ambientLevel.value=String(ambienceVolume);
  ambientOutput.value=ambienceVolume+'%';
}
function fadeSource(node,volume,duration){
  if(!node)return;
  const t=node.context.currentTime,g=volume.gain,level=g.value;
  g.cancelScheduledValues(t);
  g.setValueAtTime(level,t);
  g.linearRampToValueAtTime(0,t+duration);
  node.onended=()=>{node.disconnect();volume.disconnect()};
  node.stop(t+duration+.012);
}
function fadeBay(duration=.54){
  fadeSource(bayNode,bayGain,duration);
  fadeSource(musicNode,musicGain,duration);
  bayNode=bayGain=musicNode=musicGain=null;
  paintSound();
}
async function loadClip(id,ctx){
  if(decoded.has(id)||loading.has(id)||failed.has(id))return;
  loading.add(id);
  try{
    const data=atob(document.getElementById(id+'Clip').textContent.trim());
    const bytes=Uint8Array.from(data,c=>c.charCodeAt(0));
    decoded.set(id,await ctx.decodeAudioData(bytes.buffer));
  }catch(_){failed.add(id)}
  finally{loading.delete(id)}
  if(shouldHearBay()&&ctx===audioEngine)syncBay();
}
function loopClip(ctx,buffer){
  const source=ctx.createBufferSource(),volume=ctx.createGain();
  source.buffer=buffer;
  source.loop=true;
  volume.gain.value=0;
  source.connect(volume);volume.connect(ctx.destination);
  source.start();
  return [source,volume];
}
function syncBay(){
  if(!shouldHearBay()){fadeBay(document.hidden ? .035 : demoMode ? .68 : .16);return;}
  const ctx=getAudioCtx();
  if(!ctx){paintSound();return;}
  if(ctx!==audioEngine){
    audioEngine=ctx;
    ctx.addEventListener('statechange',()=>{
      if(ctx===audioEngine&&ctx.state==='running'&&shouldHearBay())syncBay();
      else paintSound();
    });
  }
  loadClip(musicChoice,ctx);
  loadClip('sea',ctx);
  if(ctx.state!=='running'){paintSound();return;}
  const music=musicChoice==='sea'?null:decoded.get(musicChoice);
  const level=ambienceVolume/100;
  if(musicNode && (musicNode.buffer!==music||failed.has(musicChoice))){
    fadeSource(musicNode,musicGain,.32);
    musicNode=musicGain=null;
  }
  if(music){
    const start=!musicNode;
    if(start)[musicNode,musicGain]=loopClip(ctx,music);
    musicGain.gain.setTargetAtTime(level,ctx.currentTime,start ? .105 : .042);
  }
  bayBuffer=decoded.get('sea');
  if(bayBuffer){
    const start=!bayNode;
    if(start)[bayNode,bayGain]=loopClip(ctx,bayBuffer);
    const blend=musicChoice==='sea'||failed.has(musicChoice)?1:.32;
    bayGain.gain.setTargetAtTime(level*blend,ctx.currentTime,start ? .21 : .09);
  }
  paintSound();
}
function setAmbient(on) {
  ambienceOn=on;
  if(on&&!ambienceVolume)ambienceVolume=38;
  syncBay();saveAppearance();
}
function selectSong(id){
  musicChoice=id;
  setAmbient(true);
}
nextSong.addEventListener('click',()=>{
  const options=songSelector.options;
  selectSong(options[(songSelector.selectedIndex+1)%options.length].value);
});
songSelector.addEventListener('change',()=>selectSong(songSelector.value));
ambientButton.addEventListener('click',()=>setAmbient(ambientButton.dataset.playing!=='true'));
ambientToggle.addEventListener('click',()=>setAmbient(!ambienceOn));
ambientLevel.addEventListener('input',()=>{
  ambienceVolume=ambientLevel.valueAsNumber;
  ambienceOn=ambienceVolume>0;
  syncBay();
});
ambientLevel.addEventListener('change',saveAppearance);
document.addEventListener('visibilitychange',syncBay);
window.addEventListener('pagehide',()=>fadeBay(0));
window.addEventListener('pageshow',e=>{if(e.persisted)syncBay()});

// Separate trajectories and pulses, concentrated along the shaded banks.
const fireflies=document.querySelector('.fireflies');
let flySeed=812;
function variation(){
  flySeed=(Math.imul(flySeed,1664525)+1013904223)>>>0;
  return flySeed/4294967296;
}
for(let i=0;i<56;i++){
  const light=document.createElement('i'),zone=i%5;
  const x=zone===0?1+variation()*10:zone===1?44+variation()*20:zone===2?80+variation()*19:variation()*99;
  const y=zone<3?32+variation()*57:68+variation()*24;
  const radius=1.6+variation()*2.8;
  light.style.cssText='left:'+x+'%;top:'+y+'%;--diameter:'+radius+'px;--drift:'+(variation()*76-38)+'px;--rise:'+(-18-variation()*43)+'px;--speed:'+(9+variation()*13)+'s;--flash:'+(2.7+variation()*4.3)+'s;--phase:'+(-25*variation())+'s';
  fireflies.append(light);
}
