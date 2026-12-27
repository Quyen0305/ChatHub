// Runs before Messenger scripts in both thread and call popup documents.
// Supports both ChatHub's embedded WebView2 bridge (window.chrome.webview.postMessage)
// and the fallback headless CDP bindings (__chathubCallEvent / __chathubVideoFrame).
(() => {
  if (window.__chathubBridge) return;
  const config = window.__chathubCallConfig || {};
  const localTracks = new Set();
  const remoteTracks = new Set();
  const peers = new Set();
  const NativePeer = window.RTCPeerConnection;
  const connected = peer => peer.connectionState === 'connected' ||
    ['connected', 'completed'].includes(peer.iceConnectionState);
  const live = t => t && t.readyState === 'live' && t.enabled && !t.muted;
  const activePeers = () => [...peers].filter(connected);
  const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
  let muted = !!config.muted;
  let camera = typeof config.cameraEnabled === 'boolean' ? config.cameraEnabled : config.mode === 'video';
  let lastState = '';
  let launched = false;
  let opened = false;
  let sawEndButton = false;
  let missingEndSince = 0;
  let stopped = false;
  let startedAt = Date.now();
  let listening = !!config.listening;
  let ring = null;
  if (listening && window.top !== window) return;
  // The idle Facebook page can autoplay unrelated feed videos.
  document.addEventListener('play', e => {
    if (listening && e.target instanceof HTMLMediaElement && !e.target.srcObject) e.target.pause();
  }, true);

  const hasWv2 = () => !!(window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function');
  const sendEvent = payload => {
    try {
      if (hasWv2()) {
        window.chrome.webview.postMessage(JSON.stringify({ __chathub: 'event', ...payload }));
      } else if (typeof window.__chathubCallEvent === 'function') {
        window.__chathubCallEvent(JSON.stringify(payload));
      }
    } catch (_) {}
  };
  const sendFrame = (kind, b64) => {
    try {
      if (hasWv2()) {
        window.chrome.webview.postMessage(JSON.stringify({ __chathub: 'frame', kind, b64 }));
      } else if (typeof window.__chathubVideoFrame === 'function') {
        window.__chathubVideoFrame(JSON.stringify({ kind, b64 }));
      }
    } catch (_) {}
  };
  const diag = msg => sendEvent({ kind: 'diag', msg });
  const emit = (state, detail = '') => {
    if (state === lastState || stopped) return;
    lastState = state;
    sendEvent(detail ? { state, detail } : { state });
  };

  const normalize = s => (s || '').normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/đ/g, 'd').replace(/Đ/g, 'D').toLowerCase().replace(/\s+/g, ' ').trim();
  const label = el => normalize(el.getAttribute('aria-label') || el.getAttribute('title') || el.textContent);
  const buttons = () => [...document.querySelectorAll('button, [role="button"]')].filter(el =>
    el.getClientRects().length && !el.disabled && el.getAttribute('aria-disabled') !== 'true');
  const matchLabel = (lbl, wanted) => wanted.some(name =>
    lbl === name || lbl.startsWith(name + ' (') || lbl.startsWith(name + ' '));
  const find = names => {
    const wanted = names.map(normalize);
    return buttons().find(el => matchLabel(label(el), wanted));
  };
  const click = names => { const el = find(names); if (!el) return false; el.click(); return true; };

  const endLabels = [
    'Leave call', 'End call', 'Hang up', 'End video call', 'End audio call',
    'Kết thúc cuộc gọi', 'Rời khỏi cuộc gọi', 'Rời cuộc gọi', 'Cúp máy', 'Gác máy'
  ];
  const hangupButton = () => find(endLabels) ||
    (peers.size && buttons().find(el => ['leave','ket thuc','roi khoi'].includes(label(el)))) ||
    (!opened && find(['Cancel call','Hủy cuộc gọi','Hủy gọi']));
  const answerLabels = [
    'Answer', 'Accept', 'Join call', 'Join',
    'Trả lời', 'Chấp nhận', 'Tham gia cuộc gọi', 'Tham gia', 'Nghe máy', 'Nhận cuộc gọi', 'Bắt máy', 'Pick up'
  ];
  const voiceLabels = [
    'Start a voice call', 'Start an audio call', 'Voice call', 'Audio call',
    'Bắt đầu cuộc gọi thoại', 'Bắt đầu gọi thoại', 'Bắt đầu cuộc gọi âm thanh', 'Gọi thoại', 'Gọi âm thanh'
  ];
  const videoLabels = [
    'Start a video call', 'Video call',
    'Bắt đầu cuộc gọi video', 'Bắt đầu gọi video', 'Gọi video'
  ];

  const declineLabels = ['Decline', 'Reject call', 'Từ chối', 'Từ chối cuộc gọi', 'Không nghe'].map(normalize);
  function incomingDialog() {
    const visible = buttons();
    const answer = answerLabels.map(normalize);
    for (const decline of visible.filter(el => matchLabel(label(el), declineLabels))) {
      let box = decline.parentElement;
      for (let depth = 0; depth < 10 && box && box !== document.body; depth++, box = box.parentElement) {
        const accept = visible.find(el => box.contains(el) && matchLabel(label(el), answer));
        if (!accept) continue;
        const container = box.closest('[role="dialog"],[role="alertdialog"],[role="alert"]') || box;
        if (container === box && box.innerText.replace(accept.innerText, '').replace(decline.innerText, '').trim() === '') continue;
        const text = [container.getAttribute('aria-label'), container.innerText, label(accept), label(decline)].join(' ');
        const description = normalize(text);
        if (!/\b(call|calling|cuoc goi|dang goi|goi cho ban|goi video|goi thoai)\b/.test(description)) continue;
        const heading = container.querySelector('h1,h2,h3,[role="heading"],strong,[dir="auto"]');
        const name = (heading?.innerText || container.innerText.split('\n')[0] || '')
          .replace(/\s+(?:is calling|đang gọi|gọi cho bạn).*/i, '').trim().slice(0,120);
        return {accept, decline, caller:name || 'Messenger', video:/\bvideo\b/.test(description)};
      }
    }
    return null;
  }
  function checkIncoming() {
    const dialog = incomingDialog();
    if (ring && dialog && ring.caller === dialog.caller && ring.video === dialog.video) {
      Object.assign(ring, dialog, {last:Date.now()});
      return;
    }
    if (ring) {
      if (!dialog && Date.now() - ring.last < 1200) return;
      sendEvent({kind:'ring_end', id:ring.id});
      ring = null;
    }
    if (!dialog) return;
    ring = {...dialog, id:'web-' + crypto.randomUUID(), last:Date.now()};
    sendEvent({kind:'ring', id:ring.id, caller:ring.caller, video:ring.video});
  }

  const trackLocal = stream => {
    for (const track of stream.getTracks()) {
      localTracks.add(track);
      track.enabled = track.kind === 'audio' ? !muted : camera;
      track.addEventListener('ended', () => localTracks.delete(track), { once: true });
    }
    return stream;
  };
  if (navigator.mediaDevices && navigator.mediaDevices.getUserMedia) {
    const getUserMedia = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
    navigator.mediaDevices.getUserMedia = async constraints => {
      if (listening) throw new DOMException('Waiting for answer', 'NotAllowedError');
      let next = constraints;
      if (next && next.audio === true) {
        next = { ...next, audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true } };
      } else if (next && typeof next.audio === 'object' && next.audio !== null) {
        next = {
          ...next,
          audio: {
            echoCancellation: true,
            noiseSuppression: true,
            autoGainControl: true,
            ...next.audio
          }
        };
      }
      return trackLocal(await getUserMedia(next));
    };
  }
  if (window.RTCPeerConnection) {
    const Original = window.RTCPeerConnection;
    window.RTCPeerConnection = new Proxy(Original, {
      construct(Target, args) {
        const peer = Reflect.construct(Target, args);
        peers.add(peer);
        peer.addEventListener('track', ({track}) => {
          remoteTracks.add(track);
          track.addEventListener('ended', () => remoteTracks.delete(track), {once:true});
        });
        const check = () => {
          if (!listening && !stopped && connected(peer)) {
            if (!opened) diag('peer_connected');
            launched = opened = true;
            emit('open');
          }
        };
        peer.addEventListener('connectionstatechange', check);
        peer.addEventListener('iceconnectionstatechange', check);
        return peer;
      }
    });
  }

  // Popup creation inherits offscreen geometry for CDP fallback; WebView2 captures it via NewWindowRequested.
  const originalOpen = window.open;
  window.open = function(url, name, features) {
    return originalOpen.call(this, url, name, (features ? features + ',' : '') + 'left=-32000,top=-32000,width=960,height=720');
  };

  // The foreground ChatHub window owns the picker and the capture. This peer
  // receives its video only, without STUN/TURN or a chat message.
  let sharing = null;
  const sendingVideo = () => activePeers().flatMap(peer => peer.getTransceivers())
    .filter(t => ['sendrecv','sendonly'].includes(t.currentDirection) &&
      t.sender.track?.kind === 'video' && live(t.sender.track))
    .map(t => t.sender);
  const stopShareLabels = ['Stop sharing','Stop screen sharing','Dừng chia sẻ','Ngừng chia sẻ'];

  // Messenger can clone a display stream or its track before adding it to a peer.
  // Only follow clones of the display selected for this particular request.
  function rememberDisplay(session, source) {
    if (session.sources.has(source)) return source;
    session.sources.add(source);
    if (source instanceof MediaStream) {
      for (const track of source.getVideoTracks()) rememberDisplay(session, track);
    }
    const clone = source.clone.bind(source);
    source.clone = () => rememberDisplay(session, clone());
    return source;
  }
  // Messenger can publish a separate presentation or reuse its video sender.
  // Supply only the display already selected by the user in the foreground.
  if (navigator.mediaDevices?.getDisplayMedia) {
    const pickDisplay = navigator.mediaDevices.getDisplayMedia.bind(navigator.mediaDevices);
    navigator.mediaDevices.getDisplayMedia = async constraints => {
      if (!sharing?.presenting) return pickDisplay(constraints);
      sharing.requested = true;
      return rememberDisplay(sharing, sharing.stream);
    };
  }
  async function stopShare(detail = '') {
    const session = sharing;
    if (!session) return;
    sharing = null;
    clearTimeout(session.timeout);
    // Cancel can arrive between Messenger replacing the camera and our next poll.
    if (!session.active && session.cameras) {
      for (const [sender, original] of session.cameras) {
        if (!session.sources.has(sender.track)) continue;
        session.sender = sender;
        session.original = original;
        break;
      }
    }
    if (session.requested && !stopped) click(stopShareLabels);
    for (const source of session.sources) {
      if (source instanceof MediaStreamTrack) source.stop();
    }
    session.pc.close();
    session.stream?.getTracks().forEach(t => t.stop());
    if (session.original && !stopped) {
      try {
        if (session.replacing) await session.replacing;
        // A native stop may already have restored (or reacquired) the camera.
        // Only undo a replacement still owned by this share.
        if (session.sources.has(session.sender.track)) {
          const original = session.original;
          const restore = camera && original.readyState === 'live';
          await session.sender.replaceTrack(restore ? original : null);
          if (camera && !restore) detail = 'Bật lại camera để khôi phục hình ảnh.';
        }
      } catch (_) {
        if (session.sender.track === session.track) detail = 'Bật lại camera để khôi phục hình ảnh.';
      }
    }
    diag('share_stop ' + (detail || 'ok'));
    if (!stopped) sendEvent({kind:'share', id:session.id, sharing:false, detail});
  }

  function publishShare(session, sender, viaCamera, mode) {
    clearTimeout(session.timeout);
    session.sender = sender;
    session.track = sender.track;
    session.viaCamera = viaCamera;
    session.active = true;
    diag('share_start ' + mode);
    sendEvent({kind:'share', id:session.id, sharing:true, via_camera:viaCamera});
  }

  // A compositor can keep its output track even when its input changes.
  // Require Messenger's stop control and advancing outbound frames in that case.
  async function sentFrames(sender) {
    try {
      let frames = 0;
      (await sender.getStats()).forEach(report => {
        if (report.type === 'outbound-rtp') frames += report.framesSent || 0;
      });
      return frames;
    } catch (_) { return 0; }
  }

  async function startShare(id, offer, viaCamera = false) {
    if (stopped || sharing || !activePeers().length) {
      sendEvent({kind:'share', id, sharing:false, detail:'Chờ kết nối cuộc gọi ổn định rồi thử chia sẻ lại.'});
      return;
    }
    const pc = new NativePeer({iceServers:[]});
    const session = sharing = {id, pc, sources:new Set()};
    const fail = message => { if (sharing === session) stopShare(message); };
    session.timeout = setTimeout(() => fail('Không kết nối được luồng chia sẻ.'), 12000);
    pc.onconnectionstatechange = () => {
      if (['closed','failed','disconnected'].includes(pc.connectionState)) fail('Đã ngắt chia sẻ màn hình.');
    };
    pc.ontrack = async ({track}) => {
      if (sharing !== session || track.kind !== 'video') return;
      session.stream = new MediaStream([track]);
      session.track = track;
      track.onended = () => fail('');
      if (track.muted) await new Promise(resolve => track.addEventListener('unmute', resolve, {once:true}));
      if (sharing !== session || stopped) return;
      try {
        track.contentHint = 'detail';
        if (viaCamera) {
          // Explicit second picker, scoped to one already-transmitting video sender.
          const candidates = sendingVideo();
          if (!camera || candidates.length !== 1 || candidates[0].track.getSettings().displaySurface) {
            fail('Cần một camera đang phát để chia sẻ qua camera.');
            return;
          }
          session.sender = candidates[0];
          session.original = session.sender.track;
          session.sources.add(track);
          session.replacing = session.sender.replaceTrack(track);
          await session.replacing;
          if (sharing !== session || stopped) return;
          if (session.sender.track !== track || !live(track)) {
            fail('Không chuyển được hình ảnh camera sang màn hình.');
            return;
          }
          publishShare(session, session.sender, true, 'explicit_camera');
          return;
        }
        const labels = ['Share screen','Share your screen','Share my screen','Screen share','Chia sẻ màn hình'];
        document.body?.dispatchEvent(new MouseEvent('mousemove', {bubbles:true, clientX:480, clientY:360}));
        let present;
        for (let i = 0; i < 15 && !(present = find(labels)); i++) await delay(100);
        if (sharing !== session || stopped) return;
        if (!present || !navigator.mediaDevices?.getDisplayMedia) {
          fail('Messenger chưa hỗ trợ chia sẻ màn hình riêng trong cuộc gọi này.');
          return;
        }
        const cameras = session.cameras = new Map(sendingVideo().map(s => [s, s.track]));
        const hadStop = !!find(stopShareLabels);
        const initialFrames = new Map();
        session.presenting = true;
        present.click();
        for (let i = 0; i < 80; i++) {
          if (sharing !== session || stopped) return;
          const videos = sendingVideo();
          const sender = videos.find(s => session.sources.has(s.track));
          if (session.requested && sender) {
            session.original = cameras.get(sender);
            publishShare(session, sender, !!session.original, session.original ? 'reused' : 'separate');
            return;
          }
          if (session.requested && !hadStop && find(stopShareLabels)) {
            const changed = videos.filter(s => cameras.get(s) !== s.track);
            const candidate = changed.length === 1 ? changed[0] : videos.length === 1 ? videos[0] : null;
            if (candidate && !localTracks.has(candidate.track)) {
              const output = candidate.track;
              const frames = await sentFrames(candidate);
              if (sharing !== session || stopped) return;
              const baseline = initialFrames.get(output);
              if (baseline !== undefined && frames > baseline && candidate.track === output && live(output)) {
                publishShare(session, candidate, cameras.has(candidate), 'processed');
                return;
              }
              initialFrames.set(output, frames);
            }
          }
          await delay(100);
        }
        if (stopped || sharing !== session) return;
        diag('share_unconfirmed requested=' + !!session.requested + ' video=' + sendingVideo().length);
        fail('Messenger chưa phát màn hình đã chọn. Đã dừng chia sẻ.');
      } catch (_) { fail('Messenger không nhận được video màn hình.'); }
    };
    try {
      await pc.setRemoteDescription({type:'offer', sdp:offer});
      await pc.setLocalDescription(await pc.createAnswer());
      for (let i = 0; i < 50 && pc.iceGatheringState !== 'complete'; i++) await delay(40);
      if (sharing === session && !stopped) sendEvent({kind:'share', id, answer:pc.localDescription.sdp});
    } catch (_) { fail('Không tạo được kết nối chia sẻ màn hình.'); }
  }

  window.__chathubBridge = {
    startShare,
    respond(id, accept) {
      if (!listening) return;
      if (!ring || ring.id !== id) {
        if (accept) sendEvent({state:'failed', detail:'Cuộc gọi đến đã kết thúc.'});
        return;
      }
      const dialog = incomingDialog();
      if (!dialog || dialog.caller !== ring.caller || dialog.video !== ring.video) {
        if (accept) emit('failed', 'Cuộc gọi đến đã kết thúc.');
        return;
      }
      if (!accept) {
        dialog.decline.click();
        return;
      }
      listening = false;
      startCapture();
      camera = dialog.video;
      ring = null;
      startedAt = Date.now();
      launched = true;
      dialog.accept.click();
      emit('connecting');
    },
    stopShare(id) { if (sharing?.id === id) return stopShare(); },
    setMute(value) {
      muted = !!value;
      for (const track of localTracks) if (track.kind === 'audio') track.enabled = !muted;
      click(muted
        ? ['Mute', 'Mute microphone', 'Turn off microphone', 'Tắt micrô', 'Tắt micro', 'Tắt tiếng', 'Tắt mic']
        : ['Unmute', 'Unmute microphone', 'Turn on microphone', 'Bật micrô', 'Bật micro', 'Bật tiếng', 'Bật mic']);
      for (const track of localTracks) if (track.kind === 'audio') track.enabled = !muted;
    },
    setCamera(value) {
      camera = !!value;
      click(camera
        ? ['Turn on camera', 'Turn on video', 'Start video', 'Bật camera', 'Bật máy ảnh', 'Bật video']
        : ['Turn off camera', 'Turn off video', 'Stop video', 'Tắt camera', 'Tắt máy ảnh', 'Tắt video']);
      for (const track of localTracks) if (track.kind === 'video') track.enabled = camera;
    },
    async hangup() {
      if (stopped) return;
      stopped = true;
      clearInterval(poll);
      clearInterval(capture);
      // Allow Messenger to send leave/cancel over its own signalling connection.
      // Some builds auto-hide the toolbar until the pointer moves.
      for (const t of localTracks) t.enabled = false;
      if (sharing) sharing.stream?.getTracks().forEach(t => t.stop());
      let clicked = false;
      for (let i = 0; i < 7; i++) {
        const button = hangupButton() || (config.incoming && !opened && find(['Decline', 'Từ chối']));
        if (button) {
          button.click();
          clicked = button;
          diag('hangup_clicked');
          break;
        }
        document.body?.dispatchEvent(new MouseEvent('mousemove', {bubbles:true, clientX:480, clientY:360}));
        await delay(100);
      }
      if (clicked) {
        await delay(450);
        for (let i = 0; i < 8 && activePeers().length; i++) {
          const confirm = find(['Leave call', 'End call', 'Rời khỏi cuộc gọi', 'Kết thúc cuộc gọi']);
          if (confirm !== clicked && confirm?.closest('[role="dialog"],[role="alertdialog"]')) {
            confirm.click();
            clicked = confirm;
          }
          await delay(100);
        }
      } else if (opened) {
        diag('hangup_button_missing');
      }
      await stopShare();
      for (const track of localTracks) track.stop();
      for (const peer of peers) peer.close();
      diag('hangup_complete');
    }
  };

  const poll = setInterval(() => {
    if (sharing?.active && !stopped) {
      const output = sharing.sender.track;
      if (output !== sharing.track && sharing.sources.has(output)) sharing.track = output;
      if (output !== sharing.track || output.readyState !== 'live') stopShare();
    }
    if (!/^https:\/\/(www\.)?(facebook|messenger)\.com\//.test(location.href)) return;
    const p = (location.pathname || '').toLowerCase();
    if (p.startsWith('/login') || p.startsWith('/checkpoint') || p.startsWith('/two_step')) {
      diag('login_redirect');
      emit('failed', 'Phiên Messenger cần đăng nhập lại trước khi gọi.');
      clearInterval(poll);
      return;
    }
    if (listening) {
      if (document.readyState === 'loading') return;
      if (!lastState) {
        lastState = 'waiting';
        sendEvent({kind:'waiting'});
      }
      checkIncoming();
      return;
    }
    if (config.listening && !opened && Date.now() - startedAt > 30000) {
      emit('failed', 'Messenger không kết nối được cuộc gọi đến.');
      clearInterval(poll);
      return;
    }
    const endButton = hangupButton();
    if (endButton) {
      sawEndButton = true;
      missingEndSince = 0;
    }
    if (!launched && !opened) {
      // Handle incoming answer and outbound pre-join screens in call popups.
      const dialog = config.incoming && incomingDialog();
      const join = dialog?.accept || (p.includes('/groupcall/') || p.includes('/call/') ?
        find(answerLabels) : find(['Join call','Tham gia cuộc gọi','Answer call','Trả lời cuộc gọi']));
      if (join) {
        join.click();
        launched = true;
        diag('clicked_answer');
        emit('connecting');
      } else if (!endButton && !config.incoming && click(config.mode === 'video' ? videoLabels : voiceLabels)) {
        launched = true;
        diag(config.mode === 'video' ? 'clicked_video' : 'clicked_voice');
        emit('ringing');
      } else if (Date.now() - startedAt > 25000 && !endButton) {
        diag('button_timeout');
        emit('failed', 'Không tìm thấy nút gọi Messenger trong thời gian chờ. Hãy thử lại.');
        clearInterval(poll);
        return;
      }
    }
    const remoteLive = [...document.querySelectorAll('video,audio')].some(el =>
      el.readyState >= 2 && !el.paused && !el.muted && el.srcObject &&
      el.srcObject.getTracks().some(track => remoteTracks.has(track) || !localTracks.has(track)));
    const timer = endButton && [...document.querySelectorAll('[role="timer"],time')].some(el => /\b\d{1,2}:\d{2}\b/.test(el.textContent));
    if (remoteLive || timer) {
      launched = opened = true;
      emit('open');
    }
    if (sawEndButton && !endButton && !activePeers().length) {
      if (!missingEndSince) missingEndSince = Date.now();
      if (Date.now() - missingEndSince > 4000) emit('ended');
    }
    if (opened && peers.size && [...peers].every(peer => ['closed', 'failed'].includes(peer.connectionState))) emit('ended');
  }, 300);

  sendEvent({ kind: 'ready' });

  // Messenger often mutes *both* preview elements. Use the live WebRTC tracks,
  // independent of the DOM layout, autoplay state or whether a preview was hidden.
  const canvases = { remote: document.createElement('canvas'), local: document.createElement('canvas') };
  const previews = {};
  function preview(kind, track) {
    const old = previews[kind];
    if (old && old.track === track) return old.video;
    if (old) {
      old.video.srcObject = null;
      delete previews[kind];
    }
    if (!track) return null;
    const video = document.createElement('video');
    video.autoplay = video.muted = video.playsInline = true;
    video.srcObject = new MediaStream([track]);
    video.play().catch(() => {});
    previews[kind] = {track, video};
    return video;
  }
  let capture;
  function startCapture() {
    if (!capture) capture = setInterval(captureFrame, 1000 / 20);
  }
  if (!listening) startCapture();
  function captureFrame() {
    if (stopped) return;
    const pcs = activePeers();
    const remote = pcs.flatMap(pc => pc.getReceivers()).map(r => r.track)
      .find(t => t?.kind === 'video' && live(t));
    // Messenger may send a processed camera track instead of the original
    // getUserMedia track. Never use a display track as the camera preview.
    const local = camera && !sharing?.viaCamera && !sharing?.replacing && (
      sendingVideo().map(s => s.track).find(t => localTracks.has(t)) ||
      [...localTracks].reverse().find(t => t.kind === 'video' && live(t)) ||
      sendingVideo().map(s => s.track).find(t => !sharing?.sources.has(t) && !t.getSettings().displaySurface));
    for (const [kind, track] of [['remote', remote], ['local', local]]) {
      let video = preview(kind, track);
      let source = track;
      if (kind === 'local' && (!camera || sharing?.viaCamera || sharing?.replacing)) continue;
      if (!video || video.readyState < 2 || !video.videoWidth || !video.videoHeight) {
        // Fall back to a decoded element with an identified track, never an arbitrary muted video.
        const pool = kind === 'local' ? localTracks : remoteTracks;
        video = [...document.querySelectorAll('video')].find(el => el.readyState >= 2 &&
          el.videoWidth && el.videoHeight && el.srcObject?.getVideoTracks?.().some(t => pool.has(t) && live(t)));
        if (!video) continue;
        source = video.srcObject.getVideoTracks().find(t => pool.has(t) && live(t));
      }
      const canvas = canvases[kind];
      const item = previews[kind];
      const count = video.getVideoPlaybackQuality?.().totalVideoFrames;
      if (item && count && item.count === count && performance.now() - item.sent < 750) continue;
      const long = Math.max(video.videoWidth, video.videoHeight);
      const short = Math.min(video.videoWidth, video.videoHeight);
      const scale = kind === 'remote' ? Math.min(1, 1920 / long, 1080 / short) : Math.min(1, 720 / long);
      const width = Math.max(1, Math.round(video.videoWidth * scale));
      const height = Math.max(1, Math.round(video.videoHeight * scale));
      if (canvas.width !== width) canvas.width = width;
      if (canvas.height !== height) canvas.height = height;
      try {
        canvas.getContext('2d').drawImage(video, 0, 0, canvas.width, canvas.height);
        // Hidden WebViews can defer toBlob's idle callback beyond the two-second
        // MJPEG expiry. Encode on this tick so a delayed task cannot block a tile.
        const jpeg = canvas.toDataURL('image/jpeg', kind === 'remote' ? 0.88 : 0.82);
        if (!jpeg.startsWith('data:image/jpeg;base64,') || !live(source)) continue;
        sendFrame(kind, jpeg.slice(jpeg.indexOf(',') + 1));
        if (item) { item.count = count; item.sent = performance.now(); }
      } catch (_) {} // A track can lose its decoded frame while switching sources.
    }
  }
})();
