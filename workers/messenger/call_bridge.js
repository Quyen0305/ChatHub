// Runs before Messenger scripts in both thread and call popup documents.
// Supports both ChatHub's embedded WebView2 bridge (window.chrome.webview.postMessage)
// and the fallback headless CDP bindings (__chathubCallEvent / __chathubVideoFrame).
(() => {
  if (window.__chathubBridge) return;
  const config = window.__chathubCallConfig || {};
  const localTracks = new Set();
  const remoteTracks = new Set();
  const peers = new Set();
  let muted = !!config.muted;
  let camera = typeof config.cameraEnabled === 'boolean' ? config.cameraEnabled : config.mode === 'video';
  let lastState = '';
  let launched = false;
  let opened = false;
  let sawEndButton = false;
  let missingEndSince = 0;
  let stopped = false;
  const startedAt = Date.now();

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
    'Leave call', 'End call', 'Hang up', 'Decline',
    'Kết thúc cuộc gọi', 'Rời khỏi cuộc gọi', 'Rời cuộc gọi', 'Kết thúc', 'Cúp máy', 'Gác máy'
  ];
  const answerLabels = [
    'Answer', 'Accept', 'Join call', 'Join',
    'Trả lời', 'Chấp nhận', 'Tham gia cuộc gọi', 'Tham gia'
  ];
  const voiceLabels = [
    'Start a voice call', 'Start an audio call', 'Voice call', 'Audio call',
    'Bắt đầu cuộc gọi thoại', 'Bắt đầu gọi thoại', 'Bắt đầu cuộc gọi âm thanh', 'Gọi thoại', 'Gọi âm thanh'
  ];
  const videoLabels = [
    'Start a video call', 'Video call',
    'Bắt đầu cuộc gọi video', 'Bắt đầu gọi video', 'Gọi video'
  ];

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
        peer.addEventListener('track', event => remoteTracks.add(event.track));
        const check = () => {
          if (peer.connectionState === 'connected' || peer.iceConnectionState === 'connected' || peer.iceConnectionState === 'completed') {
            opened = true;
            diag('peer_connected');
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

  window.__chathubBridge = {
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
    hangup() {
      click(endLabels);
      for (const track of localTracks) track.stop();
      for (const peer of peers) peer.close();
      stopped = true;
      clearInterval(poll);
      clearInterval(capture);
    }
  };

  const poll = setInterval(() => {
    if (!/^https:\/\/(www\.)?(facebook|messenger)\.com\//.test(location.href)) return;
    const p = (location.pathname || '').toLowerCase();
    if (p.startsWith('/login') || p.startsWith('/checkpoint') || p.startsWith('/two_step')) {
      diag('login_redirect');
      emit('failed', 'Phiên Messenger cần đăng nhập lại trước khi gọi.');
      clearInterval(poll);
      return;
    }
    const endButton = find(endLabels);
    if (endButton) {
      sawEndButton = true;
      missingEndSince = 0;
    }
    if (!launched) {
      // Handle incoming answer and outbound pre-join screens in call popups.
      if (click(answerLabels)) {
        launched = true;
        diag('clicked_answer');
        emit('connecting');
      } else if (!config.incoming && click(config.mode === 'video' ? videoLabels : voiceLabels)) {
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
      opened = true;
      emit('open');
    }
    if (sawEndButton && !endButton) {
      if (!missingEndSince) missingEndSince = Date.now();
      if (Date.now() - missingEndSince > 4000) emit('ended');
    }
    if (opened && peers.size && [...peers].every(peer => ['closed', 'failed'].includes(peer.connectionState))) emit('ended');
  }, 300);

  sendEvent({ kind: 'ready' });

  const canvases = { remote: document.createElement('canvas'), local: document.createElement('canvas') };
  const capture = setInterval(() => {
    const videos = [...document.querySelectorAll('video')].filter(el => el.readyState >= 2 && el.videoWidth > 0);
    if (!videos.length) return;
    const isLocal = el => {
      const tracks = el.srcObject ? el.srcObject.getVideoTracks() : [];
      if (tracks.some(t => remoteTracks.has(t))) return false;
      return tracks.some(t => localTracks.has(t)) || el.muted;
    };
    const largest = list => list.sort((a, b) => b.videoWidth * b.videoHeight - a.videoWidth * a.videoHeight)[0];
    for (const [kind, video] of [['remote', largest(videos.filter(el => !isLocal(el)))], ['local', largest(videos.filter(isLocal))]]) {
      if (!video || (kind === 'local' && !camera)) continue;
      const canvas = canvases[kind];
      const scale = Math.min(1, 1280 / video.videoWidth, 720 / video.videoHeight);
      canvas.width = Math.max(1, Math.round(video.videoWidth * scale));
      canvas.height = Math.max(1, Math.round(video.videoHeight * scale));
      try {
        canvas.getContext('2d').drawImage(video, 0, 0, canvas.width, canvas.height);
        const dataUrl = canvas.toDataURL('image/jpeg', 0.82);
        const comma = dataUrl.indexOf(',');
        if (comma > 0) sendFrame(kind, dataUrl.slice(comma + 1));
      } catch (_) {} // Cross-origin or not-yet-decoded frames cannot be captured.
    }
  }, 1000 / 20);
})();
