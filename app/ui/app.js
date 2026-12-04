// SID Share 화면
const T = window.__TAURI__;
const invoke = T.core.invoke;
const $ = (id) => document.getElementById(id);

let state = null;
let selectedPeer = null; // addr
let tab = 'all';
let staged = [];
let reqShown = null;     // 지금 보여주는 요청 id
let reqDir = null;       // 고른 저장 위치
let reqExtraDirs = [];   // "다른 폴더 찾기"로 고른 위치

const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const bytes = (b) => b >= 1e12 ? (b / 1e12).toFixed(2) + ' TB' : b >= 1e9 ? (b / 1e9).toFixed(1) + ' GB' : b >= 1e6 ? (b / 1e6).toFixed(1) + ' MB' : Math.max(0, Math.round(b / 1e3)) + ' KB';
const mbps = (b) => (b / 1e6).toFixed(0) + ' MB/s';
const eta = (s) => { s = Math.round(s); if (!isFinite(s) || s <= 0) return ''; if (s >= 3600) return `${Math.floor(s / 3600)}시간 ${Math.floor(s % 3600 / 60)}분 남음`; if (s >= 60) return `${Math.floor(s / 60)}분 ${s % 60}초 남음`; return `${s}초 남음`; };
const n = (x) => Number(x).toLocaleString('ko-KR');

function toast(msg) {
  const t = $('toast'); t.textContent = msg; t.hidden = false;
  clearTimeout(toast._t); toast._t = setTimeout(() => (t.hidden = true), 3500);
}

const ICON_PC = '<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><rect x="3" y="4" width="18" height="12" rx="1.5"/><path d="M9 20h6M12 16v4"/></svg>';
const ICON_MAC = '<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><rect x="4" y="4" width="16" height="11" rx="1.5"/><path d="M2 19h20"/></svg>';
const ICON_LINK = '<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1"/><path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/></svg>';
const OS = { windows: 'Windows', macos: 'macOS', linux: 'Linux', manual: 'IP 직접 연결' };

// ───────── 렌더링 ─────────

function render() {
  if (!state) return;
  $('me-name').textContent = state.me.name;
  $('me-ip').textContent = state.me.ip;
  $('ver').textContent = state.me.version;
  const le = $('listen-error');
  le.hidden = !state.listen_error; le.textContent = state.listen_error || '';

  // 기기
  if (selectedPeer && !state.peers.some((p) => p.addr === selectedPeer)) selectedPeer = null;
  if (!selectedPeer && state.peers.length === 1) selectedPeer = state.peers[0].addr;
  $('peer-count').textContent = state.peers.length;
  $('peers-empty').hidden = state.peers.length > 0;
  $('peers').innerHTML = state.peers.map((p) => `
    <button class="peer ${p.addr === selectedPeer ? 'on' : ''}" data-peer="${esc(p.addr)}">
      <span class="peer-icon">${p.manual ? ICON_LINK : p.os === 'macos' ? ICON_MAC : ICON_PC}</span>
      <span class="grow">
        <span class="peer-name" style="display:block">${esc(p.name)}</span>
        <span class="peer-meta" style="display:block">${esc(OS[p.os] || p.os)} · ${esc(p.addr.split(':')[0])}</span>
      </span>
      ${p.manual ? '' : '<span class="dot"></span>'}
    </button>`).join('');
  const peer = state.peers.find((p) => p.addr === selectedPeer);
  $('target-name').textContent = peer ? peer.name : (state.peers.length ? '왼쪽에서 받을 기기를 고르세요' : '기기를 찾는 중…');
  $('pick-folder').disabled = $('pick-files').disabled = !peer;
  $('drop').classList.toggle('disabled', !peer);
  $('drop-title').textContent = peer ? `${peer.name}에게 보낼 파일·폴더를 끌어다 놓으세요` : '받을 기기를 먼저 고르세요';

  // 탐색기 우클릭으로 들어온 항목
  if (state.staged.length) staged.push(...state.staged);
  $('staged').hidden = staged.length === 0;
  if (staged.length) {
    $('staged-count').textContent = staged.length;
    $('staged-names').textContent = staged.map((s) => s.split(/[\\/]/).pop()).join(', ');
    $('staged-send').disabled = !peer;
    $('staged-send').textContent = peer ? `${peer.name}에게 보내기` : '받을 기기를 고르세요';
  }

  renderQueue();
  renderRequest();
}

function jobLook(j) {
  const pct = j.total ? Math.min(100, (j.done / j.total) * 100) : (j.state === 'done' ? 100 : 0);
  const p = pct.toFixed(0) + '%';
  const verb = j.kind === 'send' ? '보내는 중' : '받는 중';
  switch (j.state) {
    case 'asking': return { cls: '', st: 'st-warn', label: '수락 대기', bar: '' };
    case 'connecting': return { cls: '', st: '', label: j.kind === 'send' ? '연결 중' : '대기', bar: '' };
    case 'running': return { cls: '', st: 'st-ok', label: `${verb} ${p}`, bar: '' };
    case 'retrying': return { cls: 'warn', st: 'st-warn', label: '자동 재개 대기', bar: 'warn' };
    case 'interrupted': return { cls: 'warn', st: 'st-warn', label: '자동 재개 대기', bar: 'warn' };
    case 'paused': return { cls: 'warn', st: 'st-warn', label: `일시정지 ${p}`, bar: 'warn' };
    case 'done': return { cls: '', st: 'st-ok', label: '완료 · 검증됨', bar: 'done' };
    case 'declined': return { cls: 'err', st: 'st-err', label: '거절됨', bar: 'err' };
    default: return { cls: 'err', st: 'st-err', label: '실패', bar: 'err' };
  }
}

const ACTIVE = ['asking', 'connecting', 'running', 'retrying', 'interrupted', 'paused'];

function renderQueue() {
  const jobs = state.jobs;
  const active = jobs.filter((j) => ACTIVE.includes(j.state));
  const done = jobs.filter((j) => !ACTIVE.includes(j.state));
  $('cnt-all').textContent = jobs.length;
  $('cnt-active').textContent = active.length;
  $('cnt-done').textContent = done.length;
  const list = tab === 'active' ? active : tab === 'done' ? done : jobs;
  $('queue-empty').hidden = list.length > 0;

  let up = 0, down = 0;
  for (const j of jobs) if (j.state === 'running') (j.kind === 'send' ? (up += j.speed) : (down += j.speed));
  $('up').textContent = mbps(up);
  $('down').textContent = mbps(down);

  $('queue').innerHTML = list.map((j) => {
    const L = jobLook(j);
    const pct = j.total ? Math.min(100, (j.done / j.total) * 100) : 0;
    const arrow = j.state === 'done' ? '✓' : j.kind === 'send' ? '↑' : '↓';
    const dirCls = L.cls || j.kind;
    const peer = j.kind === 'send' ? `→ ${j.peer}` : `← ${j.peer}`;
    let detail = `${bytes(j.done)} / ${bytes(j.total)} · ${n(j.files)}개 파일`;
    if (j.state === 'running' && j.speed > 0) detail += ` · ${mbps(j.speed)} · ${eta((j.total - j.done) / j.speed)}`;
    if (j.message && j.state !== 'running') detail = j.message;
    else if (j.message && j.state === 'running' && j.speed === 0) detail += ` · ${j.message}`;
    if (j.state === 'done') detail = `${bytes(j.total)} · ${n(j.files)}개 파일 · ${j.message}`;
    let actions = '';
    if (j.kind === 'send' && ['running', 'connecting', 'retrying'].includes(j.state)) actions += `<button class="icon-btn" data-act="pause" data-id="${j.id}" aria-label="일시정지" title="일시정지"><svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><rect x="2" y="1" width="3" height="10" fill="currentColor"/><rect x="7" y="1" width="3" height="10" fill="currentColor"/></svg></button>`;
    if (j.kind === 'send' && ['paused', 'failed'].includes(j.state)) actions += `<button class="icon-btn" data-act="resume" data-id="${j.id}" aria-label="이어서 보내기" title="이어서 보내기"><svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M3 1l8 5-8 5z" fill="currentColor"/></svg></button>`;
    if (j.kind === 'recv' && j.dest) actions += `<button class="icon-btn" data-act="open" data-path="${esc(j.dest)}" aria-label="폴더 열기" title="폴더 열기"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M3 7h6l2 2h10v10H3z"/></svg></button>`;
    if (!ACTIVE.includes(j.state) || j.state === 'paused') actions += `<button class="icon-btn" data-act="remove" data-id="${j.id}" aria-label="목록에서 지우기" title="목록에서 지우기"><svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M2 2l8 8M10 2L2 10" stroke="currentColor" stroke-width="1.6"/></svg></button>`;
    return `
      <div class="job">
        <div class="job-dir ${dirCls}">${arrow}</div>
        <div class="grow">
          <div class="job-top"><span class="job-title">${esc(j.title)}</span><span class="job-peer">${esc(peer)}</span></div>
          <div class="bar ${L.bar}"><div style="width:${j.state === 'done' ? 100 : pct}%"></div></div>
          <div class="job-bottom"><span title="${esc(detail)}">${esc(detail)}</span><span class="job-state ${L.st}">${L.label}</span></div>
          ${j.warn ? `<div class="job-warn">누락 프레임: ${esc(j.warn)}</div>` : ''}
        </div>
        <div class="job-actions">${actions}</div>
      </div>`;
  }).join('');
}

function renderRequest() {
  const r = state.requests[0];
  const box = $('req');
  if (!r) { box.hidden = true; reqShown = null; return; }
  const fresh = reqShown !== r.id;
  if (fresh) {
    reqShown = r.id;
    reqDir = r.suggested || null;
    reqExtraDirs = [];
    $('req-remember').checked = false;
    $('req-title').textContent = `${r.from_name} 님이 파일을 보내려고 합니다`;
    $('req-sub').textContent = `${r.from_ip}`;
    $('req-total').textContent = bytes(r.total);
    $('req-files').textContent = n(r.files);
    $('req-remember-label').textContent = `${r.from_name} 님에게 받을 때 이 위치 기억하기`;
    $('req-groups').innerHTML = r.groups.map((g) => `
      <div class="group">
        <span class="tag ${g.tag}">${g.tag}</span>
        <div class="grow">
          <div class="group-label">${esc(g.label)}</div>
          <div class="group-detail ${g.warn ? 'w' : ''}">${esc(g.warn || g.detail)}</div>
        </div>
        <span class="num muted sm">${bytes(g.bytes)}</span>
      </div>`).join('');
  }
  $('req-more').textContent = state.requests.length - 1;
  const dirs = [];
  const seen = new Set();
  for (const d of [...reqExtraDirs, ...(r.suggested ? [{ path: r.suggested }] : []), ...state.recent_dirs]) {
    if (seen.has(d.path)) continue; seen.add(d.path); dirs.push(d);
  }
  for (const d of dirs) if (d.free == null) { const f = state.recent_dirs.find((x) => x.path === d.path); if (f) d.free = f.free; }
  $('req-dirs').innerHTML = dirs.length ? dirs.map((d) => {
    const low = d.free != null && d.free < r.total;
    const free = d.free == null ? '' : low ? `${bytes(d.free)} 남음 · 부족` : `${bytes(d.free)} 남음`;
    return `<button class="dir ${d.path === reqDir ? 'on' : ''}" data-dir="${esc(d.path)}">
      <span class="radio"></span>
      <span class="grow dir-path">${esc(d.path)}</span>
      <span class="dir-free ${low ? 'low' : ''}">${free}</span>
    </button>`;
  }).join('') : '<div class="dirs-empty">"다른 폴더 찾기"로 저장할 폴더를 고르세요</div>';
  const sel = dirs.find((d) => d.path === reqDir);
  $('req-accept').disabled = !reqDir || (sel && sel.free != null && sel.free < r.total);
  box.hidden = false;
}

// ───────── 동작 ─────────

async function refresh() {
  try { state = await invoke('get_state'); render(); } catch (e) { console.error(e); }
}

function loop() {
  refresh().finally(() => setTimeout(loop, document.visibilityState === 'visible' ? 400 : 2000));
}

async function sendTo(addr, paths) {
  const p = state.peers.find((x) => x.addr === addr);
  if (!p || !paths.length) return;
  try {
    await invoke('send_paths', { peerName: p.name, peerAddr: p.addr, paths });
    toast(`${p.name}에게 보내기 시작`);
    refresh();
  } catch (e) { toast(String(e)); }
}

async function pick(directory) {
  return invoke('plugin:dialog|open', { options: { directory, multiple: true, title: directory ? '보낼 폴더' : '보낼 파일' } });
}

$('peers').addEventListener('click', (e) => {
  const b = e.target.closest('[data-peer]'); if (!b) return;
  selectedPeer = b.dataset.peer; render();
});

$('pick-files').onclick = async () => { const r = await pick(false); if (r) sendTo(selectedPeer, [].concat(r)); };
$('pick-folder').onclick = async () => { const r = await pick(true); if (r) sendTo(selectedPeer, [].concat(r)); };
$('staged-clear').onclick = () => { staged = []; render(); };
$('staged-send').onclick = () => { const s = staged; staged = []; sendTo(selectedPeer, s); };

$('tabs').addEventListener('click', (e) => {
  const b = e.target.closest('[data-tab]'); if (!b) return;
  tab = b.dataset.tab;
  for (const x of $('tabs').children) x.classList.toggle('on', x === b);
  renderQueue();
});

$('queue').addEventListener('click', async (e) => {
  const b = e.target.closest('[data-act]'); if (!b) return;
  const { act, id, path } = b.dataset;
  if (act === 'pause') await invoke('pause_job', { id });
  if (act === 'resume') await invoke('resume_job', { id });
  if (act === 'remove') await invoke('remove_job', { id });
  if (act === 'open') await invoke('reveal', { path });
  refresh();
});

// 받기 요청
$('req-dirs').addEventListener('click', (e) => {
  const b = e.target.closest('[data-dir]'); if (!b) return;
  reqDir = b.dataset.dir; renderRequest();
});
$('req-browse').onclick = async () => {
  const d = await invoke('plugin:dialog|open', { options: { directory: true, multiple: false, title: '저장할 폴더' } });
  if (!d) return;
  const free = await invoke('free_space', { path: d });
  reqExtraDirs = [{ path: d, free }, ...reqExtraDirs.filter((x) => x.path !== d)];
  reqDir = d; renderRequest();
};
$('req-accept').onclick = async () => {
  if (!reqShown || !reqDir) return;
  try { await invoke('respond', { id: reqShown, dir: reqDir, remember: $('req-remember').checked }); } catch (e) { toast(String(e)); }
  reqShown = null; refresh();
};
$('req-decline').onclick = async () => {
  if (!reqShown) return;
  await invoke('respond', { id: reqShown, dir: null, remember: false }).catch(() => {});
  reqShown = null; refresh();
};

// IP 직접 연결
$('manual-open').onclick = () => { $('manual-form').hidden = false; $('manual-open').hidden = true; $('manual-addr').focus(); };
$('manual-cancel').onclick = () => { $('manual-form').hidden = true; $('manual-open').hidden = false; };
$('manual-form').onsubmit = async (e) => {
  e.preventDefault();
  try {
    await invoke('add_manual_peer', { name: $('manual-name').value, addr: $('manual-addr').value.trim() });
    $('manual-form').reset(); $('manual-cancel').onclick(); refresh();
  } catch (err) { toast(String(err)); }
};

// 이름 바꾸기
$('me').onclick = () => { $('rename-input').value = state?.me.name || ''; $('rename').hidden = false; $('rename-input').select(); };
$('rename-cancel').onclick = () => ($('rename').hidden = true);
$('rename-form').onsubmit = async (e) => {
  e.preventDefault();
  await invoke('set_name', { name: $('rename-input').value });
  $('rename').hidden = true; toast('저장했어요. 앱을 다시 켜면 다른 PC에 새 이름으로 보여요.'); refresh();
};

// 끌어다 놓기: 기기 위에 놓으면 그 기기로, 다른 곳에 놓으면 선택한 기기로
function peerAt(pos) {
  if (!pos) return null;
  const r = window.devicePixelRatio || 1;
  const el = document.elementFromPoint(pos.x / r, pos.y / r);
  return el?.closest('[data-peer]')?.dataset.peer || null;
}
T.webview.getCurrentWebview().onDragDropEvent((ev) => {
  const p = ev.payload;
  document.querySelectorAll('.peer.drop-over').forEach((x) => x.classList.remove('drop-over'));
  if (p.type === 'enter' || p.type === 'over') {
    $('drop').classList.add('over');
    const a = peerAt(p.position);
    if (a) document.querySelector(`[data-peer="${CSS.escape(a)}"]`)?.classList.add('drop-over');
  } else if (p.type === 'leave') {
    $('drop').classList.remove('over');
  } else if (p.type === 'drop') {
    $('drop').classList.remove('over');
    const target = peerAt(p.position) || selectedPeer;
    if (target) { selectedPeer = target; sendTo(target, p.paths); }
    else { staged.push(...p.paths); render(); toast('받을 기기를 고른 뒤 "보내기"를 누르세요'); }
  }
});

loop();
