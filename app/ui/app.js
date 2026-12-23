// SID Share 화면
const T = window.__TAURI__;
const invoke = T.core.invoke;
const $ = (id) => document.getElementById(id);

let state = null;
const selected = new Set(); // 고른 기기 주소들
let autoPicked = false;
let dragOver = null;        // 끌어다 놓는 중 포인터 아래 기기
const openGroups = new Set();
const closedGroups = new Set();
const isPhone = (p) => p.os === 'ios';
const peerIcon = (p) => (p.manual ? ICON_LINK : isPhone(p) ? PH_IC : p.os === 'macos' ? ICON_MAC : ICON_PC);
const usable = (p) => p.compat !== 'peer_old' && p.compat !== 'me_old';
// 꺼져 있는 기기는 'off:ID' 를 주소 자리에 써서 고른다 (예약 전송)
const offPeers = () => (state?.offline || []).map((k) => ({ ...k, addr: 'off:' + k.id, real: k.addr, offline: true, compat: 'unknown' }));
const allPeers = () => [...(state?.peers || []), ...offPeers()];
const chosenPeers = () => allPeers().filter((p) => selected.has(p.addr));
let openMenu = null;      // ⋯ 메뉴가 열린 기기
let spKey = null;         // 속도 테스트 상대
let spDisk = null;        // 속도 테스트 디스크
const LINK = { wired: '유선', wifi: 'Wi-Fi', vpn: 'VPN', other: '' };
const slowOf = (p) => p.last_speed && p.usual_speed && p.last_speed < p.usual_speed * 0.6;
function speedTag(p) {
  if (!p.last_speed) return '';
  return `<span class="speed-tag ${slowOf(p) ? 'slow' : ''}">${mbps(p.last_speed)}${slowOf(p) ? ' · 느림' : ''}</span>`;
}
function peerMenu(p) {
  const info = [p.ver ? 'v' + p.ver : '', OS[p.os] || '', p.link ? LINK[p.link] : ''].filter(Boolean).join(' · ');
  const last = p.last_speed ? `마지막 측정 ${mbps(p.last_speed)} · ${p.last_tested}` : '아직 속도를 측정하지 않았어요';
  return `<div class="peer-menu">
    <div class="pm-head">${esc(p.name)}</div>
    <button data-pm="send" data-addr="${esc(p.addr)}"><svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M12 19V5M6 11l6-6 6 6"/></svg>이 기기에만 보내기</button>
    <button data-pm="speed" data-addr="${esc(p.addr)}"><svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M12 14l4-4"/><path d="M3.5 18a9 9 0 1 1 17 0"/></svg>이 기기와 속도 테스트</button>
    <button data-pm="probe" data-addr="${esc(p.addr)}"><svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M5 12.5a10 10 0 0 1 14 0M8.5 16a5 5 0 0 1 7 0"/><circle cx="12" cy="19.5" r="1"/></svg>연결 테스트</button>
    <div class="pm-info">${esc(info)}<br>${esc(last)}</div>
  </div>`;
}
const CHECK = '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="#2B2D2F" stroke-width="4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12l5 5 9-10"/></svg>';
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

  // 기기 (체크박스로 여러 명 선택)
  // 골라 둔 꺼진 기기가 켜지면 선택을 그대로 옮긴다
  for (const p of state.peers) if (selected.delete('off:' + p.id)) selected.add(p.addr);
  const live = new Set(allPeers().map((p) => p.addr));
  for (const x of [...selected]) if (!live.has(x)) selected.delete(x);
  if (!selected.size && state.peers.length === 1 && !autoPicked) { selected.add(state.peers[0].addr); autoPicked = true; }
  $('peer-count').textContent = state.peers.length;
  $('peers-empty').hidden = state.peers.length > 0;
  const okPeers = state.peers.filter(usable);
  const allOn = okPeers.length > 0 && okPeers.every((p) => selected.has(p.addr));
  $('select-all').hidden = okPeers.length < 2;
  $('offline').hidden = !state.offline.length;
  $('offline').innerHTML = state.offline.length ? '<div class="off-head">꺼져 있음 · 고르면 예약 전송</div>' + offPeers().map((p) => `
    <div class="peer-row off ${selected.has(p.addr) ? 'on' : ''} ${dragOver === p.addr ? 'drop-over' : ''}" data-row="${esc(p.addr)}">
      <button class="peer-check" data-check="${esc(p.addr)}" aria-label="${esc(p.name)} 선택"><span class="box">${selected.has(p.addr) ? CHECK : ''}</span></button>
      <button class="peer" data-peer="${esc(p.addr)}">
        <span class="peer-icon">${peerIcon(p)}</span>
        <span class="grow"><span class="peer-name" style="display:block">${esc(p.name)}</span><span class="peer-meta" style="display:block">${isPhone(p) ? '아이폰 · 앱을 켜면 보내요' : `마지막으로 본 날 ${esc(p.seen.slice(5))}`}</span></span>
      </button>
      <button class="icon-btn off-x" data-forget="${esc(p.id)}" aria-label="목록에서 지우기" title="목록에서 지우기">${IC_X}</button>
    </div>`).join('') : '';
  $('select-all').textContent = allOn ? '선택 해제' : '전체 선택';
  $('peers').innerHTML = state.peers.map((p) => {
    const on = selected.has(p.addr);
    const old = !usable(p);
    return `
    <div class="peer-row ${on ? 'on' : ''} ${old ? 'old' : ''} ${dragOver === p.addr ? 'drop-over' : ''}" data-row="${esc(p.addr)}">
      <button class="peer-check" data-check="${esc(p.addr)}" aria-label="${esc(p.name)} 선택" title="${old ? '버전이 달라 고를 수 없어요' : '여러 명 고르기'}" ${old ? 'disabled' : ''}><span class="box">${on ? CHECK : ''}</span></button>
      <button class="peer" data-peer="${esc(p.addr)}">
        <span class="peer-icon">${peerIcon(p)}</span>
        <span class="grow">
          <span class="peer-name" style="display:block">${esc(p.name)}</span>
          <span class="peer-meta" style="display:block">${dragOver === p.addr ? '<b class="st-ok">여기에 놓으면 이 기기에만 보내요</b>' : isPhone(p) ? '아이폰 · 앱 켜짐' : `${esc(OS[p.os] || p.os)} · ${p.ver ? 'v' + esc(p.ver) : esc(p.addr.split(':')[0])}${p.compat === 'peer_old' ? '<span class="ver-tag">업데이트 필요</span>' : p.compat === 'me_old' ? '<span class="ver-tag">이 PC가 옛 버전</span>' : ''}${speedTag(p)}`}</span>
        </span>
      </button>
      ${isPhone(p) ? '' : `<button class="peer-more ${openMenu === p.addr ? 'on' : ''}" data-more="${esc(p.addr)}" aria-label="${esc(p.name)} 메뉴"><svg width="16" height="16" viewBox="0 0 24 24" aria-hidden="true"><circle cx="5" cy="12" r="1.8" fill="currentColor"/><circle cx="12" cy="12" r="1.8" fill="currentColor"/><circle cx="19" cy="12" r="1.8" fill="currentColor"/></svg></button>`}
    </div>`;
  }).join('');
  // ⋯ 메뉴: 사이드바 스크롤에 잘리지 않게 화면 위에 띄운다
  const menuHost = $('peer-menu-host');
  const mp = openMenu && state.peers.find((x) => x.addr === openMenu);
  const btn = mp && document.querySelector(`[data-more="${CSS.escape(openMenu)}"]`);
  if (mp && btn) {
    const r = btn.getBoundingClientRect();
    menuHost.innerHTML = peerMenu(mp);
    menuHost.style.left = Math.min(r.left - 90, window.innerWidth - 240) + 'px';
    menuHost.style.top = r.bottom + 4 + 'px';
    menuHost.hidden = false;
  } else { menuHost.hidden = true; menuHost.innerHTML = ''; if (openMenu && !mp) openMenu = null; }

  const chosen = chosenPeers();
  const single = chosen.length === 1 ? chosen[0] : null;
  const blocked = single && !usable(single);
  $('target-name').textContent = !chosen.length ? (state.peers.length ? '왼쪽에서 받을 기기를 고르세요' : '기기를 찾는 중…') : single ? single.name : `${chosen.length}명에게 보내기`;
  $('chips').hidden = chosen.length < 2;
  $('chips').innerHTML = chosen.length < 2 ? '' : chosen.map((p) => `<span class="chip">${esc(p.name)}<button data-unpick="${esc(p.addr)}" aria-label="${esc(p.name)} 빼기"><svg width="10" height="10" viewBox="0 0 12 12" aria-hidden="true"><path d="M2 2l8 8M10 2L2 10" stroke="currentColor" stroke-width="1.8"/></svg></button></span>`).join('');
  $('pick-folder').disabled = $('pick-files').disabled = !chosen.length || blocked;
  $('drop').classList.toggle('disabled', !chosen.length);
  $('drop').hidden = !!blocked;
  $('blocked').hidden = !blocked;
  if (blocked) {
    if (single.compat === 'peer_old') {
      $('blocked-title').textContent = `${single.name}의 SID Share가 옛 버전이에요 (v${single.ver})`;
      $('blocked-text').textContent = `버전이 달라 파일을 주고받을 수 없어요. ${single.name} PC에서 SID Share를 업데이트하도록 알려주세요. v0.1.x는 자동 업데이트가 없어서 새 버전을 한 번 직접 설치해야 해요.`;
      $('blocked-btn').hidden = true;
    } else {
      $('blocked-title').textContent = `이 PC의 SID Share가 옛 버전이에요 (상대 v${single.ver})`;
      $('blocked-text').textContent = `버전이 달라 ${single.name}와(과) 파일을 주고받을 수 없어요. 업데이트하면 바로 주고받을 수 있어요.`;
      $('blocked-btn').hidden = false;
    }
  }
  $('drop-title').textContent = !chosen.length ? '받을 기기를 먼저 고르세요' : single ? `${single.name}에게 보낼 파일·폴더를 끌어다 놓으세요` : `${chosen.length}명에게 동시에 보낼 파일·폴더를 끌어다 놓으세요`;

  // 탐색기 우클릭으로 들어온 항목
  if (state.staged.length) staged.push(...state.staged);
  $('staged').hidden = staged.length === 0;
  if (staged.length) {
    $('staged-count').textContent = staged.length;
    $('staged-names').textContent = staged.map((s) => s.split(/[\\/]/).pop()).join(', ');
    $('staged-send').disabled = !chosen.length || blocked;
    $('staged-send').textContent = !chosen.length ? '받을 기기를 고르세요' : single ? `${single.name}에게 보내기` : `${chosen.length}명에게 보내기`;
  }

  // 새 버전 권유 배너: 다른 PC가 더 새 버전을 쓰거나, 옛 버전이라 막힌 적이 있을 때
  const newer = state.newest_peer || state.blocked_by_old;
  $('ver-banner').hidden = !newer;
  if (newer) {
    const target = state.update.version || state.newest_peer || state.blocked_by_old;
    $('ver-banner-title').textContent = state.blocked_by_old ? 'SID Share를 업데이트해야 해요' : '새 버전이 나왔어요';
    $('ver-banner-text').textContent = state.blocked_by_old
      ? `이 PC가 옛 버전(v${state.me.version})이라 새 버전 PC와 파일을 주고받을 수 없어요.`
      : `다른 PC가 v${target}을(를) 쓰고 있어요. 이 PC는 v${state.me.version}이에요. 업데이트를 권해요.`;
    $('ver-banner-btn').textContent = state.update.version ? `v${state.update.version}으로 업데이트` : '새 버전 받기';
  }

  // 트레이 메뉴 "업데이트 확인" 등에서 화면 열기 요청
  if (state.open_view) {
    const ov = state.open_view;
    setTimeout(() => { if (ov === 'phone') { openPhone(); return; } go('about'); if (ov === 'about-check') checkNow(); }, 0);
  }
  if (view === 'about') renderAbout();

  // 업데이트 배지·로그 오류 배지
  const u = state.update;
  $('upd-badge').hidden = !u.version;
  $('upd-badge-ver').textContent = u.version ? 'v' + u.version : '';
  $('err-badge').hidden = !state.unseen_errors;
  $('err-count').textContent = state.unseen_errors;

  renderQueue();
  renderRequest();
  renderUpdate();
  renderHub(chosen);
  if (view === 'speed') renderSpeed();
  renderPhone();
}

function renderHub(chosen) {
  // 도구 카드
  const last = state.speed_history[0];
  $('tool-speed-stat').textContent = last ? Math.round(Math.max(last.upn, last.up1) / 1e6) : '';
  const netBad = !!state.listen_error;
  $('tool-net-dot').className = 'tool-dot' + (netBad ? ' bad' : '');
  $('tool-logs-badge').hidden = !state.unseen_errors;
  $('tool-logs-badge').textContent = `오류 ${state.unseen_errors}`;
  $('tool-logs').classList.toggle('alert', !!state.unseen_errors);
  $('tool-about-new').hidden = !state.update.version;
  $('tool-about').classList.toggle('fresh', !!state.update.version);
  // 상태바 네트워크
  $('sb-net-dot').style.background = netBad ? 'var(--err)' : '#7DB82E';
  $('sb-net').textContent = netBad ? '네트워크 확인 필요' : `네트워크 정상${LINK[state.me.link] ? ' · ' + LINK[state.me.link] : ''}`;
  // 평소보다 느린 전송 안내
  const slowJob = state.jobs.find((j) => isSlow(j));
  $('slow-banner').hidden = !slowJob;
  if (slowJob) {
    const p = state.peers.find((x) => x.name === slowJob.peer);
    $('slow-text').innerHTML = `${esc(slowJob.peer)}${slowJob.kind === 'send' ? '로 보내는' : '에게서 받는'} 속도가 평소보다 느려요 <span class="muted">(${mbps(slowJob.speed)} · 평소 ${mbps(p.usual_speed)})</span>`;
  }
  // 예상 시간
  const one = chosen.length === 1 ? chosen[0] : null;
  $('drop-sub').textContent = one && one.last_speed
    ? `예상 속도 ${mbps(one.last_speed)} · 10 GB 약 ${dur(10e9 / one.last_speed)}`
    : '렌더 시퀀스는 자동으로 묶어서 보내고, 끊기면 이어서 보냅니다';
}
function isSlow(j) {
  if (j.state !== 'running' || !j.speed || !j.total || j.done / j.total < 0.02) return false;
  const p = state.peers.find((x) => x.name === j.peer);
  return !!(p && p.usual_speed && j.speed < p.usual_speed * 0.6);
}
function dur(sec) {
  sec = Math.round(sec);
  if (sec >= 3600) return `${Math.floor(sec / 3600)}시간 ${Math.round(sec % 3600 / 60)}분`;
  if (sec >= 60) return `${Math.floor(sec / 60)}분${sec % 60 ? ' ' + (sec % 60) + '초' : ''}`;
  return `${Math.max(1, sec)}초`;
}

function jobLook(j) {
  const pct = j.total ? Math.min(100, (j.done / j.total) * 100) : (j.state === 'done' ? 100 : 0);
  const p = pct.toFixed(0) + '%';
  const verb = j.kind === 'send' ? '보내는 중' : '받는 중';
  switch (j.state) {
    case 'waiting': return { cls: '', st: 'st-warn', label: '예약됨', bar: '' };
    case 'asking': return { cls: '', st: 'st-warn', label: '수락 대기', bar: '' };
    case 'connecting': return { cls: '', st: '', label: j.kind === 'send' ? '연결 중' : '대기', bar: '' };
    case 'running': return { cls: '', st: 'st-ok', label: `${verb} ${p}`, bar: '' };
    case 'retrying': return { cls: 'warn', st: 'st-warn', label: '자동 재개 대기', bar: 'warn' };
    case 'interrupted': return { cls: 'warn', st: 'st-warn', label: '자동 재개 대기', bar: 'warn' };
    case 'paused': return { cls: 'warn', st: 'st-warn', label: `일시정지 ${p}`, bar: 'warn' };
    case 'done': return { cls: '', st: 'st-ok', label: '완료 · 검증됨', bar: 'done' };
    case 'declined': return { cls: 'err', st: 'st-err', label: '거절됨', bar: 'err' };
    case 'incompatible': return { cls: 'warn', st: 'st-warn', label: '버전 다름', bar: 'warn' };
    default: return { cls: 'err', st: 'st-err', label: '실패', bar: 'err' };
  }
}

const ACTIVE = ['waiting', 'asking', 'connecting', 'running', 'retrying', 'interrupted', 'paused'];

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

  // 여러 명에게 보낸 작업은 한 줄로 묶는다
  const rows = [];
  const seen = new Set();
  for (const j of list) {
    if (!j.group) { rows.push(jobRow(j)); continue; }
    if (seen.has(j.group)) continue;
    seen.add(j.group);
    rows.push(groupRow(j.group, jobs.filter((x) => x.group === j.group)));
  }
  $('queue').innerHTML = rows.join('');
}

const IC_PAUSE = '<svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><rect x="2" y="1" width="3" height="10" fill="currentColor"/><rect x="7" y="1" width="3" height="10" fill="currentColor"/></svg>';
const IC_PLAY = '<svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M3 1l8 5-8 5z" fill="currentColor"/></svg>';
const IC_X = '<svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M2 2l8 8M10 2L2 10" stroke="currentColor" stroke-width="1.6"/></svg>';
const IC_FOLDER = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M3 7h6l2 2h10v10H3z"/></svg>';

function jobDetail(j) {
  let detail = `${bytes(j.done)} / ${bytes(j.total)} · ${n(j.files)}개 파일`;
  if (j.state === 'running' && j.speed > 0) detail += ` · ${mbps(j.speed)} · ${eta((j.total - j.done) / j.speed)}`;
  if (j.message && j.state !== 'running') detail = j.message;
  else if (j.message && j.state === 'running' && j.speed === 0) detail += ` · ${j.message}`;
  if (j.state === 'done') detail = `${bytes(j.total)} · ${n(j.files)}개 파일 · ${j.message}`;
  return detail;
}

function jobActions(j, compact) {
  let a = '';
  if (j.kind === 'send' && ['running', 'connecting', 'retrying'].includes(j.state)) a += `<button class="icon-btn" data-act="pause" data-id="${j.id}" aria-label="일시정지" title="일시정지">${IC_PAUSE}</button>`;
  if (j.kind === 'send' && ['paused', 'failed'].includes(j.state)) a += `<button class="icon-btn" data-act="resume" data-id="${j.id}" aria-label="이어서 보내기" title="이어서 보내기">${IC_PLAY}</button>`;
  if (j.kind === 'recv' && j.dest) a += `<button class="icon-btn" data-act="open" data-path="${esc(j.dest)}" aria-label="폴더 열기" title="폴더 열기">${IC_FOLDER}</button>`;
  if (!compact && (!ACTIVE.includes(j.state) || ['paused', 'waiting'].includes(j.state))) a += `<button class="icon-btn" data-act="remove" data-id="${j.id}" aria-label="목록에서 지우기" title="목록에서 지우기">${IC_X}</button>`;
  return a;
}

function jobRow(j) {
  const L = jobLook(j);
  const pct = j.total ? Math.min(100, (j.done / j.total) * 100) : 0;
  const arrow = j.state === 'done' ? '✓' : j.kind === 'send' ? '↑' : '↓';
  const peer = j.kind === 'send' ? `→ ${j.peer}` : `← ${j.peer}`;
  const detail = jobDetail(j);
  return `
      <div class="job">
        <div class="job-dir ${L.cls || j.kind}">${arrow}</div>
        <div class="grow">
          <div class="job-top"><span class="job-title">${esc(j.title)}</span><span class="job-peer">${esc(peer)}</span></div>
          <div class="bar ${L.bar}"><div style="width:${j.state === 'done' ? 100 : pct}%"></div></div>
          <div class="job-bottom"><span title="${esc(detail)}">${esc(detail)}</span><span class="job-state ${L.st}">${L.label}</span></div>
          ${j.warn ? `<div class="job-warn">누락 프레임: ${esc(j.warn)}</div>` : ''}
        </div>
        <div class="job-actions">${isSlow(j) ? '<button class="why-btn" data-go="speed">왜 느리죠?</button>' : ''}${['failed', 'interrupted'].includes(j.state) ? '<button class="why-btn err" data-go="logs">해결 방법 보기</button>' : ''}${jobActions(j)}</div>
      </div>`;
}

function groupRow(gid, members) {
  const first = members[0];
  const total = members.reduce((a, m) => a + m.total, 0);
  const done = members.reduce((a, m) => a + (m.state === 'done' ? m.total : m.done), 0);
  const pct = total ? Math.min(100, (done / total) * 100) : 0;
  const cnt = (f) => members.filter(f).length;
  const nDone = cnt((m) => m.state === 'done');
  const nRun = cnt((m) => m.state === 'running');
  const nWait = cnt((m) => ['connecting', 'asking'].includes(m.state));
  const nLater = cnt((m) => m.state === 'waiting');
  const nProb = cnt((m) => ['retrying', 'interrupted', 'paused', 'failed', 'declined', 'incompatible'].includes(m.state));
  const parts = [nDone && `완료 ${nDone}`, nRun && `보내는 중 ${nRun}`, nWait && `수락 대기 ${nWait}`, nLater && `예약 ${nLater}`, nProb && `확인 필요 ${nProb}`].filter(Boolean).join(' · ');
  const allDone = nDone === members.length;
  const speed = members.reduce((a, m) => a + (m.state === 'running' ? m.speed : 0), 0);
  const open = !closedGroups.has(gid) && (openGroups.has(gid) || !allDone);
  const anyRunning = members.some((m) => ['running', 'connecting', 'retrying'].includes(m.state));
  const anyPaused = members.some((m) => ['paused', 'failed'].includes(m.state));
  const inactive = members.every((m) => !ACTIVE.includes(m.state) || ['paused', 'waiting'].includes(m.state));
  const L = allDone ? { st: 'st-ok', label: '모두 완료' } : nProb ? { st: 'st-warn', label: `전체 ${pct.toFixed(0)}%` } : { st: 'st-ok', label: `전체 ${pct.toFixed(0)}%` };
  return `
      <div class="group-job">
        <div class="job flat">
          <div class="job-dir ${allDone ? 'send' : nProb ? 'warn' : 'send'}">${allDone ? '✓' : '↑'}</div>
          <div class="grow">
            <div class="job-top"><span class="job-title">${esc(first.title)}</span><span class="job-peer">→ ${members.length}명</span></div>
            <div class="bar ${allDone ? 'done' : ''}"><div style="width:${allDone ? 100 : pct}%"></div></div>
            <div class="job-bottom"><span>${bytes(first.total)} × ${members.length}명 · ${parts}${speed > 0 ? ' · ' + mbps(speed) : ''}</span><span class="job-state ${L.st}">${L.label}</span></div>
            ${first.warn ? `<div class="job-warn">누락 프레임: ${esc(first.warn)}</div>` : ''}
          </div>
          <div class="job-actions">
            <button class="btn ghost sm" data-gtoggle="${gid}">${open ? '접기' : '받는 사람별'}</button>
            ${anyRunning ? `<button class="icon-btn" data-gact="pause" data-gid="${gid}" aria-label="모두 일시정지" title="모두 일시정지">${IC_PAUSE}</button>` : ''}
            ${anyPaused ? `<button class="icon-btn" data-gact="resume" data-gid="${gid}" aria-label="모두 이어서 보내기" title="모두 이어서 보내기">${IC_PLAY}</button>` : ''}
            ${inactive ? `<button class="icon-btn" data-gact="remove" data-gid="${gid}" aria-label="목록에서 지우기" title="목록에서 지우기">${IC_X}</button>` : ''}
          </div>
        </div>
        ${open ? `<div class="members">${members.map((m) => {
          const ML = jobLook(m);
          const mp = m.total ? Math.min(100, (m.done / m.total) * 100) : 0;
          const d = jobDetail(m);
          return `<div class="member">
            <span class="member-name">${esc(m.peer)}</span>
            <div class="bar thin ${ML.bar}"><div style="width:${m.state === 'done' ? 100 : mp}%"></div></div>
            <span class="member-detail" title="${esc(d)}">${esc(d)}</span>
            <span class="member-state job-state ${ML.st}">${ML.label}</span>
            <span class="member-act">${jobActions(m, true)}</span>
          </div>`;
        }).join('')}</div>` : ''}
      </div>`;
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
    $('req-skip').checked = true;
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

// 상태가 바뀌었을 때만 화면을 다시 그린다
let lastJson = '';
async function refresh() {
  try {
    const next = await invoke('get_state');
    const json = JSON.stringify(next);
    state = next;
    if (json !== lastJson || state.open_view) { lastJson = json; render(); }
  } catch (e) { console.error(e); }
}

// 전송·측정·업데이트 중이면 자주, 한가하면 드물게, 창이 숨겨지면 더 드물게 확인
function busy() {
  if (!state) return true;
  return state.requests.length > 0 || phoneOpen
    || state.jobs.some((j) => ['running', 'connecting', 'retrying', 'asking'].includes(j.state))
    || ['ping', 'up1', 'upn', 'down', 'disk'].includes(state.speed.stage)
    || ['downloading', 'installing', 'restarting'].includes(state.update.stage);
}
function loop() {
  const wait = document.visibilityState !== 'visible' ? 3000 : busy() ? 400 : 1500;
  refresh().finally(() => setTimeout(loop, wait));
}

async function sendTo(addrs, paths) {
  const ps = allPeers().filter((x) => addrs.includes(x.addr));
  if (!ps.length || !paths.length) return;
  const old = ps.find((p) => !usable(p));
  if (old?.compat === 'peer_old') { toast(`${old.name}의 SID Share가 옛 버전이라 보낼 수 없어요. 상대 PC에서 업데이트가 필요해요.`); return; }
  if (old?.compat === 'me_old') { toast('이 PC의 SID Share를 먼저 업데이트하세요.'); goUpdate(); return; }
  try {
    const off = ps.filter((p) => p.offline).length;
    if (ps.length === 1 && !off) await invoke('send_paths', { peerName: ps[0].name, peerAddr: ps[0].addr, paths });
    else await invoke('send_paths_multi', { targets: ps.map((p) => (p.offline ? { name: p.name, addr: p.real, offline_id: p.id } : { name: p.name, addr: p.addr })), paths });
    toast(off === ps.length ? '예약했어요. 상대가 켜지면 보내요' : off ? `${ps.length - off}명에게 보내고, ${off}명은 예약했어요` : ps.length === 1 ? `${ps[0].name}에게 보내기 시작` : `${ps.length}명에게 보내기 시작`);
    refresh();
  } catch (e) { toast(String(e)); }
}

async function pick(directory) {
  return invoke('plugin:dialog|open', { options: { directory, multiple: true, title: directory ? '보낼 폴더' : '보낼 파일' } });
}

$('offline').addEventListener('click', async (e) => {
  const f = e.target.closest('[data-forget]');
  if (f) { selected.delete('off:' + f.dataset.forget); await invoke('forget_peer', { id: f.dataset.forget }); refresh(); return; }
  const c = e.target.closest('[data-check]');
  const addr = c?.dataset.check || e.target.closest('[data-peer]')?.dataset.peer;
  if (!addr) return;
  if (c || e.ctrlKey || e.metaKey) selected.has(addr) ? selected.delete(addr) : selected.add(addr);
  else { selected.clear(); selected.add(addr); }
  render();
});
$('peers').addEventListener('click', (e) => {
  const more = e.target.closest('[data-more]');
  if (more) { e.stopPropagation(); openMenu = openMenu === more.dataset.more ? null : more.dataset.more; render(); return; }
  const c = e.target.closest('[data-check]');
  const b = e.target.closest('[data-peer]');
  const addr = c?.dataset.check || b?.dataset.peer;
  if (!addr) return;
  const p = state.peers.find((x) => x.addr === addr);
  if (c || e.ctrlKey || e.metaKey) {
    if (!usable(p)) { toast('버전이 달라 고를 수 없어요'); return; }
    selected.has(addr) ? selected.delete(addr) : selected.add(addr);
  } else {
    selected.clear(); selected.add(addr);
  }
  render();
});
$('peer-menu-host').addEventListener('click', async (e) => {
  const pm = e.target.closest('[data-pm]'); if (!pm) return;
  e.stopPropagation();
  const a = pm.dataset.addr; const p = state.peers.find((x) => x.addr === a);
  openMenu = null;
  if (pm.dataset.pm === 'send') { selected.clear(); if (p && usable(p)) selected.add(a); }
  if (pm.dataset.pm === 'speed') { spKey = p?.key || null; go('speed'); }
  if (pm.dataset.pm === 'probe') {
    toast(`${p.name}에 연결해 보는 중…`);
    invoke('probe', { addr: a }).then((ms) => toast(`${p.name} 연결됨 · ${ms} ms`)).catch((err) => toast(`${p.name} · ${err}`));
  }
  render();
});
$('select-all').onclick = () => {
  const ok = state.peers.filter(usable);
  const all = ok.every((p) => selected.has(p.addr));
  selected.clear();
  if (!all) ok.forEach((p) => selected.add(p.addr));
  render();
};
$('chips').addEventListener('click', (e) => {
  const b = e.target.closest('[data-unpick]'); if (!b) return;
  selected.delete(b.dataset.unpick); render();
});

function goUpdate() {
  if (state?.update.version) { updOpen = true; renderUpdate(); }
  else invoke('open_releases');
}
$('ver-banner-btn').onclick = goUpdate;
$('blocked-btn').onclick = goUpdate;

$('pick-files').onclick = async () => { const r = await pick(false); if (r) sendTo([...selected], [].concat(r)); };
$('pick-folder').onclick = async () => { const r = await pick(true); if (r) sendTo([...selected], [].concat(r)); };
$('staged-clear').onclick = () => { staged = []; render(); };
$('staged-send').onclick = () => { const s = staged; staged = []; sendTo([...selected], s); };

$('tabs').addEventListener('click', (e) => {
  const b = e.target.closest('[data-tab]'); if (!b) return;
  tab = b.dataset.tab;
  for (const x of $('tabs').children) x.classList.toggle('on', x === b);
  renderQueue();
});

$('queue').addEventListener('click', async (e) => {
  const t = e.target.closest('[data-gtoggle]');
  if (t) {
    const g = t.dataset.gtoggle;
    if (t.textContent.trim() === '접기') { closedGroups.add(g); openGroups.delete(g); } else { openGroups.add(g); closedGroups.delete(g); }
    renderQueue(); return;
  }
  const ga = e.target.closest('[data-gact]');
  if (ga) {
    const ms = state.jobs.filter((j) => j.group === ga.dataset.gid);
    for (const m of ms) {
      if (ga.dataset.gact === 'pause' && ['running', 'connecting', 'retrying'].includes(m.state)) await invoke('pause_job', { id: m.id });
      if (ga.dataset.gact === 'resume' && ['paused', 'failed'].includes(m.state)) await invoke('resume_job', { id: m.id });
      if (ga.dataset.gact === 'remove') await invoke('remove_job', { id: m.id });
    }
    refresh(); return;
  }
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
  try { await invoke('respond', { id: reqShown, dir: reqDir, remember: $('req-remember').checked, skipIdentical: $('req-skip').checked }); } catch (e) { toast(String(e)); }
  reqShown = null; refresh();
};
$('req-decline').onclick = async () => {
  if (!reqShown) return;
  await invoke('respond', { id: reqShown, dir: null, remember: false, skipIdentical: false }).catch(() => {});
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

// 끌어다 놓기: 빈 곳에 놓으면 고른 기기(들)로, 기기 위에 놓으면 그 기기에만
function peerAt(pos) {
  if (!pos) return null;
  const r = window.devicePixelRatio || 1;
  const el = document.elementFromPoint(pos.x / r, pos.y / r);
  return el?.closest('[data-row]')?.dataset.row || null;
}
let dragInfo = null;
function setDragOver(addr) {
  if (dragOver === addr) return;
  dragOver = addr;
  document.querySelectorAll('.peer-row').forEach((x) => x.classList.toggle('drop-over', x.dataset.row === addr));
}
function showDrag(pos) {
  const chosen = chosenPeers().filter(usable);
  const over = allPeers().find((p) => p.addr === dragOver);
  const g = $('drag-ghost');
  const r = window.devicePixelRatio || 1;
  if (pos) { g.style.left = pos.x / r + 18 + 'px'; g.style.top = pos.y / r + 14 + 'px'; }
  g.hidden = false;
  let target, warn = false;
  if (over) {
    if (!usable(over)) { target = `${over.name}: 버전이 달라 보낼 수 없어요`; warn = true; }
    else target = over.offline ? `→ ${over.name} 님이 켜지면 보내기` : `→ ${over.name} 님에게만`;
  } else if (chosen.length > 1) target = `→ ${chosen.length}명에게 보내기`;
  else if (chosen.length === 1) target = `→ ${chosen[0].name} 님에게 보내기`;
  else { target = '받을 기기 위에 놓거나 먼저 고르세요'; warn = true; }
  $('drag-target').textContent = target;
  $('drag-target').classList.toggle('st-warn', warn);
  $('drag-target').classList.toggle('st-ok', !warn);
  const tint = $('drag-tint');
  tint.hidden = false;
  tint.classList.toggle('muted-tint', !!over || !chosen.length);
  $('drag-tint-title').textContent = chosen.length > 1 ? `놓으면 ${chosen.length}명에게 보내요` : chosen.length === 1 ? `놓으면 ${chosen[0].name}에게 보내요` : '받을 기기를 먼저 고르세요';
  $('drag-tint-names').textContent = chosen.length > 1 ? chosen.map((p) => p.name).join(' · ') : '';
  $('drag-tint-hint').textContent = chosen.length ? '한 명에게만 보내려면 왼쪽 기기 위에 놓으세요' : '왼쪽 기기 위에 바로 놓아도 돼요';
}
function hideDrag() {
  $('drag-ghost').hidden = true;
  $('drag-tint').hidden = true;
  setDragOver(null);
  dragInfo = null;
}
T.webview.getCurrentWebview().onDragDropEvent(async (ev) => {
  const p = ev.payload;
  if (phoneOpen && p.type !== 'drop') { document.querySelector('.ph-drop')?.classList.toggle('over', p.type !== 'leave'); return; }
  if (p.type === 'enter') {
    dragInfo = { count: p.paths?.length || 0 };
    $('drag-count').textContent = dragInfo.count || '';
    $('drag-name').textContent = '파일';
    invoke('path_summary', { paths: p.paths || [] }).then((s) => {
      if (!dragInfo) return;
      $('drag-count').textContent = s.count;
      $('drag-name').textContent = s.count > 1 ? `${s.first} 외 ${s.count - 1}개` : s.first;
    }).catch(() => {});
    setDragOver(peerAt(p.position));
    showDrag(p.position);
  } else if (p.type === 'over') {
    setDragOver(peerAt(p.position));
    showDrag(p.position);
  } else if (p.type === 'leave') {
    hideDrag();
  } else if (p.type === 'drop' && phoneOpen) {
    document.querySelector('.ph-drop')?.classList.remove('over');
    hideDrag();
    await invoke('phone_add_shared', { paths: p.paths || [] });
    toast('휴대폰에서 받을 수 있게 올렸어요'); refresh();
  } else if (p.type === 'drop') {
    const over = peerAt(p.position);
    hideDrag();
    if (over) {
      const op = allPeers().find((x) => x.addr === over);
      if (op && usable(op)) { selected.clear(); selected.add(over); }
      sendTo([over], p.paths);
    } else if (selected.size) {
      sendTo([...selected], p.paths);
    } else {
      staged.push(...p.paths); render(); toast('받을 기기를 고른 뒤 "보내기"를 누르세요');
    }
    render();
  }
});

// ───────── 화면 전환 ─────────
let view = 'main';
function go(v) {
  view = v;
  for (const id of ['main', 'logs', 'net', 'about', 'speed', 'history']) $('view-' + id).hidden = id !== v;
  if (v === 'history') { loadHistory(); $('hs-q').focus(); }
  if (v === 'speed') renderSpeed();
  if (v === 'logs') loadLogs();
  if (v === 'net') loadNet();
  if (v === 'about') { renderAbout(); loadNotes(); }
}
document.addEventListener('click', (e) => {
  if (openMenu && !e.target.closest('#peer-menu-host') && !e.target.closest('[data-more]')) { openMenu = null; render(); }
  const b = e.target.closest('[data-go]'); if (!b) return;
  go(b.dataset.go);
});

// ───────── 전송 기록 검색 ─────────
let hsKind = 'all';
let hsSeq = 0;
const HS_STATE = { done: ['st-ok', '완료'], declined: ['st-err', '거절됨'], failed: ['st-err', '실패'], incompatible: ['st-warn', '버전 다름'] };
async function loadHistory() {
  const seq = ++hsSeq;
  const q = $('hs-q').value.trim();
  const r = await invoke('search_history', { q, kind: hsKind });
  if (seq !== hsSeq) return; // 더 나중에 친 검색어가 있으면 버린다
  $('hs-count').textContent = r.total > r.items.length ? `${n(r.total)}건 중 최근 ${r.items.length}건` : `${n(r.total)}건`;
  $('hs-list').innerHTML = r.items.length ? r.items.map((h) => {
    const [cls, label] = HS_STATE[h.state] || ['', h.state];
    return `<div class="job">
      <div class="job-dir ${h.kind}">${h.kind === 'send' ? '↑' : '↓'}</div>
      <div class="grow">
        <div class="job-top"><span class="job-title">${esc(h.title)}</span><span class="job-peer">${h.kind === 'send' ? '→' : '←'} ${esc(h.peer)}</span></div>
        ${h.hit ? `<div class="hs-hit">찾은 파일: ${esc(h.hit)}</div>` : ''}
        <div class="job-bottom"><span title="${esc(h.dest || '')}">${esc(h.when)} · ${bytes(h.total)} · ${n(h.files)}개 파일${h.dest ? ' · ' + esc(h.dest) : ''}</span><span class="job-state ${cls}">${label}</span></div>
      </div>
      <div class="job-actions">${h.dest ? `<button class="icon-btn" data-open="${esc(h.dest)}" aria-label="폴더 열기" title="폴더 열기">${IC_FOLDER}</button>` : ''}</div>
    </div>`;
  }).join('') : `<div class="queue-empty">${q ? '찾는 기록이 없어요' : '아직 기록이 없어요. 이 버전부터 쌓여요.'}</div>`;
}
let hsTimer = null;
$('hs-q').oninput = () => { clearTimeout(hsTimer); hsTimer = setTimeout(loadHistory, 150); };
$('hs-kinds').addEventListener('click', (e) => {
  const b = e.target.closest('[data-kind]'); if (!b) return;
  hsKind = b.dataset.kind;
  for (const x of $('hs-kinds').children) x.classList.toggle('on', x === b);
  loadHistory();
});
$('hs-list').addEventListener('click', (e) => {
  const b = e.target.closest('[data-open]'); if (b) invoke('reveal', { path: b.dataset.open });
});

// ───────── 로그 ─────────
// 오류 코드별 쉬운 설명과 직접 해결 방법
const CODES = {
  'E-DISK-001': { cause: '저장할 드라이브에 남은 공간이 부족해요.', fix: '드라이브 공간을 비우거나, 보낸 사람에게 다시 보내 달라고 한 뒤 다른 저장 위치를 고르세요. 이미 받은 부분은 남아 있어요.' },
  'E-DISK-002': { cause: '저장 위치에 쓸 권한이 없어요. 읽기 전용 폴더이거나 다른 프로그램이 파일을 쓰고 있을 수 있어요.', fix: '다른 저장 위치를 고르거나, 파일을 열고 있는 프로그램을 닫은 뒤 다시 받으세요.' },
  'E-PORT-001': { cause: '받기에 쓰는 포트(53317)를 다른 프로그램이 쓰고 있어요. SID Share가 두 번 실행됐을 가능성이 높아요.', fix: '트레이의 SID Share를 모두 종료하고 다시 실행하세요.', act: ['restart', '앱 다시 시작'] },
  'E-NET-001': { cause: '기기 자동 발견을 시작하지 못했어요. 네트워크가 연결돼 있지 않거나 선택한 네트워크가 사라졌을 수 있어요.', fix: '네트워크 진단에서 사용할 네트워크를 "자동"으로 바꾸고 앱을 다시 시작하세요.', act: ['net', '네트워크 진단 열기'] },
  'W-NET-002': { cause: '방화벽 규칙을 등록하지 못했어요. 관리자 권한 확인 창에서 취소했을 수 있어요.', fix: '네트워크 진단에서 다시 시도하세요.', act: ['net', '네트워크 진단 열기'] },
  'W-NET-004': { cause: '상대 PC와 연결이 끊겼어요. 절전 모드, 와이파이 재연결, 상대 앱 종료 등이 원인일 수 있어요.', fix: '다시 연결되면 끊긴 지점부터 자동으로 이어져요. 오래 이어지지 않으면 상대 PC가 켜져 있는지 확인하세요.' },
  'W-DATA-001': { cause: '받은 데이터 조각이 검증에서 걸렸어요 (네트워크 중 손상).', fix: '해당 지점부터 자동으로 다시 받아요. 자주 반복되면 공유기나 랜선을 확인하세요.' },
  'W-SEND-002': { cause: '받는 사람이 전송을 거절했어요.', fix: '받는 사람에게 확인한 뒤 다시 보내세요.' },
  'W-SEQ-002': { cause: '렌더 시퀀스 중간에 빠진 프레임이 있어요. 렌더가 실패했거나 아직 저장되지 않았을 수 있어요.', fix: '렌더 담당자에게 누락 프레임을 다시 렌더해 달라고 하세요.' },
  'E-SEND-003': { cause: '이어 보낼 원본 파일을 찾지 못했어요. 파일이 옮겨졌거나 지워졌을 수 있어요.', fix: '목록에서 지우고 파일을 다시 보내세요.' },
  'E-UPD-001': { cause: '업데이트를 내려받거나 설치하지 못했어요.', fix: '인터넷 연결을 확인하고 다시 시도하세요.', act: ['update', '다시 업데이트'] },
  'W-UPD-001': { cause: '새 버전 확인에 실패했어요. 인터넷이 연결돼 있지 않을 수 있어요 (파일 전송에는 영향 없음).', fix: '인터넷이 연결되면 자동으로 다시 확인해요.' },
  'W-VER-001': { cause: '상대 PC와 SID Share 버전이 달라 보낼 수 없었어요.', fix: '옛 버전을 쓰는 쪽이 업데이트해야 해요. 이 PC가 옛 버전이면 위쪽 업데이트 버튼을 누르세요.', act: ['update', '업데이트 확인'] },
  'W-VER-002': { cause: '버전이 다른 PC가 파일을 보내려 해서 받지 않았어요.', fix: '보낸 PC가 옛 버전이면 그 PC에서 업데이트하도록 알려주세요. 이 PC가 옛 버전이면 업데이트하세요.', act: ['update', '업데이트 확인'] },
  'E-GEN-001': { cause: '예상하지 못한 오류예요.', fix: '"관리자에게 보내기"로 로그를 전달하세요.' },
};
let logs = [];
let logLv = 'all';
let logSel = 0;
async function loadLogs() { logs = await invoke('get_logs'); renderLogs(); refresh(); }
function renderLogs() {
  const c = { all: logs.length, err: 0, warn: 0, info: 0 };
  for (const l of logs) c[l.lv] = (c[l.lv] || 0) + 1;
  for (const k of Object.keys(c)) { const el = $('lc-' + k); if (el) el.textContent = c[k]; }
  const list = logs.filter((l) => logLv === 'all' || l.lv === logLv);
  if (logSel >= list.length) logSel = 0;
  const LV = { err: '오류', warn: '경고', info: '정보' };
  $('log-list').innerHTML = list.length ? list.slice(0, 500).map((l, i) => `
    <button class="log-row ${i === logSel ? 'on' : ''}" data-log="${i}">
      <span class="lv ${l.lv}">${LV[l.lv]}</span>
      <span class="grow"><span class="log-msg">${esc(l.msg)}</span><span class="log-meta mono">${esc(l.t)} · ${esc(l.code)}</span></span>
    </button>`).join('') : '<div class="empty-note">기록이 없어요</div>';
  const d = list[logSel];
  if (!d) { $('log-detail').innerHTML = ''; return; }
  const k = CODES[d.code] || (d.lv === 'info' ? { cause: '정상 동작 기록이에요.', fix: '조치할 내용이 없어요.' } : CODES['E-GEN-001']);
  $('log-detail').innerHTML = `
    <div><span class="lv ${d.lv}">${LV[d.lv]}</span> <span class="mono muted sm">${esc(d.code)} · ${esc(d.t)}</span><h2>${esc(d.msg)}</h2></div>
    <div class="box"><div class="box-label">원인</div><div class="box-text">${esc(k.cause)}</div></div>
    <div class="box"><div class="box-label">직접 해결</div><div class="box-text">${esc(k.fix)}</div>
      ${k.act ? `<button class="btn grad sm" style="margin-top:10px" data-logact="${k.act[0]}">${esc(k.act[1])}</button>` : ''}</div>
    ${d.raw ? `<div class="raw"><div style="display:flex;justify-content:space-between"><span class="box-label" style="color:#C9CDC2">상세 기록</span><button class="link" id="raw-copy">복사</button></div><pre class="mono">${esc(d.raw)}</pre></div>` : ''}`;
}
$('log-filters').addEventListener('click', (e) => {
  const b = e.target.closest('[data-lv]'); if (!b) return;
  logLv = b.dataset.lv; logSel = 0;
  for (const x of $('log-filters').children) x.classList.toggle('on', x === b);
  renderLogs();
});
$('log-list').addEventListener('click', (e) => { const b = e.target.closest('[data-log]'); if (!b) return; logSel = +b.dataset.log; renderLogs(); });
$('log-detail').addEventListener('click', async (e) => {
  if (e.target.id === 'raw-copy') { await navigator.clipboard.writeText(e.target.closest('.raw').querySelector('pre').textContent).catch(() => {}); toast('복사했어요'); }
  const a = e.target.closest('[data-logact]')?.dataset.logact;
  if (a === 'net') go('net');
  if (a === 'restart') invoke('restart_app');
  if (a === 'update') { if (state?.update.version) startUpdate(); else { invoke('check_update').then(refresh).catch(() => {}); goUpdate(); } }
});
$('log-open').onclick = () => invoke('open_log_dir');
$('log-export').onclick = async () => {
  const name = `SIDShare-log-${(state?.me.name || 'PC').replace(/[^\w-]/g, '_')}.txt`;
  const p = await invoke('plugin:dialog|save', { options: { defaultPath: name, filters: [{ name: '텍스트', extensions: ['txt'] }] } });
  if (!p) return;
  try { await invoke('export_logs', { path: p }); toast('로그를 저장했어요'); } catch (e) { toast(String(e)); }
};
$('log-send').onclick = () => {
  const peers = (state?.peers || []).filter((p) => !isPhone(p));
  $('pick-peer-list').innerHTML = peers.length ? peers.map((p) => `<button class="peer" data-sendlog="${esc(p.addr)}"><span class="peer-icon">${p.os === 'macos' ? ICON_MAC : ICON_PC}</span><span class="grow"><span class="peer-name" style="display:block">${esc(p.name)}</span><span class="peer-meta" style="display:block">${esc(p.addr.split(':')[0])}</span></span></button>`).join('') : '<div class="empty-note">보낼 수 있는 기기가 없어요</div>';
  $('pick-peer').hidden = false;
};
$('pick-peer-cancel').onclick = () => ($('pick-peer').hidden = true);
$('pick-peer-list').addEventListener('click', async (e) => {
  const b = e.target.closest('[data-sendlog]'); if (!b) return;
  const p = state.peers.find((x) => x.addr === b.dataset.sendlog);
  $('pick-peer').hidden = true;
  try { await invoke('send_logs', { peerName: p.name, peerAddr: p.addr }); toast(`${p.name}에게 로그를 보내는 중이에요`); go('main'); } catch (err) { toast(String(err)); }
});

// ───────── 네트워크 진단 ─────────
let net = null;
let netIfaceChanged = false;
const probes = {};
async function loadNet() {
  $('net-summary').textContent = '점검 중…';
  net = await invoke('net_check');
  renderNet();
}
function renderNet() {
  if (!net) return;
  const checks = [];
  if (net.os === 'windows') {
    checks.push(net.firewall === 'ok'
      ? { lv: 'ok', title: 'Windows 방화벽', state: '정상', desc: 'SID Share 수신 규칙이 등록돼 있어요.' }
      : { lv: net.firewall === 'missing' ? 'bad' : 'warn', title: 'Windows 방화벽', state: net.firewall === 'missing' ? '막힘' : '확인 못 함', desc: '수신 규칙이 없어서 다른 PC가 이 PC로 보낼 수 없어요. 관리자 권한 확인 창이 한 번 떠요.', act: ['fw', '규칙 다시 등록'] });
  } else {
    checks.push({ lv: 'ok', title: 'macOS 방화벽', state: '안내', desc: '처음 실행할 때 "들어오는 연결 허용" 창에서 허용해야 해요. 시스템 설정 → 네트워크 → 방화벽 → 옵션에서 SID Share가 허용인지 확인하세요.' });
  }
  checks.push(net.port_ok
    ? { lv: 'ok', title: '받기 포트 53317', state: '열림', desc: '다른 PC가 보내는 파일을 받을 수 있어요.' }
    : { lv: 'bad', title: '받기 포트 53317', state: '사용 불가', desc: (net.port_error || '') + ' SID Share가 두 번 실행됐을 수 있어요.', act: ['restart', '앱 다시 시작'] });
  if (!net.discovery_ok) checks.push({ lv: 'bad', title: '기기 자동 발견', state: '시작 실패', desc: net.discovery_error || '', act: ['auto', '네트워크 자동으로'] });
  else if (net.peers > 0) checks.push({ lv: 'ok', title: '기기 자동 발견', state: `정상 · ${net.peers}대`, desc: '같은 네트워크의 SID Share를 자동으로 찾고 있어요.' });
  else checks.push({ lv: 'warn', title: '기기 자동 발견', state: '찾은 기기 없음', desc: '다른 PC에 SID Share가 켜져 있는데도 안 보이면, 공유기에서 기기끼리 통신을 막는 "AP 격리(무선 격리)" 설정이 켜져 있을 수 있어요. 공유기 설정에서 끄거나, 오른쪽에서 IP로 직접 연결하세요. VPN이 켜져 있으면 꺼 보세요.' });
  const cur = net.interfaces.find((i) => i.ip === (net.iface || net.current_ip));
  if (cur) {
    const map = { wired: ['ok', '유선', '유선으로 연결돼 있어요. 1Gbps 기준 최대 약 110MB/s예요.'], wifi: ['warn', 'Wi-Fi', '와이파이로 연결돼 있어요. 보통 30~100MB/s예요. 대용량을 자주 주고받는 PC는 유선을 권장해요.'], vpn: ['warn', 'VPN·가상 네트워크', '기기 찾기에 VPN·가상 네트워크를 쓰고 있어요. 오른쪽에서 실제 사내 네트워크를 고르세요.'], other: ['ok', '확인됨', ''] };
    const m = map[cur.kind];
    checks.push({ lv: m[0], title: '연결 방식', state: m[1], desc: `${cur.name} · ${cur.ip}. ${m[2]}` });
  }
  const bad = checks.filter((c) => c.lv !== 'ok').length;
  $('net-summary').textContent = bad ? `확인이 필요한 항목 ${bad}개` : '모든 항목 정상';
  const ICON = { ok: '✓', warn: '!', bad: '!' };
  const COLOR = { ok: 'st-ok', warn: 'st-warn', bad: 'st-err' };
  $('net-checks').innerHTML = checks.map((c) => `
    <div class="chk ${c.lv === 'ok' ? '' : c.lv}">
      <span class="chk-icon ${c.lv}">${ICON[c.lv]}</span>
      <div class="grow"><div><span class="chk-title">${esc(c.title)}</span><span class="chk-state ${COLOR[c.lv]}">${esc(c.state)}</span></div><div class="chk-desc">${esc(c.desc)}</div></div>
      ${c.act ? `<button class="btn grad sm" data-netact="${c.act[0]}">${esc(c.act[1])}</button>` : ''}
    </div>`).join('');
  const KIND = { wired: '유선', wifi: 'Wi-Fi', vpn: 'VPN·가상', other: '기타' };
  const opts = [{ ip: null, name: '자동 (추천)', meta: `지금: ${net.current_ip}` }, ...net.interfaces.map((i) => ({ ip: i.ip, name: `${KIND[i.kind]} · ${i.name}`, meta: i.ip + (i.kind === 'vpn' ? ' · 기기 찾기에 사용 안 함 추천' : '') }))];
  $('net-ifaces').innerHTML = opts.map((o) => {
    const on = (net.iface || null) === o.ip;
    return `<button class="dir ${on ? 'on' : ''}" data-iface="${o.ip ?? ''}"><span class="radio"></span><span class="grow"><span class="dir-path" style="display:block;font-size:12.5px">${esc(o.name)}</span><span class="iface-meta mono">${esc(o.meta)}</span></span></button>`;
  }).join('');
  $('net-restart').hidden = !netIfaceChanged;
  const manual = (state?.peers || []).filter((p) => p.manual);
  $('net-manual').innerHTML = manual.length ? manual.map((p) => {
    const pr = probes[p.addr];
    const res = pr == null ? '' : pr.ok ? `<span class="probe st-ok">연결됨 ${pr.ms}ms</span>` : `<span class="probe st-err">${esc(pr.err)}</span>`;
    return `<div class="manual-row"><span class="grow"><b>${esc(p.name)}</b> <span class="mono muted xs">${esc(p.addr)}</span><br>${res}</span>
      <button class="btn ghost sm" data-probe="${esc(p.addr)}">연결 테스트</button>
      <button class="icon-btn" data-unmanual="${esc(p.addr)}" aria-label="삭제" title="삭제"><svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M2 2l8 8M10 2L2 10" stroke="currentColor" stroke-width="1.6"/></svg></button></div>`;
  }).join('') : '<div class="muted sm">없음 · 왼쪽 아래 "IP로 직접 연결"로 추가해요</div>';
}
$('net-recheck').onclick = loadNet;
$('net-checks').addEventListener('click', async (e) => {
  const a = e.target.closest('[data-netact]')?.dataset.netact; if (!a) return;
  if (a === 'fw') { try { await invoke('fix_firewall'); toast('방화벽 규칙을 등록했어요'); } catch (err) { toast(String(err)); } loadNet(); }
  if (a === 'restart') invoke('restart_app');
  if (a === 'auto') { await invoke('set_iface', { ip: null }); netIfaceChanged = true; loadNet(); }
});
$('net-ifaces').addEventListener('click', async (e) => {
  const b = e.target.closest('[data-iface]'); if (!b) return;
  const ip = b.dataset.iface || null;
  await invoke('set_iface', { ip }); netIfaceChanged = true; loadNet();
});
$('net-restart-btn').onclick = () => invoke('restart_app');
$('net-manual').addEventListener('click', async (e) => {
  const p = e.target.closest('[data-probe]')?.dataset.probe;
  const r = e.target.closest('[data-unmanual]')?.dataset.unmanual;
  if (p) { probes[p] = null; try { probes[p] = { ok: true, ms: await invoke('probe', { addr: p }) }; } catch (err) { probes[p] = { ok: false, err: String(err) }; } renderNet(); }
  if (r) { await invoke('remove_manual_peer', { addr: r }); await refresh(); renderNet(); }
});

// ───────── 업데이트 ─────────
let updOpen = false;
$('upd-badge').onclick = () => { updOpen = true; renderUpdate(); };
async function startUpdate() {
  updOpen = true;
  try { await invoke('install_update'); } catch (e) { toast(String(e)); }
  refresh();
}
function cleanNotes(t) {
  return String(t || '').replace(/\r/g, '').split(/\n?## 설치/)[0].replace(/^## 바뀐 내용\s*/, '').replace(/^[-*] /gm, '· ').trim();
}
function renderUpdate() {
  const u = state?.update;
  if (!u) return;
  const busy = ['downloading', 'installing', 'restarting'].includes(u.stage);
  $('upd').hidden = !(updOpen || busy);
  if ($('upd').hidden) return;
  const stepIdx = { idle: 0, error: 0, downloading: 1, installing: 2, restarting: 3 }[u.stage] ?? 0;
  $('upd-steps').innerHTML = ['업데이트 알림', '내려받기', '설치', '재실행'].map((l, i) => `<div><div class="step-bar ${i < stepIdx ? 'done' : i === stepIdx ? 'cur' : ''}"></div><div class="step-label ${i === stepIdx ? 'cur' : ''}">${l}</div></div>`).join('');
  const active = (state.jobs || []).filter((j) => ['running', 'connecting', 'retrying'].includes(j.state)).length;
  let body = '', actions = '';
  if (u.stage === 'idle' || u.stage === 'error') {
    body = `<div class="muted sm">현재 v${esc(state.me.version)} → <b class="num" style="color:var(--ink)">v${esc(u.version || '')}</b></div>
      <h2>${u.stage === 'error' ? '업데이트를 마치지 못했어요' : '새 버전이 준비됐어요'}</h2>
      ${u.stage === 'error' ? `<div class="box" style="margin-top:12px"><div class="box-text st-err">${esc(u.error)}</div></div>` : ''}
      ${cleanNotes(u.notes) ? `<div class="upd-notes">${esc(cleanNotes(u.notes))}</div>` : ''}
      ${active ? `<div class="box" style="margin-top:12px"><div class="box-text">진행 중인 보내기 <b>${active}건</b>은 업데이트 후 끊긴 지점부터 자동으로 이어져요. 받는 중인 전송도 상대가 다시 보내면 이어서 받아요.</div></div>` : ''}`;
    actions = `<button class="btn ghost lg" id="upd-later">나중에</button><button class="btn dark lg wide" id="upd-go">${u.stage === 'error' ? '다시 시도' : '지금 업데이트'}</button>`;
  } else if (u.stage === 'downloading') {
    const pct = u.total ? Math.min(100, (u.got / u.total) * 100) : 0;
    body = `<div class="muted sm">1/3 단계</div><h2>업데이트 내려받는 중</h2>
      <div class="upd-bar ${u.total ? '' : 'indet'}"><div style="width:${pct}%"></div></div>
      <div style="display:flex;justify-content:space-between;margin-top:8px" class="muted sm"><span class="num">${bytes(u.got)}${u.total ? ' / ' + bytes(u.total) : ''}</span><b class="num" style="color:var(--ink)">${u.total ? pct.toFixed(0) + '%' : ''}</b></div>
      <p class="muted sm" style="margin-top:18px">전송은 계속 진행 중이에요. 내려받기가 끝나면 설치를 시작해요.</p>`;
  } else if (u.stage === 'installing') {
    body = `<div class="muted sm">2/3 단계</div><h2>설치하는 중</h2><div class="upd-bar indet"><div></div></div>
      <p class="sm" style="margin-top:18px">✓ 전송 상태 저장 (이어받기 지점 기록)<br>✓ 파일 서명 확인<br>· 새 버전 적용 중</p>`;
  } else {
    body = `<img src="assets/sid-symbol.png" alt="" class="pulse"><div style="text-align:center"><div class="muted sm">3/3 단계</div><h2>SID Share를 다시 시작하는 중</h2><p class="muted sm">잠시 후 자동으로 다시 열려요</p></div>`;
  }
  $('upd-body').innerHTML = body;
  $('upd-actions').innerHTML = actions;
  $('upd-actions').hidden = !actions;
  const later = $('upd-later'); if (later) later.onclick = () => { updOpen = false; renderUpdate(); };
  const goBtn = $('upd-go'); if (goBtn) goBtn.onclick = startUpdate;
}

// ───────── 버전 정보 · 업데이트 ─────────
let checking = false;
let checkError = '';
let notesCache = null;
const MODES = [
  ['notify', '자동으로 확인하고 알려주기 (추천)', '6시간마다 새 버전을 확인해서 알림을 띄워요. 설치는 버튼을 눌렀을 때만 해요.'],
  ['auto_idle', '자동으로 확인하고 쉴 때 설치', '전송이 없을 때 알아서 설치하고 다시 켜요. 진행 중인 전송은 끝난 뒤에 설치해요.'],
  ['manual', '직접 확인할 때만', '자동으로 확인하지 않아요. 이 화면의 "지금 확인"이나 트레이 메뉴로만 확인해요.'],
];
const OSNAME = { windows: 'Windows', macos: 'macOS', linux: 'Linux' };
function renderAbout() {
  if (!state) return;
  const u = state.update;
  $('ab-ver').textContent = 'v' + state.me.version;
  $('ab-sub').textContent = `${OSNAME[state.me.os] || state.me.os}${state.installed_on ? ' · 이 버전 설치일 ' + state.installed_on : ''}`;
  const st = $('ab-status');
  st.classList.toggle('avail', !!u.version && !checking);
  st.classList.toggle('err', !!checkError && !checking && !u.version);
  if (checking) {
    $('ab-icon').innerHTML = '<span class="spin"></span>';
    $('ab-title').textContent = '새 버전을 확인하는 중…';
    $('ab-text').textContent = 'GitHub Releases에 연결 중';
  } else if (u.version) {
    $('ab-icon').innerHTML = '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" aria-hidden="true"><path d="M12 4v11M7 10l5 5 5-5"/><path d="M5 20h14"/></svg>';
    $('ab-title').textContent = `새 버전 v${u.version}가 있어요`;
    $('ab-text').textContent = '진행 중인 전송은 업데이트 후 끊긴 지점부터 이어져요';
  } else if (checkError) {
    $('ab-icon').innerHTML = '!';
    // 새 릴리스에 이 OS용 설치 파일이 빠져 있을 때 (인터넷 문제가 아님)
    const missing = /fallback platforms|platform .* was not found/i.test(checkError);
    const os = OSNAME[state.me.os] || state.me.os;
    $('ab-title').textContent = missing ? `${os}용 새 버전이 아직 없어요` : '확인하지 못했어요';
    $('ab-text').textContent = missing ? `새 버전에 ${os}용 파일이 아직 올라오지 않았어요. 지금 버전은 그대로 쓸 수 있어요.` : '인터넷 연결을 확인하세요 · ' + checkError;
  } else {
    $('ab-icon').innerHTML = '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3" aria-hidden="true"><path d="M5 12l5 5 9-10"/></svg>';
    $('ab-title').textContent = '최신 버전이에요';
    $('ab-text').textContent = '새 버전이 나오면 알려드려요';
  }
  $('ab-update').hidden = !u.version || checking;
  $('ab-update').textContent = u.version ? `v${u.version}로 업데이트` : '';
  $('ab-check').hidden = !!u.version && !checking;
  $('ab-check').disabled = checking;
  $('ab-modes').innerHTML = MODES.map(([id, t, d]) => `<button class="mode ${state.update_mode === id ? 'on' : ''}" data-mode="${id}"><span class="radio"></span><span class="grow"><span class="mode-title">${t}</span><span class="mode-desc">${d}</span></span></button>`).join('');
  $('ab-autostart').checked = state.autostart !== false;
  $('ab-last').textContent = checking ? '확인 중' : state.last_checked ? `마지막 확인: ${state.last_checked}` : '아직 확인한 적 없어요';
  renderNotes();
}
async function checkNow() {
  if (checking) return;
  checking = true; checkError = ''; renderAbout();
  try { await invoke('check_update'); } catch (e) { checkError = String(e); }
  checking = false;
  await refresh();
  renderAbout();
}
$('ab-check').onclick = checkNow;
$('ab-update').onclick = () => startUpdate();
$('ab-installer').onclick = () => invoke('open_installer');
$('ab-all').onclick = () => invoke('open_all_releases');
$('ab-autostart').onchange = async (e) => {
  try { await invoke('set_autostart', { on: e.target.checked }); } catch (err) { e.target.checked = !e.target.checked; console.error(err); }
  await refresh(); renderAbout();
};
$('ab-modes').addEventListener('click', async (e) => {
  const b = e.target.closest('[data-mode]'); if (!b) return;
  await invoke('set_update_mode', { mode: b.dataset.mode });
  await refresh(); renderAbout();
});
// 바뀐 내용: 저장소의 CHANGELOG.md (## 버전 (날짜) 단위)
async function loadNotes() {
  if (notesCache && notesCache.length) return;
  try {
    const r = await fetch('https://raw.githubusercontent.com/min2786/sidshare/main/CHANGELOG.md', { cache: 'no-store' });
    if (!r.ok) throw new Error(r.status);
    const md = (await r.text()).replace(/\r/g, '');
    notesCache = md.split(/\n## /).slice(1).map((sec) => {
      const [head, ...rest] = sec.split('\n');
      const m = head.match(/^v?([\d.]+)\s*(?:\(([^)]*)\))?/);
      return m ? { ver: m[1], date: m[2] || '', text: rest.join('\n').trim() } : null;
    }).filter(Boolean).slice(0, 10);
  } catch (e) { notesCache = []; }
  renderNotes();
}
function renderNotes() {
  const box = $('ab-notes'); if (!box) return;
  if (!notesCache) { box.innerHTML = '<div class="muted sm">불러오는 중…</div>'; return; }
  if (!notesCache.length) { box.innerHTML = '<div class="muted sm">인터넷에 연결되면 버전별로 바뀐 내용이 보여요.</div>'; return; }
  const cur = state?.me.version;
  box.innerHTML = notesCache.map((nn) => {
    const tag = nn.ver === cur ? '<span class="note-tag cur">지금 버전</span>' : versionGt(nn.ver, cur) ? '<span class="note-tag new">새 버전</span>' : '<span class="note-tag">이전</span>';
    const text = nn.text ? nn.text.replace(/^[-*] /gm, '· ') : '바뀐 내용 기록 없음';
    return `<div class="note"><div class="note-head"><span class="num note-ver">v${esc(nn.ver)}</span>${tag}<span class="grow"></span><span class="muted xs">${esc(nn.date)}</span></div><div class="note-text">${esc(text)}</div></div>`;
  }).join('');
}
function versionGt(a, b) {
  const p = (v) => String(v || '').split('.').map((x) => parseInt(x, 10) || 0);
  const x = p(a), y = p(b);
  for (let i = 0; i < Math.max(x.length, y.length); i++) { if ((x[i] || 0) !== (y[i] || 0)) return (x[i] || 0) > (y[i] || 0); }
  return false;
}

// ───────── 속도 테스트 ─────────
function renderSpeed() {
  if (!state) return;
  const sp = state.speed;
  const running = ['ping', 'up1', 'upn', 'down', 'disk'].includes(sp.stage);
  const cands = state.peers.filter((p) => usable(p) && !isPhone(p));
  if (!spKey || !cands.some((p) => p.key === spKey)) spKey = (chosenPeers().find((p) => !isPhone(p)) || cands[0])?.key || null;
  const peer = cands.find((p) => p.key === spKey);
  $('sp-peers').innerHTML = cands.length ? cands.map((p) => `<button class="pchip ${p.key === spKey ? 'on' : ''}" data-sp="${esc(p.key)}" ${running ? 'disabled' : ''}><span class="dot"></span>${esc(p.name)}</button>`).join('') : '<span class="muted sm">측정할 수 있는 기기가 없어요</span>';
  if (spDisk === null) spDisk = state.recent_dirs[0]?.path || '';
  const disks = [...new Set([...(spDisk ? [spDisk] : []), ...state.recent_dirs.map((d) => d.path)])];
  const sel = $('sp-disk');
  const opts = `<option value="">디스크 측정 안 함</option>` + disks.map((d) => `<option value="${esc(d)}">${esc(d)}</option>`).join('') + `<option value="__pick">다른 폴더 고르기…</option>`;
  if (sel.dataset.opts !== opts) { sel.innerHTML = opts; sel.dataset.opts = opts; }
  sel.value = spDisk; sel.disabled = running;
  $('sp-start').disabled = running || !peer;
  $('sp-start').textContent = running ? '측정 중…' : sp.stage === 'done' && sp.peer_name === peer?.name ? '다시 측정' : '측정 시작';

  // 보여줄 값: 측정 중이면 실시간, 끝났으면 이 기기의 마지막 기록
  const rec = state.speed_history.find((r) => r.peer_key === spKey);
  const cur = running || (sp.stage === 'error' && sp.peer_name === peer?.name) ? sp : rec ? { rtt: rec.rtt, up1: rec.up1, upn: rec.upn, down: rec.down, disk_write: rec.disk_write } : {};
  const up = running && ['up1', 'upn'].includes(sp.stage) ? sp.live : (cur.upn != null ? Math.max(cur.upn, cur.up1 || 0) : null);
  const down = running && sp.stage === 'down' ? sp.live : cur.down;
  const pct = (v) => (v ? Math.min(100, (v / 125e6) * 100) : 0);
  const g = (label, val, unit, p, sub, live) => `<div class="card gauge"><div class="muted xs">${label}</div><div style="display:flex;align-items:baseline;gap:6px;margin-top:6px"><span class="num gauge-val ${live ? 'live' : ''}">${val}</span><span class="muted sm">${unit}</span></div><div class="bar"><div style="width:${p}%"></div></div><div class="muted xs" style="margin-top:6px">${sub}</div></div>`;
  const stageTxt = { ping: '응답 시간 재는 중…', up1: '보내기 측정 중 (연결 1개)…', upn: '보내기 측정 중 (연결 4개)…', down: '받기 측정 중…', disk: '디스크 측정 중…' }[sp.stage] || '';
  $('sp-gauges').innerHTML =
    g('보내기', up != null ? Math.round(up / 1e6) : '–', 'MB/s', pct(up), running && ['up1', 'upn'].includes(sp.stage) ? stageTxt : up != null ? (rec ? rec.when : '') : '아직 측정 전', running && ['up1', 'upn'].includes(sp.stage)) +
    g('받기', down != null ? Math.round(down / 1e6) : '–', 'MB/s', pct(down), running && sp.stage === 'down' ? stageTxt : down != null ? '' : '아직 측정 전', running && sp.stage === 'down') +
    g('응답 시간', cur.rtt != null ? cur.rtt.toFixed(cur.rtt < 10 ? 1 : 0) : (running ? '…' : '–'), 'ms', cur.rtt != null ? Math.min(100, cur.rtt) : 0, cur.rtt != null ? (cur.rtt < 2 ? '같은 사무실 안 · 아주 빠름' : cur.rtt < 15 ? '가까운 거리' : '먼 거리 (외부망)') : running ? stageTxt : '아직 측정 전', false);
  const bar = (lbl, v, max, cls) => `<div class="brow"><span class="lbl">${lbl}</span><div class="bar ${cls || ''}"><div style="width:${v ? Math.min(100, v / max * 100) : 0}%"></div></div><span class="val num">${v ? mbps(v) : '–'}</span></div>`;
  const maxU = Math.max(cur.up1 || 0, cur.upn || 0, 1);
  $('sp-conns').innerHTML = bar('연결 1개', cur.up1, maxU * 1.1) + bar('연결 4개', cur.upn, maxU * 1.1);
  const dpath = running ? spDisk : rec?.disk_path;
  $('sp-disk-title').textContent = dpath ? `디스크 ${dpath}` : '디스크';
  $('sp-diskbars').innerHTML = bar('쓰기', cur.disk_write, Math.max(cur.disk_write || 0, up || 0, 1) * 1.1, 'done');
  const netBest = Math.max(cur.upn || 0, cur.up1 || 0);
  $('sp-disk-note').textContent = cur.disk_write ? (cur.disk_write < netBest * 0.9 ? '네트워크보다 느려서 받는 속도를 막아요' : '받는 속도를 막지 않아요') : '받을 때 중요한 쓰기 속도만 측정해요';

  // 해석
  const v = $('sp-verdict');
  let cls = '', title, text, est = '';
  if (running) { title = '측정하고 있어요'; text = `${stageTxt} 10초 정도 걸려요.`; }
  else if (sp.stage === 'error' && sp.peer_name === peer?.name) { cls = 'warn'; title = '측정하지 못했어요'; text = sp.error; }
  else if (!rec) { title = '측정 시작을 누르세요'; text = '보내기·받기 속도, 응답 시간, 받을 디스크의 쓰기 속도를 함께 재고 무엇이 병목인지 알려드려요.'; }
  else {
    const net = netBest, disk = rec.disk_write, name = rec.peer_name;
    if (disk && disk < net * 0.9) { cls = 'warn'; title = `받는 디스크가 병목이에요`; text = `네트워크는 ${mbps(net)}인데 ${rec.disk_path} 쓰기가 ${mbps(disk)}라서, 받는 속도가 디스크에 맞춰져요. SSD에 받거나 다른 저장 위치를 고르면 빨라져요.`; }
    else if (rec.link === 'wifi') { cls = 'warn'; title = `${name}와(과) Wi-Fi로 연결돼 있어요`; text = `지금 ${mbps(net)}예요. Wi-Fi가 병목일 가능성이 커요. 유선 랜선으로 연결하면 보통 100 MB/s 이상 나와요.`; }
    else if (rec.link === 'vpn' || rec.rtt > 15) { title = '외부망(VPN)으로 연결돼 있어요'; text = `응답 시간이 ${rec.rtt.toFixed(0)} ms라 연결 하나로는 속도가 덜 나와요. 연결 4개일 때 ${mbps(rec.upn)}로, 연결 1개(${mbps(rec.up1)})보다 ${(rec.upn / Math.max(rec.up1, 1)).toFixed(1)}배예요. 한계는 양쪽 인터넷 속도예요.`; }
    else if (net >= 90e6) { cls = 'good'; title = `${name}와(과) 최고 속도에 가깝게 연결돼 있어요`; text = `병목은 네트워크(1 Gbps 유선)예요${disk ? '. 디스크는 충분히 빨라요' : ''}. 더 빠르게 하려면 10 GbE 장비가 필요해요.`; }
    else if (net >= 40e6) { title = '보통 속도예요'; text = `${mbps(net)}예요. 1 Gbps 유선이면 110 MB/s 가까이 나와야 해요. 중간 허브·공유기, 랜선 규격(Cat5e 이상)을 확인해 보세요.`; }
    else { cls = 'warn'; title = '느린 편이에요'; text = `${mbps(net)}예요. Wi-Fi 신호, 공유기, 랜선 연결 상태를 확인해 보세요.`; }
    const eff = disk ? Math.min(net, disk) : net;
    if (eff > 0) est = `<div class="est"><span>10 GB → <b class="num">약 ${dur(10e9 / eff)}</b></span><span>50 GB → <b class="num">약 ${dur(50e9 / eff)}</b></span><span>100 GB → <b class="num">약 ${dur(100e9 / eff)}</b></span></div>`;
  }
  v.className = 'verdict ' + cls;
  v.innerHTML = `<div class="verdict-icon"><svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="#2B2D2F" stroke-width="2.2" aria-hidden="true"><path d="M12 3v3M12 18v3M3 12h3M18 12h3"/><circle cx="12" cy="12" r="4"/></svg></div><div class="grow"><div class="verdict-title">${esc(title)}</div><div class="verdict-text">${esc(text)}</div>${est}</div>`;

  // 기록
  const hist = state.speed_history;
  $('sp-history').innerHTML = hist.length ? hist.slice(0, 8).map((r) => {
    const best = Math.max(r.upn, r.up1);
    return `<div class="hrow"><div class="top"><span style="font-weight:600">${esc(r.peer_name)}</span><span class="num" style="font-weight:700;color:${best >= 80e6 ? 'var(--green-ink)' : 'var(--warn)'}">${mbps(best)}</span></div><div class="bot"><span>${esc(r.when)}</span><span>${LINK[r.link] || ''}${r.rtt > 15 ? ' · 외부' : ''}</span></div></div>`;
  }).join('') : '<div class="muted sm" style="margin-top:8px">아직 기록이 없어요</div>';
  // 같은 기기 직전 측정과 비교
  let note = '';
  if (hist.length >= 2) {
    const [a, ...rest] = hist; const b = rest.find((r) => r.peer_key === a.peer_key);
    if (b && Math.max(a.upn, a.up1) < Math.max(b.upn, b.up1) * 0.6) note = `${a.peer_name} 측정값이 직전(${b.when})보다 크게 낮아요. ${a.link === 'wifi' ? '공유기 위치나 Wi-Fi 채널을' : '랜선과 공유기를'} 확인해 보세요.`;
  }
  $('sp-history-note').textContent = note;
}
$('sp-peers').addEventListener('click', (e) => { const b = e.target.closest('[data-sp]'); if (!b) return; spKey = b.dataset.sp; renderSpeed(); });
$('sp-disk').addEventListener('change', async (e) => {
  if (e.target.value === '__pick') {
    const d = await invoke('plugin:dialog|open', { options: { directory: true, multiple: false, title: '측정할 디스크(폴더)' } });
    spDisk = d || spDisk;
  } else spDisk = e.target.value;
  renderSpeed();
});
$('sp-start').onclick = async () => {
  const p = state.peers.find((x) => x.key === spKey);
  if (!p) return;
  try { await invoke('speed_test', { peerKey: p.key, peerName: p.name, peerAddr: p.addr, diskPath: spDisk || null }); }
  catch (e) { toast(String(e)); }
  refresh();
};

// ───────── 휴대폰과 주고받기 ─────────
let phoneOpen = false;
let phoneKey = '';
const PH_IC = '<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><rect x="7" y="2.5" width="10" height="19" rx="2.2"/><path d="M11 18.5h2"/></svg>';
async function openPhone() {
  phoneOpen = true;
  $('phone').hidden = false;
  try { await invoke('phone_open'); $('ph-error').hidden = true; }
  catch (e) { $('ph-error').hidden = false; $('ph-error').textContent = String(e) + ' · 네트워크 진단에서 방화벽을 확인하세요.'; }
  phoneKey = ''; await refresh(); renderPhone();
}
function closePhone() { phoneOpen = false; $('phone').hidden = true; document.querySelector('.ph-drop')?.classList.remove('over'); }
$('tool-phone').onclick = openPhone;
$('ph-close').onclick = closePhone;
$('phone').addEventListener('click', (e) => { if (e.target.id === 'phone') closePhone(); });
$('ph-newcode').onclick = async () => { await invoke('phone_new_code'); refresh(); };
$('ph-add').onclick = async () => { const r = await pick(false); if (r) { await invoke('phone_add_shared', { paths: [].concat(r) }); refresh(); } };
$('ph-dir-change').onclick = async () => {
  const d = await invoke('plugin:dialog|open', { options: { directory: true, multiple: false, title: '휴대폰에서 받은 파일 저장 위치' } });
  if (d) { await invoke('phone_set_dir', { path: d }); refresh(); }
};
$('ph-ask').onchange = async (e) => { await invoke('phone_set_ask', { on: e.target.checked }); refresh(); };
$('ph-devices').addEventListener('click', async (e) => {
  const b = e.target.closest('[data-ph]'); if (!b) return;
  if (b.dataset.ph === 'allow' || b.dataset.ph === 'deny') await invoke('phone_decide', { id: b.dataset.id, allow: b.dataset.ph === 'allow' });
  if (b.dataset.ph === 'forget-web') await invoke('phone_forget_web');
  if (b.dataset.ph === 'cut') await invoke('phone_disconnect', { id: b.dataset.id });
  refresh();
});
$('ph-shared').addEventListener('click', async (e) => {
  const b = e.target.closest('[data-unshare]'); if (!b) return;
  await invoke('phone_remove_shared', { index: Number(b.dataset.unshare) }); refresh();
});
function phoneTick() {
  if (!phoneOpen || !state?.phone) return;
  const left = Math.max(0, state.phone.code_until - Math.floor(Date.now() / 1000));
  $('ph-left').textContent = left ? `${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')} 남음` : '코드 끝남';
}
setInterval(phoneTick, 1000);
function renderPhone() {
  const ph = state?.phone; if (!ph) return;
  const live = ph.devices.filter((d) => d.active);
  $('tool-phone').classList.toggle('live', live.length > 0);
  $('tool-phone-sub').textContent = ph.pending.length ? '연결 요청이 왔어요' : live.length ? `${live.length}대 연결됨` : 'QR로 연결 · 앱 설치 없음';
  if (!phoneOpen) return;
  phoneTick();
  const key = JSON.stringify([ph.qr.length, ph.url, ph.pending, ph.devices, ph.shared, ph.dir, ph.ask, ph.web_idle, state.jobs.filter((j) => ph.devices.some((d) => d.job === j.id)).map((j) => [j.done, j.state, j.speed])]);
  if (key === phoneKey) return; phoneKey = key;
  $('ph-qr').innerHTML = ph.qr;
  const host = ph.url.replace(/^http:\/\//, '').replace(/\/j\/.*$/, '');
  $('ph-addr').textContent = host;
  $('ph-code').textContent = ph.code;
  $('ph-dir').textContent = ph.dir;
  $('ph-ask').checked = ph.ask;
  const at = ph.pending.length ? 1 : live.length ? 2 : 0;
  $('ph-steps').innerHTML = [['QR 찍기', '카메라 앱으로 찍으면 바로 열려요'], ['PC에서 허용', '처음 한 번만 물어봐요'], ['보내고 받기', '휴대폰 화면에서 파일 고르기']]
    .map(([t, d], i) => `<div class="ph-step ${i === at ? 'on' : i < at ? 'past' : ''}"><div class="ph-step-t"><span class="ph-step-n num">${i + 1}</span>${t}</div><div class="ph-step-d">${d}</div></div>`).join('');
  let h = ph.pending.map((p) => `
    <div class="ph-ask">${PH_IC}<div class="grow"><b class="sm">${esc(p.name)}이(가) 연결하려고 해요</b><div class="muted xs">${esc(p.ip)} · 처음 보는 휴대폰</div></div>
      <button class="btn sm" data-ph="deny" data-id="${p.id}">거절</button><button class="btn dark sm" data-ph="allow" data-id="${p.id}">허용</button></div>`).join('');
  h += ph.devices.map((d) => {
    const j = d.job && state.jobs.find((x) => x.id === d.job);
    const pct = j && j.total ? Math.min(100, j.done / j.total * 100) : 0;
    const detail = j ? `${esc(j.title)} · ${bytes(j.done)} / ${bytes(j.total)}${j.speed > 0 ? ' · ' + mbps(j.speed) : ''}` : d.ip ? `${esc(d.ip)} · ${d.active ? '연결됨' : '화면이 꺼져 있어요'}` : '앱에서 열면 자동으로 연결돼요';
    return `<div class="ph-dev"><span class="ph-dev-ic">${PH_IC}</span><div class="grow"><div style="display:flex;align-items:center;gap:6px"><b class="sm">${esc(d.name)}</b><span class="ph-pill ${j || d.active ? '' : 'idle'}">${j ? '받는 중' : d.active ? '연결됨' : d.ip ? '쉬는 중' : '등록됨'}</span></div>
      <div class="muted xs" style="margin-top:2px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis">${detail}</div>${j ? `<div class="bar"><div style="width:${pct}%"></div></div>` : ''}</div>
      <button class="btn sm" data-ph="cut" data-id="${esc(d.id)}">${d.ip ? '연결 끊기' : '등록 해제'}</button></div>`;
  }).join('');
  if (!h) h = '<div class="ph-wait"><span class="ph-dots"><span></span><span></span><span></span></span>휴대폰이 연결되기를 기다리는 중</div>';
  if (ph.web_idle) h += `<div class="ph-dev"><div class="grow muted xs">웹으로 허용했던 휴대폰 ${ph.web_idle}대</div><button class="btn sm" data-ph="forget-web">모두 해제</button></div>`;
  $('ph-devices').innerHTML = h;
  const EXT = (n) => { const i = n.lastIndexOf('.'); return i > 0 ? n.slice(i + 1, i + 5).toUpperCase() : 'FILE'; };
  $('ph-shared').innerHTML = ph.shared.map((f, i) => `<div class="ph-file"><span class="tag">${esc(EXT(f.name))}</span><span class="grow">${esc(f.name)}</span><span class="muted xs num">${bytes(f.size)}</span><button class="icon-btn" style="width:26px;height:26px" data-unshare="${i}" aria-label="빼기" title="빼기">${IC_X}</button></div>`).join('');
}

loop();
