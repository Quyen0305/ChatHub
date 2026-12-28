const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const html = fs.readFileSync(path.join(__dirname, '../src/ui.html'), 'utf8');
const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];

function setup() {
  const elements = new Map();
  const node = id => {
    if (!elements.has(id)) elements.set(id, {
      hidden: id === 'settingsPopover', innerHTML: '', textContent: '',
      setAttribute() {}, addEventListener(event, handler) { this[event] = handler; }
    });
    return elements.get(id);
  };
  const context = vm.createContext({
    document: { getElementById: node }, clearTimeout() {},
    state: { meta_state: 2, zalo_state: 2, meta_has_session: true, zalo_has_session: true },
    pendingLogoutTarget: null, logoutInProgress: false, lastSettingsPopoverHtml: '',
    notificationsEnabled: true, soundEnabled: true, selectedKey: 'zalo:self:z1',
    localOptimisticCall: { platform: 'zalo' }, dismissedSyncBannerSig: 'old',
    draftsByKey: new Map([['messenger:self:m1', 'meta draft'], ['zalo:self:z1', 'zalo draft']]),
    replyDrafts: new Map([['messenger:self:m1', {id:'original'}], ['zalo:self:z1', {id:'source'}]]),
    dirtyDraftKeys: new Set(['messenger:self:m1', 'zalo:self:z1']),
    pendingDraftSync: { key: 'zalo:self:z1', index: 1, text: 'zalo draft' }, draftSyncTimer: 1,
    getZaloSyncUiState: () => ({}), escapeHtml: s => s,
    updateContent: (element, value) => { element.innerHTML = value; },
    getEffectiveActiveCall: () => context.localOptimisticCall,
    stopCallMediaTracks: () => { context.stopped++; }, stopped: 0,
    showToast: (message, kind) => context.toasts.push({ message, kind }), toasts: [],
    renderUI: () => { context.rendered++; }, rendered: 0,
    scheduleReadVisibility() {},
    forgetGallery(platform) { context.forgotten = platform; },
    flushDraftSync() {},
    apiPost: async payload => { context.requests.push(payload); return { ok: true }; }, requests: []
  });
  vm.runInContext(script.slice(script.indexOf('function renderSettingsPopover()'), script.indexOf('function formatMemberRoleLabel(')), context);
  vm.runInContext(script.slice(script.indexOf('const settingsBtn ='), script.indexOf('// Chat header actions')), context);
  const click = action => node('settingsPopover').click({ target: {
    closest: selector => selector === '[data-popover-action]' ? { dataset: { popoverAction: action } } : null
  } });
  context.toggleSettingsPopover(true);
  return { context, node, click };
}

test('embedded UI JavaScript parses', () => { new vm.Script(script); });

test('offline saved sessions expose per-account and full logout actions', () => {
  const { context: c, node } = setup();
  for (const platform of ['messenger', 'zalo', 'all', 'none']) {
    c.state = { meta_state: 0, zalo_state: 0,
      meta_has_session: ['messenger', 'all'].includes(platform),
      zalo_has_session: ['zalo', 'all'].includes(platform) };
    c.renderSettingsPopover();
    const body = node('settingsPopoverBody').innerHTML;
    assert.equal(body.includes('data-popover-action="logout-meta"'), c.state.meta_has_session);
    assert.equal(body.includes('data-popover-action="logout-zalo"'), c.state.zalo_has_session);
    assert.equal(body.includes('data-popover-action="logout-all"'), platform !== 'none');
  }
});

test('logout requires inline confirmation; cancel and close clear pending target', async () => {
  const { context: c, node, click } = setup();
  await click('logout-meta');
  assert.equal(c.pendingLogoutTarget, 'messenger');
  assert.match(node('settingsPopoverBody').innerHTML, /Xác nhận đăng xuất/);
  assert.equal(c.requests.length, 0);
  await click('logout-cancel');
  assert.equal(c.pendingLogoutTarget, null);
  await click('logout-zalo');
  c.toggleSettingsPopover(false);
  assert.equal(c.pendingLogoutTarget, null);
  c.toggleSettingsPopover(true);
  assert.doesNotMatch(node('settingsPopoverBody').innerHTML, /data-popover-action="logout-confirm"/);
});

for (const platform of ['messenger', 'zalo', 'all']) {
  for (const selected of ['messenger', 'zalo']) {
    test(`${platform} logout clears only targeted selection, call and drafts (${selected} selected)`, async () => {
      const { context: c, node, click } = setup();
      c.selectedKey = `${selected}:self:thread`;
      c.localOptimisticCall = { platform: selected };
      const targeted = p => platform === 'all' || platform === p;
      await click(platform === 'messenger' ? 'logout-meta' : `logout-${platform}`);
      await click('logout-confirm');
      assert.equal(c.requests.length, 1);
      assert.equal(c.requests[0].action, 'logout');
      assert.equal(c.requests[0].platform, platform);
      assert.equal(c.selectedKey, targeted(selected) ? null : `${selected}:self:thread`);
      assert.equal(c.localOptimisticCall?.platform || null, targeted(selected) ? null : selected);
      assert.equal(c.stopped, targeted(selected) ? 1 : 0);
      for (const [p, id] of [['messenger', 'm1'], ['zalo', 'z1']]) {
        assert.equal(c.draftsByKey.has(`${p}:self:${id}`), !targeted(p));
        assert.equal(c.replyDrafts.has(`${p}:self:${id}`), !targeted(p));
        assert.equal(c.dirtyDraftKeys.has(`${p}:self:${id}`), !targeted(p));
      }
      assert.equal(c.pendingDraftSync === null, targeted('zalo'));
      assert.equal(c.dismissedSyncBannerSig, targeted('zalo') ? '' : 'old');
      assert.equal(c.pendingLogoutTarget, null);
      assert.equal(node('settingsPopover').hidden, true);
      assert.equal(c.rendered, 1);
      assert.match(c.toasts.at(-1).message, /Đã đăng xuất/);
    });
  }
}

test('failed logout keeps confirmation, selection, calls and drafts intact', async () => {
  const { context: c, node, click } = setup();
  c.apiPost = async () => ({ ok: false, error: 'Không thể xóa zalo.session' });
  await click('logout-zalo');
  await click('logout-confirm');
  assert.equal(node('settingsPopover').hidden, false);
  assert.equal(c.pendingLogoutTarget, 'zalo');
  assert.equal(c.logoutInProgress, false);
  assert.equal(c.selectedKey, 'zalo:self:z1');
  assert.equal(c.localOptimisticCall.platform, 'zalo');
  assert.equal(c.draftsByKey.size, 2);
  assert.equal(c.stopped, 0);
  assert.equal(c.toasts.at(-1).kind, 'error');
});

test('confirmation disables repeated requests while logout is pending', async () => {
  const { context: c, node, click } = setup();
  let finish;
  c.apiPost = () => new Promise(resolve => { finish = resolve; });
  await click('logout-all');
  const pending = click('logout-confirm');
  assert.equal(c.logoutInProgress, true);
  assert.match(node('settingsPopoverBody').innerHTML, /data-popover-action="logout-confirm" disabled/);
  await click('logout-meta');
  assert.equal(c.pendingLogoutTarget, 'all');
  finish({ ok: true });
  await pending;
  assert.equal(c.logoutInProgress, false);
});

test('draft sync resolves current thread index after another account is removed', async () => {
  const { context: c } = setup();
  c.demoMode = false;
  c.activeThreads = () => [{ platform: 'zalo', account_id: 'self', id: 'z1' }];
  c.threadKey = t => `${t.platform}:${t.account_id}:${t.id}`;
  vm.runInContext(script.slice(script.indexOf('function flushDraftSync()'), script.indexOf('function syncComposerDraftForSelected()')), c);
  c.logoutInProgress = true;
  c.flushDraftSync();
  assert.equal(c.requests.length, 0);
  assert.equal(c.pendingDraftSync.key, 'zalo:self:z1');
  c.logoutInProgress = false;
  c.flushDraftSync();
  await Promise.resolve();
  assert.equal(c.requests[0].index, 0);
  c.pendingDraftSync = { key: 'messenger:self:m1', index: 0, text: 'deleted account' };
  c.flushDraftSync();
  assert.equal(c.requests.length, 1);
});
