from pathlib import Path
import base64
w=Path(__file__).resolve().parent
out=w.parent
d=out.parent
s=(d/'ChatHub-Ha-Long.html').read_text('utf8')
def read(n):return (w/n).read_text('utf-8-sig')
def change(a,b):
 global s
 if s.count(a)!=1: raise ValueError(f'Unexpected template near {a[:80]!r}')
 s=s.replace(a,b)
def section(a,b,t):
 global s
 i=s.index(a);j=s.index(b,i+len(a))
 s=s[:i]+t+s[j:]
change('<title>ChatHub · Vịnh Hạ Long — Bản xem thử</title>','<title>ChatHub · Vịnh Hạ Long — Đom đóm</title>')
change('<div class="bay-shade"></div>', '<div class="bay-shade"></div><div class="fireflies" aria-hidden="true"></div>')
change('</style>',read('lake.css')+'\n</style>')
s=s.replace('body:has(.no-thread)', 'body:has(.chat-canvas.no-thread)').replace('body:not(:has(.no-thread))', 'body:not(:has(.chat-canvas.no-thread))')
change('.bay{--night:', '.bay,#bayCall,#sourcePicker{--night:')
change('.bay{--day:', '.bay,#bayCall,#sourcePicker{--day:')
change('.bay{--boat-day:', '.bay,#bayCall,#sourcePicker{--boat-day:')
change('.bay{--inbox-day:', '.bay,#bayCall{--inbox-day:')
change('<span class="brand-name">ChatHub</span>','<span class="brand-name" aria-hidden="true">'+''.join('<span>'+ch+'</span>' for ch in 'ChatHub')+'</span>')
change('<div class="rail-nav" role="tablist"', '<div class="rail-nav" role="tablist" aria-orientation="vertical"')
change('      <button type="button" class="rail-util-btn" id="btnFeedback"', '''      <button type="button" id="bayAudio" aria-pressed="false" aria-label="Âm thanh vịnh Hạ Long">
        <span class="bars" aria-hidden="true"><i></i><i></i><i></i><i></i><i></i></span><span class="audio-caption">Nghe tiếng vịnh</span>
      </button>
      <button type="button" id="nextSong" title="Đổi nhạc nền" aria-label="Bản nhạc tiếp theo">
        <svg width="16" height="16" viewBox="0 0 24 24" stroke="currentColor" stroke-width="1.9" fill="none" stroke-linejoin="round" stroke-linecap="round"><path d="M5 5v14l11-7zM19 5v14"/></svg>
      </button>
      <button type="button" class="rail-util-btn" id="btnFeedback"''')
change('      <label for="glassRange"', '''      <div class="popover-toggle-row">
        <span class="popover-toggle-label">Âm thanh màn chào</span>
        <button type="button" class="toggle-switch" id="bayToggle" role="switch" aria-checked="true" aria-label="Âm thanh màn chào"></button>
      </div>
      <label for="musicChoice">Nhạc nền
        <select id="musicChoice">
          <option value="sails">Nắng trên vịnh</option>
          <option value="breeze">Cà phê bên biển</option>
          <option value="lights">Vũ điệu đom đóm</option>
          <option value="sea">Chỉ tiếng sóng và chim</option>
        </select>
      </label>
      <label for="bayLevel">Âm nền
        <input type="range" id="bayLevel" min="0" max="100" step="1" value="38" aria-label="Âm lượng tiếng vịnh">
        <output id="bayValue" for="bayLevel">38%</output>
      </label>
      <label for="glassRange"''')
change('    <div id="settingsPopoverBody"></div>', '    <button type="button" id="incomingTrial">Thử cuộc gọi đến</button>')
change('    </section>\n    <div class="popover-footer-row">','    </section>\n    <div id="settingsPopoverBody"></div>\n    <div class="popover-footer-row">')
clips = {'sea':'halong-bed','sails':'sails','breeze':'breeze','lights':'lights'}
tracks = ''.join('<script type="application/octet-stream" id="'+key+'Clip">'+base64.b64encode((w/(file+'.mp3')).read_bytes()).decode()+'</script>\n' for key,file in clips.items())
change('<div class="toast" id="toast"',read('lake-call.html')+'\n'+tracks+'<div class="toast" id="toast"')
section('function enterInbox(){','function shiftList(){',read('lake-ui.js')+'\n')
section("async function initiateCall(mode, extra = null) {","async function sendMessage(",read('lake-call.js')+'\nfunction initiateCall(mode){beginTrial(mode)}\n\n')
change("  reduceMotion = saved?.reduce === true;","""  reduceMotion = saved?.reduce === true;
  ambienceOn=saved?.ambienceOn!==false;
  if([...songSelector.options].some(o=>o.value===saved?.musicChoice))musicChoice=saved.musicChoice;
  if(Number.isInteger(saved?.ambienceVolume)&&saved.ambienceVolume>=0&&saved.ambienceVolume<=100)ambienceVolume=saved.ambienceVolume;
  paintSound();""")
change("const prefs = { clarity:","const prefs = { ambienceOn, ambienceVolume, musicChoice, clarity:")
change('<button type="button" class="btn-secondary" data-sidebar-action="reset">Xem tất cả hội thoại</button>',
       '''<button type="button" class="btn-secondary" data-sidebar-action="reset" aria-label="Xem tất cả hội thoại" title="Xem tất cả hội thoại">
          ${iconPath('M4 5v6h6M4 11a8 8 0 1 1 2 6')}<span>Xem tất cả hội thoại</span></button>''')
change('  syncCallRingtone(incoming);','  syncTrialRing();')
change("function playCallRingPulse() {", """let trialBell=null;
function playCallRingPulse() {""")
change("    [[523.25, 0],", """    if (!trialBell) {
      trialBell=ctx.createGain();
      trialBell.gain.value=effectLevel/80;
      trialBell.connect(ctx.destination);
    }
    [[523.25, 0],""")
change("      gain.connect(ctx.destination);\n      osc.start(t0 + offset);",
       "      gain.connect(trialBell);\n      osc.start(t0 + offset);")
change("function stopCallRingtone() {", """function stopCallRingtone() {
  if (trialBell) {
    const bell=trialBell;
    trialBell=null;
    bell.gain.setTargetAtTime(0,bell.context.currentTime,.012);
    setTimeout(()=>bell.disconnect(),80);
  }""")
change("    const kind = toggleBtn.dataset.popoverToggle;", """    const kind = toggleBtn.dataset.popoverToggle;
    queueMicrotask(syncTrialRing);""")
change('  if (effectsEnabled) playFeedback(\'send\');', """  syncTrialRing();
  if (effectsEnabled) playFeedback('send');""")
change('  effectsEnabled = effectLevel > 0;\n  syncEffectsControls();', '  effectsEnabled = effectLevel > 0;\n  syncEffectsControls();\n  syncTrialRing();')
change("function toggleDemo() {\n  clearPendingAttachments();", """function toggleDemo() {
  const priorLogo=document.getElementById('brandMark').getBoundingClientRect();
  dismissTrial();
  clearPendingAttachments();""")
change("  demoMode = !demoMode;","  if(!demoMode)leaveWelcome();\n  demoMode = !demoMode;\n  syncBay();")
change("    enterInbox();","    enterInbox(priorLogo);")
change("    if(welcome)welcome.focus({preventScroll:true});","    if(welcome)welcome.focus({preventScroll:true});\n    welcomeMotion();")
change("  if (!btn || btn.dataset.list === listFilter) return;\n  listFilter = btn.dataset.list;\n  playFeedback('select');\n  renderUI();\n  shiftList();","  if (btn) chooseList(btn.dataset.list);")
change("initExperience();\ndocument.getElementById('btnFeedback')", """initExperience();
installSelector(document.querySelector('.rail-nav'),true);
installSelector(document.getElementById('threadFilters'),false);
installSwitchDrag(document.getElementById('settingsPopover'));
document.getElementById('btnFeedback')""")
change("renderUI(true);\npollState();\n</script>","""renderUI(true);
pollState();
syncBay();
if(demoMode)enterInbox();
else welcomeMotion();
</script>""")
s=s.replace('chathub_halong_', 'chathub_halong_fireflies_')
dest=out/'ChatHub-Ha-Long.html'
dest.write_text(s,'utf8',newline='\n')
print(dest, dest.stat().st_size)
