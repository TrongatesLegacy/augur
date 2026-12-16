// Auto betting on the pages: Live's column (the stream's Kick chat with the auto bet's status, its Arm switch and the
// countdown's Cancel), placing that chat over its spot, and how History says which bets Augur placed.
import { invoke } from './bridge.js';
import { ago, esc, fmt, signed } from './format.js';
import { shotAttrs } from './shots.js';

// an auto bet's status (autobet::AutoBet), as History and Live say it
export const AUTO_STATUS = {
  sending: ['Sending', 'gold'],
  sent: ['Typed in', 'gold'],
  seen: ['In chat', 'gold'],
  confirmed: ['Confirmed', 'ok'],
  unconfirmed: ['Unconfirmed', 'bad'],
  failed: ['Not sent', 'bad'],
  cancelled: ['Cancelled', 'muted'],
  skipped: ['Skipped', 'muted'],
};

export const statusChip = (s) => {
  const [label, tone] = AUTO_STATUS[s] || [s, 'muted'];
  return `<span class="ast ${tone}">${esc(label)}</span>`;
};

// "Auto" or "Manual" on one of your bets, with ×2 when you and Augur both bet on the fight
export function viaChip(v) {
  if (!v) return '';
  const auto = v.via === 'auto';
  const title = auto ? `Augur placed this bet (auto betting)${v.status ? `: ${AUTO_STATUS[v.status]?.[0] || v.status}` : ''}` : 'You placed this bet';
  return `<span class="via ${auto ? 'auto' : 'man'}${v.double ? ' dbl' : ''}" title="${esc(title)}${v.double ? '. You and Augur both bet on this fight' : ''}">${auto ? 'Auto' : 'Manual'}${v.double ? ' ×2' : ''}</span>`;
}

// the time call after an auto bet (autobet::AutoBet's time_ fields), as History says it: the command, the line, the
// kind of bet it's on, and once its fight settles how it went and what it added (how that's known on hover). Null when
// there wasn't one.
const TIME_OUTCOME = { right: ['right', 'ok'], wrong: ['wrong', 'bad'], level: ['on the line', 'muted'], 'bet lost': ['bet lost', 'muted'] };
const TIME_STATUS = { waiting: 'waiting', sent: 'sent', confirmed: 'in', unconfirmed: 'no answer', failed: 'not sent', skipped: 'none' };
const TIME_KIND = {
  fixed: 'A fixed-rate bet: a right call doubles its fixed-rate profit, a wrong one halves it',
  pool: 'A pool-share bet: the call moves its fixed rate (1.5x right, 1.13x wrong on a 1.25x bet), and the pool share comes on top',
  late: 'A pool share came after the bet (the reply showed none): the call moves its fixed rate, and the share comes on top',
};
// the reply says which when the bet goes in; a share that came later only shows in the payout (autobet::score_time_calls)
function timeKind(a) {
  if (/pool share/i.test(a.reply || '')) return ['pool', TIME_KIND.pool];
  if (/didn.t show/.test(a.time_check || '')) return ['pool', TIME_KIND.late];
  return a.reply ? ['fixed', TIME_KIND.fixed] : ['', ''];
}
export function timeCall(a) {
  if (!a?.time_status) return null;
  if (!a.time_command) return { cmd: 'none', text: '', tone: 'muted', title: a.time_note || 'No time call' };
  const line = a.time_line != null ? `${a.time_line}s` : '';
  const [word, tone] = TIME_OUTCOME[a.time_outcome] || [TIME_STATUS[a.time_status] || a.time_status, a.time_status === 'failed' ? 'bad' : 'muted'];
  const extra = a.time_extra != null && a.time_outcome !== 'bet lost' ? ` ${signed(a.time_extra)}` : '';
  const [kind, kindWhy] = timeKind(a);
  const title = [line && `The bot's line: a K.O. before or after ${line}`, kindWhy, a.time_check, a.time_note].filter(Boolean).join(' · ');
  return { cmd: a.time_command, line, kind, text: `${word}${extra}`, tone, title };
}

// the time call as one line's pieces: its line and kind muted, how it went in its tone. `short` for the breakdown's
// narrow K.O. column: the line without the word
export const timeBits = (t, short = false) =>
  `${esc([t.line && (short ? t.line : `${t.line} line`), t.kind].filter(Boolean).join(' · '))} · <span class="${t.tone}">${esc(t.text)}</span>`;

// a won auto bet's result split three ways: the fixed rate (the bot's reply), what its time call made, and the pool
// share as what's left. Null when it can't be split (a loss, or no rate in the reply).
export function breakdown(a, result) {
  if (!a || result == null || result <= 0) return null;
  const rate = +((a.reply || '').match(/\((\d+(?:\.\d+)?)x\)/) || [])[1];
  if (!rate || !a.amount) return null;
  const fixed = Math.round(a.amount * (rate - 1));
  const timed = a.time_command && a.time_outcome && a.time_outcome !== 'bet lost';
  const time = timed ? a.time_extra || 0 : 0;
  const parts = [{ key: 'fixed', label: 'Fixed rate', how: `${fmt(a.amount)} at ${rate}x`, n: fixed }];
  if (timed) parts.push({ key: 'time', label: 'Time call', how: `${a.time_command} · ${/^stated/.test(a.time_check || '') ? 'as the site said' : 'by the rule'}`, n: time });
  // a time call that went in but isn't scored yet (no K.O. time): what's left is its share and the pool's together
  const unscored = a.time_command && !a.time_outcome && ['confirmed', 'sent', 'unconfirmed'].includes(a.time_status);
  parts.push({ key: 'pool', label: unscored ? 'Time call and pool share' : 'Pool share', how: unscored ? 'the time call isn’t scored yet' : 'what’s left', n: result - fixed - time });
  return { total: result, parts };
}

// the breakdown as a card that opens on hover or focus under the result: a bar of what made the profit, then a row
// each, then the total
export function breakdownCard(b) {
  const gains = b.parts.filter((x) => x.n > 0);
  const sum = gains.reduce((t, x) => t + x.n, 0) || 1;
  const bar = gains.map((x) => `<i class="bk-${x.key}" style="width:${((x.n / sum) * 100).toFixed(1)}%"></i>`).join('');
  const row = (x) =>
    `<span class="bkr"><i class="bksw bk-${x.key}"></i><span>${esc(x.label)}<small>${esc(x.how)}</small></span><b class="${x.n < 0 ? 'bad' : ''}">${signed(x.n)}</b></span>`;
  return `<span class="bkd" role="tooltip"><span class="bkh">How ${signed(b.total)} was made</span><span class="bkbar">${bar}</span>${b.parts.map(row).join('')}<span class="bkr bkt"><span>Profit</span><b>${signed(b.total)}</b></span></span>`;
}

// the card sits in fixed position under its result, kept inside the window: the duel's stage clips anything that
// hangs out of it
export function wireBreakdown(root) {
  root.querySelectorAll('.split').forEach((el) => {
    const card = el.querySelector('.bkd');
    if (!card) return;
    const place = () => {
      const r = el.getBoundingClientRect();
      const w = card.offsetWidth;
      const left = Math.max(8, Math.min(innerWidth - w - 8, r.left + r.width / 2 - w / 2));
      const below = r.bottom + 8 + card.offsetHeight < innerHeight;
      card.style.left = `${left}px`;
      card.style.top = `${below ? r.bottom + 8 : r.top - 8 - card.offsetHeight}px`;
    };
    el.addEventListener('mouseenter', place);
    el.addEventListener('focus', place);
    // a click keeps it open until the next click anywhere
    el.addEventListener('click', (e) => {
      e.stopPropagation();
      place();
      el.classList.toggle('open');
      if (el.classList.contains('open')) addEventListener('click', () => el.classList.remove('open'), { once: true });
    });
  });
}

// one line of auto betting's record: what it did on a fight, and why
const timeLine = (b) => {
  const t = timeCall(b);
  return t && t.cmd !== 'none' ? `<small title="${esc(t.title)}">Time call <b>${esc(t.cmd)}</b> ${timeBits(t)}</small>` : '';
};

export const autoRow = (b) =>
  `<div class="row arow"><span>${statusChip(b.status)} <b>${esc(b.command || '—')}</b> <span class="muted">${esc(b.home_pal)} vs ${esc(b.away_pal)}</span>${b.test ? ' <span class="ast muted">test</span>' : ''}${
    b.reason ? `<small>${esc(b.reason)}</small>` : b.reply ? `<small>${esc(b.reply.slice(0, 90))}</small>` : ''
  }${timeLine(b)}</span><span class="small">${ago(b.claimed_at)}</span></div>`;

// Live's column: signed out, a way to Settings; signed in, the auto bet's status above the chat
export function column(a) {
  if (!a.signed_in)
    return `<div class="kcol"><div class="panel kpanel"><div class="ph"><h3>Auto bet</h3></div>
      <p class="small">Sign in to Kick to see the stream's chat here and bet by itself.</p>
      <button class="btn sm" id="kgo">Sign in in Settings</button></div></div>`;
  const where = a.test ? `Test mode: into your own chat (<b>${esc(a.channel || 'set your Kick name')}</b>)` : a.channel ? `Into <b>${esc(a.channel)}</b>’s chat` : 'No channel set';
  // a line each, so neither breaks in the middle: where the bets go, then today's tally
  const today = a.today?.[0] ? `Today <b>${fmt(a.today[0])}</b> bet${a.today[0] === 1 ? '' : 's'} · <b>${fmt(a.today[1])}</b> credits` : '';
  const cd = a.phase === 'countdown' && a.countdown_until;
  // a time call waiting out slow mode: its own countdown, with nothing to cancel
  const wait = a.phase === 'sending' && a.countdown_until;
  const secs = (until) => Math.max(1, Math.ceil((until - Date.now()) / 1000));
  const status = !a.armed
    ? `<span class="dot idle"></span>Off · arm it for this session`
    : a.problem
      ? `<span class="bad">Can't bet: ${esc(a.problem)}</span>`
      : cd
        ? `<span class="dot"></span><b>${esc(a.command)}</b> in <b id="kcd">${secs(a.countdown_until)}</b>s <button class="btn sm ghost" id="kcx">Cancel</button>`
        : wait
          ? `<span class="dot"></span>${esc(a.message)} in <b id="kcd">${secs(a.countdown_until)}</b>s`
          : `<span class="dot ${a.phase === 'done' && a.bet && ['failed', 'unconfirmed'].includes(a.bet.status) ? 'bad' : a.phase === 'waiting' || a.phase === 'idle' ? 'idle' : ''}"></span>${a.bet ? `${statusChip(a.bet.status)} <b>${esc(a.bet.command)}</b> ` : ''}${esc(a.message || 'Armed')}`;
  return `<div class="kcol"><div class="panel kpanel"><div class="ph"><h3>Auto bet</h3><button class="tog ${a.armed ? 'on' : ''}" id="karm" aria-pressed="${!!a.armed}" aria-label="Arm auto bet"></button></div>
    <div class="kst">${status}</div>
    <div class="ksub"><span>${where}</span>${today ? `<span>${today}</span>` : ''}</div>${streamLine(a.stream)}</div>
    ${a.stream && a.stream.status !== 'off' ? '<div class="panel kstream" id="kstream"><span class="small">The stream</span></div>' : ''}
    <div class="panel kchat" id="kchat"><span class="small">Kick chat</span></div></div>`;
}

// What the stream reader is doing, under auto bet's status: a chip, then the hidden side and its stats (or what
// it's waiting on, on hover), then how far behind live. With nothing hidden, its check on the fight instead. A
// warning instead when it keeps missing. Nothing while idle.
function streamLine(v) {
  if (!v || v.status === 'off') return '';
  if (v.warning) return `<div class="kstr"><span class="ast bad">Stream</span><span class="bad">${esc(v.warning)}</span></div>`;
  if (!['watching', 'read', 'checking', 'checked', 'misread'].includes(v.status)) return '';
  const how = [v.height ? `${v.height}p` : '', v.latency != null ? `${v.latency.toFixed(1)}s behind live` : ''].filter(Boolean).join(' · ');
  const behind = how ? `<small>${how}</small>` : '';
  if (v.status === 'checking') return `<div class="kstr" title="${esc(v.message)}"><span class="ast gold">Checking</span><span>the reader on this fight</span>${behind}</div>`;
  if (v.status === 'checked' || v.status === 'misread') {
    const ok = v.status === 'checked';
    return `<div class="kstr" ${v.shot ? '' : `title="${esc(v.message)}"`}>${tag(v, ok ? 'ok' : 'bad', ok ? 'Checked' : 'Misread')}<span>${ok ? 'both sides read right' : 'a side read wrong'}</span>${behind}</div>`;
  }
  const side = v.side ? `${esc(v.side)} side` : 'the hidden side';
  if (v.status === 'read' && v.stats) {
    const nums = v.stats.map((n) => `<b>${fmt(n)}</b>`).join('<i>/</i>');
    return `<div class="kstr" ${v.shot ? '' : `title="${esc(v.message)}"`}>${tag(v, 'ok', 'Read')}<span>${side} ${nums}</span>${behind}</div>`;
  }
  return `<div class="kstr" title="${esc(v.message)}"><span class="ast gold">Watching</span><span>for the ${side}’s stats</span>${behind}</div>`;
}

// the chip on the stream line: with a frame kept, hovering shows it beside the chip and a click opens it full size
const tag = (v, tone, word) => `<span class="ast ${tone}${v.shot ? ' has' : ''}" ${v.shot ? shotAttrs(v.shot, v.message) : ''}>${word}</span>`;

// The webviews' spot on Live: the page's CSS pixels, which the app scales by the window's zoom. None when it's not
// on the page.
const spotOf = (id) => {
  const r = document.getElementById(id)?.getBoundingClientRect();
  return r && r.width > 40 ? { x: r.left, y: r.top, w: r.width, h: r.height, visible: true } : null;
};

// Puts the chat webview over its spot on Live (or hides it, with no spot), and the stream's player over its spot
// above it: the page's CSS pixels and its own width, which the app turns into the window's pixels at whatever zoom the
// page is really at.
export function placeChat() {
  const spot = spotOf('kchat') || { x: 0, y: 0, w: 0, h: 0, visible: false };
  return invoke('chat_place', { spot, stream: spotOf('kstream'), pageWidth: window.innerWidth }).catch(() => {});
}

// The chat and the stream follow their boxes whenever those change size (the zoom landing late on Windows, the
// column's contents changing), not just when Live is drawn
let follow = null;
function followBoxes() {
  follow?.disconnect();
  follow = new ResizeObserver(() => requestAnimationFrame(placeChat));
  for (const id of ['kchat', 'kstream']) {
    const el = document.getElementById(id);
    if (el) follow.observe(el);
  }
}

// Live's and the popover's Copy beside an armed auto bet: its status, and whether Copy is dimmed (an auto bet on this
// fight has gone out, so copying would bet twice). Copy stays usable either way: after a Cancel, a skip or a failed
// send the bet is yours to type. Test mode bets into your own chat, so it changes nothing here.
export const WENT_OUT = ['sending', 'sent', 'seen', 'confirmed', 'unconfirmed'];
export function besideCopy(a) {
  if (!a?.enabled || !a.armed || a.test) return { note: '', dim: false };
  const out = !!a.bet && WENT_OUT.includes(a.bet.status);
  const chip = a.bet ? statusChip(a.bet.status) : a.phase === 'countdown' ? '<span class="ast gold">Soon</span>' : '<span class="ast">Armed</span>';
  return { note: `<span class="anote" title="Auto bet: ${esc(a.message || 'armed')}">${chip}</span>`, dim: out };
}

// Hides the chat webview (another tab is showing)
export const hideChat = () => {
  follow?.disconnect();
  return invoke('chat_place', { spot: { x: 0, y: 0, w: 0, h: 0, visible: false }, stream: null, pageWidth: null }).catch(() => {});
};

let tick = null;

// Live's column, wired: Arm, Cancel, the countdown ticking, and the chat placed over its spot
export function wireColumn(app, rerender) {
  clearInterval(tick);
  const { state, flash } = app;
  document.getElementById('kgo')?.addEventListener('click', () => ((state.settingsPage = 'autobet'), app.show('settings')));
  document.getElementById('karm')?.addEventListener('click', async () => {
    try {
      state.auto = await invoke('auto_arm', { on: !state.auto.armed });
      rerender();
    } catch (e) {
      flash(e);
    }
  });
  document.getElementById('kcx')?.addEventListener('click', () => invoke('auto_cancel').catch(flash));
  const cd = document.getElementById('kcd');
  if (cd) tick = setInterval(() => (cd.textContent = Math.max(1, Math.ceil((state.auto.countdown_until - Date.now()) / 1000))), 250);
  placeChat();
  followBoxes();
}
