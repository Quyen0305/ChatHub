// Calls are simulated. An explicitly selected display stream stays in this preview.
const stage=document.getElementById('bayCall');
const mini=document.getElementById('bayMini');
const atCall=selector=>stage.querySelector(selector);
const ctl=action=>atCall('[data-bay="'+action+'"]');
const pip=atCall('.stage-pip');
const miniReturn=mini.querySelector('[data-mini=return]');
atCall('.stage-scenery .sparkles').replaceWith(document.querySelector('.bay .sparkles').cloneNode(true));
let trialCall=null;
function syncTrialRing(){
  const ring=trialCall?.state==='incoming' && !document.hidden && effectsEnabled && effectLevel>0;
  syncCallRingtone(ring?{call_id:'preview'}:null);
  if(trialBell)trialBell.gain.setTargetAtTime(effectLevel/80,trialBell.context.currentTime,.02);
}
document.addEventListener('visibilitychange',syncTrialRing);

// Use the pointer's actual displacement while dragging. Only dock on release.
function dragCallTile(tile,handle,container){
  let drag=null, consumeClick=false;
  const dock=(left,bottom)=>{
    const from=tile.getBoundingClientRect();
    tile.style.removeProperty('translate');
    tile.classList.toggle('at-left',left);
    tile.classList.toggle('at-bottom',bottom);
    const to=tile.getBoundingClientRect();
    moveSurface(tile,[{transform:'translate('+(from.left-to.left)+'px,'+(from.top-to.top)+'px)'},{transform:'none'}],330);
  };
  function cancel(){
    if(!drag)return;
    consumeClick=true;
    tile.style.removeProperty('translate');
    drag=null;
  }
  handle.addEventListener('pointerdown',e=>{
    if(drag||!e.isPrimary||e.button!==0)return;
    consumeClick=false;
    surfaceMotion.get(tile)?.cancel();
    const r=tile.getBoundingClientRect();
    const frame=container?container.getBoundingClientRect():{left:0,top:0,right:innerWidth,bottom:innerHeight};
    const top=container?atCall('.stage-top').getBoundingClientRect().bottom:frame.top+8;
    const bottom=container?atCall('.stage-footer').getBoundingClientRect().top:frame.bottom-8;
    drag={id:e.pointerId,x:e.clientX,y:e.clientY,moved:false,frame,
      minX:frame.left+8-r.left,maxX:frame.right-8-r.right,minY:top-r.top,maxY:bottom-r.bottom};
    handle.setPointerCapture(e.pointerId);
  });
  const slide=e=>{
    if(drag?.id!==e.pointerId)return;
    const dx=e.clientX-drag.x,dy=e.clientY-drag.y;
    if(!drag.moved&&Math.hypot(dx,dy)<4)return;
    drag.moved=true;
    const x=Math.max(drag.minX,Math.min(dx,drag.maxX));
    const y=Math.max(drag.minY,Math.min(dy,drag.maxY));
    tile.style.translate=x+'px '+y+'px';
  };
  handle.addEventListener('pointermove',slide);
  handle.addEventListener('pointerup',e=>{
    if(drag?.id!==e.pointerId)return;
    slide(e);
    if(drag.moved){
      consumeClick=true;
      const r=tile.getBoundingClientRect(),f=drag.frame;
      dock(r.left+r.right<f.left+f.right,r.top+r.bottom>f.top+f.bottom);
    }
    drag=null;
  });
  for(const type of ['pointercancel','lostpointercapture'])handle.addEventListener(type,e=>{if(e.pointerId===drag?.id)cancel()});
  for(const type of ['blur','resize','pagehide'])window.addEventListener(type,cancel);
  handle.addEventListener('click',e=>{
    if(consumeClick && e.detail){e.preventDefault();e.stopPropagation();consumeClick=false;}
  });
  handle.addEventListener('keydown',e=>{
    if(e.key==='Escape'&&drag){e.stopPropagation();e.preventDefault();cancel();return;}
    if(!['ArrowLeft','ArrowRight','ArrowUp','ArrowDown'].includes(e.key))return;
    e.preventDefault();
    const left=e.key==='ArrowLeft'||(e.key!=='ArrowRight'&&tile.classList.contains('at-left'));
    const bottom=e.key==='ArrowDown'||(e.key!=='ArrowUp'&&tile.classList.contains('at-bottom'));
    dock(left,bottom);
  });
  return ()=>{cancel();tile.classList.remove('at-left','at-bottom')};
}
const resetPip=dragCallTile(pip,pip,stage);
const resetMini=dragCallTile(mini,miniReturn,null);
const actionIcons={
  compact:iconPath('M4 15h16'),
  expand:iconPath('M6 4h12a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Z'),
  share:SVG_SCREEN_SHARE,
  again:SVG_PHONE,
  mic:SVG_MIC, sound:SVG_SPEAKER, camera:SVG_VIDEO, end:SVG_HANGUP,
  accept:SVG_PHONE, dismiss:iconPath('M6 6 18 18M18 6 6 18')
};
const previewTags={mic:'Micrô',sound:'Loa',camera:'Camera',end:'Kết thúc',accept:'Nghe',again:'Gọi lại',dismiss:'Đóng'};
for(const [id,svg] of Object.entries(actionIcons)){
 const button=ctl(id);
 button.innerHTML=svg+(previewTags[id]?'<span>'+previewTags[id]+'</span>':'');
}
const waveColumns=Array.from({length:27},(_,i)=>'<i style="--delay:'+(-((i*7)%19)/10)+'s;--bar:'+(5+Math.round((1+Math.cos((i-13)/5))*7+(i*7)%11))+'px"></i>').join('');
atCall('.voice-meter').innerHTML=waveColumns;
const avatarName=atCall('.caller-name');
const sourcePicker=document.getElementById('sourcePicker');
const screenView=atCall('#localScreen');
const shareStage=atCall('#shareStage');
const shareError=document.getElementById('shareError');
const shareStart=document.getElementById('shareStart');
const miniStop=mini.querySelector('[data-mini=stop]');
const stopIcon=iconPath('M5 4h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2ZM8 21h8M10 9h4v4h-4z');
miniStop.innerHTML=stopIcon;
const slides=[
 ['Vịnh Hạ Long','Hành trình qua miền di sản','var(--day)'],
 ['Làng chài Cửa Vạn','Theo con nước chiều','var(--video-still)'],
 ['Đêm trên vịnh','Dưới ánh trăng non','var(--night)']
];
let slideIndex=0,shareRequest=0;
function showSlide(index){
  const slide=atCall('#sampleScreen');
  slideIndex=(index+slides.length)%slides.length;
  const [name,caption,art]=slides[slideIndex];
  slide.style.setProperty('--slide',art);
  slide.querySelector('.sail-art').hidden=slideIndex!==0;
  slide.querySelector('strong').textContent=name;
  slide.querySelector('.slide-type span').textContent=caption;
  slide.querySelector('.slide-index').textContent='0'+(slideIndex+1)+'　/　03';
  slide.setAttribute('aria-label',name+', trang '+(slideIndex+1)+' trên '+slides.length+'. Xem trang tiếp theo');
  moveSurface(slide,[{opacity:.65},{opacity:1}],300);
}
atCall('#sampleScreen').addEventListener('click',()=>showSlide(slideIndex+1));
atCall('#sampleScreen').addEventListener('keydown',e=>{
  if(e.key==='Enter'||e.key===' '){e.preventDefault();showSlide(slideIndex+1)}
});
function syncPicker(){
  shareStart.textContent=sourcePicker.querySelector('input:checked').value==='screen'?'Chọn nguồn…':'Xem bản mẫu';
  shareError.hidden=true;
}
function pickSource(){
  if(trialCall?.state!=='live'||sourcePicker.open)return;
  const desktop=sourcePicker.querySelector('[value=screen]');
  desktop.disabled=!navigator.mediaDevices?.getDisplayMedia;
  if(desktop.disabled)desktop.nextElementSibling.querySelector('small').textContent='Trình duyệt không hỗ trợ';
  if(trialCall.share==='sample'&&!desktop.disabled)desktop.checked=true;
  else sourcePicker.querySelector('[value=sample]').checked=true;
  syncPicker();
  shareStart.disabled=false;
  sourcePicker.showModal();
  moveSurface(sourcePicker,[{opacity:0,transform:'translateY(12px) scale(.96)'},{opacity:1,transform:'none'}],275);
}
function closePicker(){
  shareRequest++;
  if(sourcePicker.open)sourcePicker.close();
}
function releaseScreen(){
  const stream=screenView.srcObject;
  screenView.srcObject=null;
  if(stream)for(const track of stream.getTracks())track.stop();
  if(trialCall)trialCall.share=null;
}
function stopSharing(){
  closePicker();
  releaseScreen();
  if(!trialCall)return;
  updateTrial();
  if(stage.open){ctl('share').focus({preventScroll:true});revealTrial()}
  else miniReturn.focus({preventScroll:true});
}
sourcePicker.addEventListener('change',syncPicker);
sourcePicker.addEventListener('cancel',e=>{e.preventDefault();closePicker()});
sourcePicker.addEventListener('keydown',e=>e.stopPropagation());
for(const id of ['closePicker','cancelShare'])document.getElementById(id).addEventListener('click',closePicker);
atCall('#changeShare').addEventListener('click',pickSource);
shareStart.addEventListener('click',async()=>{
  const call=trialCall,request=++shareRequest;
  if(call?.state!=='live'||!sourcePicker.open)return;
  const kind=sourcePicker.querySelector('input:checked').value;
  let stream=null;
  shareStart.disabled=true;
  try{
    if(kind==='screen'){
      stream=await navigator.mediaDevices.getDisplayMedia({video:true,audio:false});
      if(call!==trialCall||call.state!=='live'||request!==shareRequest||!sourcePicker.open){
        stream.getTracks().forEach(track=>track.stop());
        return;
      }
      const track=stream.getVideoTracks()[0];
      if(!track||track.readyState!=='live')throw new Error('Screen unavailable');
      track.addEventListener('ended',()=>{if(screenView.srcObject===stream)stopSharing()},{once:true});
    }
    releaseScreen();
    call.share=kind;
    if(stream)screenView.srcObject=stream;
    closePicker();
    updateTrial();
    if(!stream)showSlide(0);
    ctl('share').focus({preventScroll:true});
    moveSurface(shareStage,[{opacity:0,transform:'translateY(9px) scale(.97)'},{opacity:1,transform:'none'}],320);
  }catch(error){
    stream?.getTracks().forEach(track=>track.stop());
    if(request!==shareRequest)return;
    shareError.textContent=error.name==='NotAllowedError'||error.name==='AbortError'
      ?'Chưa chọn được nguồn. Bạn có thể chọn lại hoặc dùng bài trình chiếu mẫu.'
      :'Không mở được màn hình này. Hãy thử cửa sổ khác hoặc bài trình chiếu mẫu.';
    shareError.hidden=false;
    shareStart.disabled=false;
  }
});
function renderSharing(call){
  const active=!!call.share;
  stage.classList.toggle('sharing',active);
  shareStage.hidden=!active;
  miniStop.hidden=!active;
  mini.classList.toggle('sharing',active);
  screenView.hidden=call.share!=='screen';
  atCall('#sampleScreen').hidden=call.share!=='sample';
  atCall('#shareSource').textContent=call.share==='sample'?'Đang trình chiếu mẫu':'Đang xem màn hình cục bộ';
  const button=ctl('share');
  button.hidden=call.state!=='live';
  button.title=active?'Dừng chia sẻ':'Chia sẻ màn hình';
  button.setAttribute('aria-label',button.title);
  button.setAttribute('aria-pressed',String(active));
  button.innerHTML=(active?stopIcon:SVG_SCREEN_SHARE)+'<span>'+(active?'Dừng':'Chia sẻ')+'</span>';
}
function clockText(){
  const call=trialCall;
  return formatCallDuration(call.duration??(call.start?(Date.now()-call.start)/1000:0))||'00:00';
}
function refreshClock(){
  if(!trialCall)return;
  const text=trialCall.state==='live'?clockText():trialCall.state==='incoming'?'Đang gọi đến':trialCall.state==='dial'?'Đang gọi…':trialCall.state==='missed'?'Đã từ chối':'Đã kết thúc';
  atCall('.bay-time').textContent=text;
  if(trialCall.share)atCall('.share-party time').textContent=text;
  mini.querySelector('time').textContent=(trialCall.share?'Chia sẻ · ':'')+text;
}
function updateTrial(){
  const c=trialCall;
  const live=c.state==='live',inbound=c.state==='incoming',done=['end','missed'].includes(c.state);
  stage.dataset.state=c.state;
  stage.dataset.mode=c.video?'video':'audio';
  atCall('.stage-info').textContent=(c.platform==='zalo'?'Zalo':'Messenger')+'  ·  '+(c.video?'Gọi video':'Gọi thoại');
  atCall('.stage-platform').innerHTML=c.platform==='zalo'?'Z':messengerGlyph;
  atCall('.stage-status').textContent=live?'Đã kết nối':inbound?'Cuộc gọi đến':done?(c.start?'Thời lượng '+clockText():'Cuộc gọi mẫu'):'Đang kết nối';
  atCall('.stage-live').hidden=!live;
  atCall('.stage-avatar').hidden=live && c.video;
  pip.hidden=!live||!c.video||!!c.share;
  atCall('.voice-meter').hidden=!live||c.video;
  atCall('.voice-meter').classList.toggle('quiet',!c.sound);
  atCall('.pip-label').innerHTML=(c.mic?SVG_MIC:SVG_MIC_OFF)+' Bạn';
  atCall('.signal-muted').hidden=c.mic||done||inbound;
  atCall('.stage-mode').textContent=c.share?'Chỉ xem tại máy':c.video?'Video mẫu':'Cuộc gọi mẫu';
  renderSharing(c);
  for(const id of ['mic','sound','camera']){
    const el=ctl(id),active=id==='camera'?c.video:c[id];
    el.hidden=done||inbound;
    const name=id==='mic'?'micrô':id==='sound'?'loa':'camera';
    el.setAttribute('aria-pressed',String(active));
    el.title=(active?'Tắt ':'Bật ')+name+' mô phỏng';
    el.setAttribute('aria-label',el.title);
    el.innerHTML=(active?actionIcons[id]:id==='mic'?SVG_MIC_OFF:id==='sound'?SVG_SPEAKER_OFF:SVG_VIDEO_OFF)+'<span>'+previewTags[id]+'</span>';
  }
  ctl('compact').hidden=done;
  ctl('accept').hidden=!inbound;
  ctl('again').hidden=ctl('dismiss').hidden=!done;
  ctl('end').hidden=done;
  ctl('end').querySelector('span').textContent=inbound?'Từ chối':'Kết thúc';
  mini.querySelector('[data-mini=end]').setAttribute('aria-label',inbound?'Từ chối cuộc gọi mẫu':'Kết thúc cuộc gọi mẫu');
  refreshClock();
  syncTrialRing();
}
function revealTrial(){
  const center=atCall('.stage-center');
  moveSurface(center,[{opacity:.12,transform:'translateY(12px) scale(.96)'},{opacity:1,transform:'none'}],390);
  moveSurface(pip,[{opacity:0,transform:'translateY(15px) scale(.91)'},{opacity:1,transform:'none'}],380);
  moveSurface(atCall('.voice-meter'),[{opacity:0,transform:'scaleX(.25)'},{opacity:1,transform:'none'}],410);
}
function clearTrialTimers(){
  clearTimeout(trialCall?.answerTimer); clearInterval(trialCall?.clock);
}
function answerPreview(){
  if(!trialCall||!['dial','incoming'].includes(trialCall.state))return;
  trialCall.state='live';
  trialCall.start=Date.now();
  trialCall.clock=setInterval(refreshClock,1000);
  updateTrial();
  if(!stage.open)return;
  if(stage.contains(document.activeElement)&&document.activeElement.hidden)ctl('mic').focus();
  revealTrial();
  if(trialCall.sound)playFeedback('panel');
}
function ringTrial(incoming){
  clearTrialTimers();
  Object.assign(trialCall,{state:incoming?'incoming':'dial',mic:true,sound:true,start:0,duration:null});
  updateTrial();
  if(!incoming)trialCall.answerTimer=setTimeout(answerPreview,1940);
}
function openTrial(){
  if(!trialCall||stage.open)return;
  mini.hidden=true;
  stage.showModal();
  ctl(trialCall.state==='incoming'?'accept':'mic').focus({preventScroll:true});
  moveSurface(stage,[{opacity:0,transform:'translateY(23px) scale(.947)'},{opacity:1,transform:'none'}],390);
  moveSurface(atCall('.stage-actions'),[{opacity:0,transform:'translateY(14px)'},{opacity:1,transform:'none'}],330,75);
}
function shrinkTrial(){
  if(!trialCall||!stage.open)return;
  if(['end','missed'].includes(trialCall.state)){dismissTrial();return;}
  stage.close();
  mini.hidden=false;
  miniReturn.focus({preventScroll:true});
  moveSurface(mini,[{opacity:.2,transform:'translateY(20px) scale(.94)'},{opacity:1,transform:'none'}],285);
}
function dismissTrial(){
  if(!trialCall)return;
  closePicker();releaseScreen();
  clearTrialTimers();
  const origin=trialCall.origin;
  trialCall=null;
  syncTrialRing();
  resetMini();resetPip();
  if(stage.open)stage.close();
  stage.classList.remove('maximized');
  ctl('expand').setAttribute('aria-pressed','false');
  ctl('expand').setAttribute('aria-label','Phóng to');
  ctl('expand').title='Phóng to';
  ctl('expand').innerHTML=actionIcons.expand;
  mini.hidden=true;
  if(origin?.isConnected&&origin.offsetWidth)origin.focus({preventScroll:true});
}
function endTrial(){
  const c=trialCall;
  if(!c)return;
  closePicker();releaseScreen();
  clearTrialTimers();
  c.duration=c.start?Math.floor((Date.now()-c.start)/1000):0;
  c.state=c.state==='incoming'?'missed':'end';
  if(!stage.open){dismissTrial();return;}
  updateTrial();
  revealTrial();
  ctl('dismiss').focus();
}
function beginTrial(mode,incoming=false){
  if(!demoMode)return;
  if(trialCall){openTrial();return;}
  const t=activeThreads().find(x=>threadKey(x)===selectedKey);
  if(!t)return;
  const name=displayThreadTitle(t);
  trialCall={origin:document.activeElement,platform:t.platform,video:mode==='video'};
  pip.classList.toggle('at-bottom',innerWidth>550&&innerHeight>510);
  avatarName.textContent=name;
  atCall('.share-party span').textContent=name;
  mini.querySelector('b').textContent=name;
  const avatar=renderAvatarCircle(name,t.avatar_url,'',t.platform);
  atCall('.stage-photo').innerHTML=avatar;
  mini.querySelector('.mini-photo').innerHTML=avatar;
  stage.style.setProperty('--video-still','url("'+postcard+'")');
  ringTrial(incoming);
  openTrial();
  if(!incoming)playFeedback('panel');
}
stage.addEventListener('cancel',e=>{e.preventDefault();shrinkTrial()});
stage.addEventListener('keydown',e=>{
  e.stopPropagation();
  if(trialCall?.share==='sample'&&['ArrowLeft','ArrowRight'].includes(e.key)){
    e.preventDefault();showSlide(slideIndex+(e.key==='ArrowLeft'?-1:1));return;
  }
  if(e.key==='Escape'){e.preventDefault();shrinkTrial()}
});
stage.addEventListener('click',e=>{
  const action=e.target.closest('[data-bay]')?.dataset.bay;
  const c=trialCall;
  if(!action||!c)return;
  if(action==='compact')shrinkTrial();
  else if(action==='expand'){
    const on=stage.classList.toggle('maximized');
    ctl('expand').setAttribute('aria-pressed',String(on));
    ctl('expand').title=on?'Khôi phục kích thước':'Phóng to';
    ctl('expand').setAttribute('aria-label',ctl('expand').title);
    ctl('expand').innerHTML=on?iconPath('M4 8h12v12H4zM8 8V4h12v12h-4'):actionIcons.expand;
  }else if(action==='share'){if(c.share)stopSharing();else pickSource()}
  else if(action==='end')endTrial();
  else if(action==='dismiss')dismissTrial();
  else if(action==='accept'){answerPreview();ctl('mic').focus();}
  else if(action==='again'){ringTrial(false);ctl('mic').focus();}
  else {
    const id=action==='camera'?'video':action;
    c[id]=!c[id];updateTrial();
    if(action==='camera'&&c.state==='live')revealTrial();
    moveSurface(ctl(action).querySelector('svg'),[{transform:'scale(.65) rotate(-12deg)'},{transform:'scale(1.13)'},{transform:'none'}],240);
  }
  if(c.sound&&action!=='accept')playFeedback(action==='end'?'select':'panel');
});
mini.addEventListener('click',e=>{
  const action=e.target.closest('[data-mini]')?.dataset.mini;
  if(action==='end')endTrial();
  else if(action==='stop')stopSharing();
  else if(action==='return')openTrial();
});
document.getElementById('incomingTrial').addEventListener('click',()=>{
  toggleSettingsPopover(false);beginTrial('audio',true);
});
window.addEventListener('pagehide',dismissTrial);
