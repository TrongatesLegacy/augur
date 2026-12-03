// Live: the duel that's up, built from the same pieces as a call's breakdown in History (the headline, how Augur is
// calling it and the tale of the tape), plus what only Live has: the bet to copy, the projected HP race (the "before"
// of the breakdown's How it went), the head to head, what's next and the chat line.
import { besideCopy, column, wireColumn } from '../lib/auto.js';
import { headline, tape, waterfall } from '../lib/callparts.js';
import { streamChip, viewReads, wireShots } from '../lib/shots.js';
import { moments, projectedGap, wireWorm, worm } from '../lib/worm.js';
import { copyText } from '../lib/clipboard.js';
import { esc, feedProblem, fmt, pct, short, shortDay, signed, todayIso } from '../lib/format.js';
import { SHORT, face, orb, pickVoice, voiceLine, whyLine } from '../lib/pal.js';
import { betCommand } from '../lib/stake.js';
import { columns, empty, icon, ring, signedBar } from '../lib/viz.js';

// the queue. Off air it's a panel of its own; with a duel up it sits compact under the chat line, two to a row
function upNext(live, compact, chips = 3) {
  const q = live?.queue || [];
  // during a duel: a strip in the top bar, the next few as chips (pals show at the bell)
  if (compact)
    return `<div class="unstrip ml" title="Pals show at the bell"><span class="label">Up next</span>${
      q.length
        ? q
            .slice(0, chips)
            .map((x) => `<span class="unc" title="${esc(x.home)} vs ${esc(x.away)}"><i>#${x.pos}</i><span>${esc(x.home)}</span><em>vs</em><span>${esc(x.away)}</span></span>`)
            .join('') + (q.length > chips ? `<span class="small">+${q.length - chips}</span>` : '')
        : '<span class="small">nothing queued</span>'
    }</div>`;
  const body = q.length
    ? `<div class="fillin">${q.map((x) => `<div class="row"><span>${esc(x.home)} <span class="small">vs</span> ${esc(x.away)}</span><span class="small">#${x.pos}</span></div>`).join('')}</div>`
    : empty('queue', 'Nothing queued', 'Fights show here as chat lines them up.');
  return `<div class="panel col list"><div class="ph"><h3>Up next</h3><span>pals show at the bell</span></div>${body}</div>`;
}

// what Augur says to bet, under its pick in the headline: the command with a copy button, the credits, and why
function bet(p, stake, command, auto) {
  // armed, the auto bet's status sits beside Copy; Copy dims once an auto bet on this fight has gone out
  const { note, dim } = besideCopy(auto);
  const copy =
    note +
    (command
      ? `<button class="btn sm${dim ? ' dim' : ''}" id="cmd" title="${dim ? 'Auto bet already in for this fight: copying would bet it twice' : `Copy ${esc(command)} for chat`}">Copy</button>`
      : '');
  if (!stake) return { verdict: `<div class="lbet"><b>${esc(command)}</b>${copy}</div>`, line: esc(whyLine(p)) };
  if (!stake.amount) return { verdict: `<div class="lbet off"><b>No bet</b>${copy}</div>`, line: esc(stake.why) };
  return { verdict: `<div class="lbet"><b>${esc(stake.command)}</b><span>${fmt(stake.amount)} credits</span>${copy}</div>`, line: esc(stake.why) };
}

// a name as one of the owners: a meeting's sides and the rivalry's records name them as the site shows them
const same = (name, s) => [s.owner, s.owner_key].some((n) => n && n.toLowerCase() === String(name || '').toLowerCase());

// the two owners face to face, their record, their latest meetings, then the two species' own record
function headToHead(p) {
  const r = p.owners;
  const h = p.home;
  const a = p.away;
  const ms = r?.meetings || [];
  // each meeting from this duel's sides: the home owner's pal and the away owner's (the site's order is that duel's)
  const rows = ms.map((m) => {
    const [mh, ma] = same(m.sides[1].owner, h) || same(m.sides[0].owner, a) ? [m.sides[1], m.sides[0]] : m.sides;
    return { when: m.when, h: mh, a: ma };
  });
  const wins = (s, mine) => r?.owners?.find(([n]) => same(n, s))?.[1] ?? rows.filter((x) => x[mine].won).length;
  const [hw, aw] = [wins(h, 'h'), wins(a, 'a')];
  const n = hw + aw || ms.length;
  const since = r?.since ? new Date(r.since + 'T12:00:00Z').toLocaleDateString(undefined, { day: 'numeric', month: 'short' }) : '';
  const sub = !r ? 'owners · pals' : n ? `${fmt(n)} meeting${n === 1 ? '' : 's'}${since ? ` since ${esc(since)}` : ''}` : 'first meeting';
  const owner = (s, cls) => `<div class="hho ${cls}">${face(s.owner, `${cls} hf`, 22)}<span title="${esc(s.owner)}">${esc(s.owner)}</span></div>`;
  const lead = hw > aw ? 'h' : aw > hw ? 'a' : '';
  const score = n
    ? `<b class="hhs${lead ? ` l${lead}` : ''}" aria-label="${esc(h.owner)} ${fmt(hw)}, ${esc(a.owner)} ${fmt(aw)}"><i class="h">${fmt(hw)}</i>–<i class="a">${fmt(aw)}</i></b>`
    : '<span class="hhx">vs</span>';
  const bar = n ? `<div class="sb hhb">${hw ? `<i class="home" style="flex:${hw}"></i>` : ''}${aw ? `<i class="away" style="flex:${aw}"></i>` : ''}</div>` : '';
  const record = r ? `<div class="hhv${n ? '' : ' new'}">${owner(h, 'h')}${score}${owner(a, 'a')}</div>${bar}` : '';
  const pal = (x, cls) => `<span class="hp ${cls}${x.won ? ' w' : ''}" title="${esc(x.pal)}${x.won ? ' won' : ''}">${x.won ? '<i class="cr" aria-label="won">♛</i>' : ''}${esc(x.pal)}</span>`;
  const list = !r
    ? `<div class="hhe">Owner head to head not loaded</div>`
    : rows.length
      ? `<div class="hhm">${rows.map((x) => `<div class="hhr"><span class="wn">${esc(x.when)}</span>${pal(x.h, 'h')}<span class="vs">vs</span>${pal(x.a, 'a')}</div>`).join('')}</div>`
      : `<div class="hhe">They haven’t met before: this is the first</div>`;
  const ph = p.pal_h2h;
  const met = ph.home_wins + ph.away_wins;
  const palLead = ph.home_wins > ph.away_wins ? 'h' : ph.away_wins > ph.home_wins ? 'a' : '';
  const mid =
    h.pal === a.pal
      ? '<span class="hpn">mirror match</span>'
      : met
        ? `<b class="hhs sm${palLead ? ` l${palLead}` : ''}"><i class="h">${fmt(ph.home_wins)}</i>–<i class="a">${fmt(ph.away_wins)}</i></b>`
        : '<span class="hpn">never met</span>';
  const species = `<div class="hhp"><span class="label">Pals</span>
    <div class="hpo h">${orb(h.pal, h.slug, 'h', 24)}<span title="${esc(h.pal)}">${esc(h.pal)}</span></div>${mid}<div class="hpo a"><span title="${esc(a.pal)}">${esc(a.pal)}</span>${orb(a.pal, a.slug, 'a', 24)}</div></div>`;
  // the body scrolls as one only in a window too short for it; otherwise just the meetings scroll
  return `<div class="panel col hh"><div class="ph"><h3>Head to head</h3><span>${sub}</span></div><div class="fillin hhw">${record}${list}${species}</div></div>`;
}

// The model's race: each side's HP falling at its projected rate. The favourite lands the K.O. first (at t_fav) and
// keeps 1 - t_fav / t_dog of its HP; its line carries on faintly to where it would have fallen. The end values sit in
// a column beside the chart, so they never overlap however close the lines run.
function hpRace(p) {
  const fav = p.pick === 'home' ? p.home : p.away;
  const dog = p.pick === 'home' ? p.away : p.home;
  const [fc, dc] = p.pick === 'home' ? ['h', 'a'] : ['a', 'h'];
  const tFav = p.pick === 'home' ? p.score.t_home : p.score.t_away;
  const tDog = p.pick === 'home' ? p.score.t_away : p.score.t_home;
  // a side that does no damage on paper never lands its K.O. (t is infinite)
  const ok = tFav > 0 && Number.isFinite(tFav) && tDog > 0;
  const left = ok ? Math.max(0, 1 - tFav / tDog) : 0;
  const W = 230;
  const H = 92;
  const L = 28;
  const T = 8;
  const B = 18;
  // a little past the K.O., or to where the favourite would fall when that's sooner
  const end = ok ? Math.min(tDog, tFav * 1.3) : 1;
  const x = (t) => (L + ((W - L - 4) * t) / end).toFixed(1);
  const y = (v) => (T + (H - T - B) * (1 - v)).toFixed(1);
  const ko = ok ? tFav : end;
  const koX = +x(ko);
  const ghost = ok && end > tFav ? `<path class="gh ${fc}" d="M${x(tFav)} ${y(left)} L${x(end)} ${y(1 - end / tDog)}"/>` : '';
  // the underdog's dashed line goes on top: where the two all but meet, both colours still show
  const svg = `<svg class="race" viewBox="0 0 ${W} ${H}" aria-hidden="true">
    <g class="grid">${[1, 0.5, 0].map((v) => `<line x1="${L}" x2="${W - 4}" y1="${y(v)}" y2="${y(v)}"/><text x="${L - 5}" y="${+y(v) + 3.5}" text-anchor="end">${v * 100}%</text>`).join('')}</g>
    <line class="ko" x1="${koX}" x2="${koX}" y1="${T - 4}" y2="${H - B}"/><text class="kot" x="${koX}" y="${H - 5}" text-anchor="${koX > W - 24 ? 'end' : 'middle'}">K.O.</text>
    ${ghost}
    <path class="ln ${fc}" d="M${x(0)} ${y(1)} L${x(ko)} ${y(left)}"/>
    <path class="ln ${dc} dog" d="M${x(0)} ${y(1)} L${x(ko)} ${y(0)}"/>
    <circle class="${fc}" cx="${koX}" cy="${y(left)}" r="3.2"/><circle class="${dc}" cx="${koX}" cy="${y(0)}" r="3.2"/></svg>`;
  const longer = ok ? tDog / tFav - 1 : 0;
  const small = (f) => (f > 0 && f < 0.01 ? '&lt;1%' : pct(f));
  const endCard = (s, cls, value, sub, dashed) =>
    `<div class="re ${cls}"><div class="rn"><i class="${dashed ? 'd' : ''}"></i><span title="${esc(s.pal)}">${esc(s.pal)}</span></div><div class="rv"><b>${value}</b><small>${sub}</small></div></div>`;
  const note = !ok
    ? 'Not enough to project the race'
    : !Number.isFinite(longer)
      ? `<b class="${dc}">${esc(dog.pal)}</b> does no damage on paper`
      : longer < 0.05
        ? `Neck and neck: <b class="${dc}">${esc(dog.pal)}</b> would need only ${small(longer)} longer`
        : `<b class="${dc}">${esc(dog.pal)}</b> would need ${pct(longer)} longer to land its K.O.`;
  return `<div class="panel hr"><div class="ph"><h3>Projected HP race</h3><span>model estimate</span></div>
    <div class="hrw" role="img" aria-label="${esc(fav.pal)} projected to win with about ${pct(left)} HP left">${svg}
      <div class="rends">${endCard(fav, fc, small(left), 'HP left', false)}${endCard(dog, dc, 'K.O.', 'out first', true)}</div></div>
    <div class="small rnote">${note}</div></div>`;
}

// Who's ahead in the fight that's on (or just finished), from the live feed: the HP gap over the fight, with Augur's
// projected gap at the K.O. marked at the right
function fightPanel(live, p) {
  const f = live.fight;
  const ms = moments(f.hits);
  const last = ms[ms.length - 1];
  const out = last && (last.home === 0 || last.away === 0) ? (last.home === 0 ? 'away' : 'home') : null;
  const w = worm({ hits: f.hits, end: f.secs, ko: out ? last.t : null, winner: out }, { names: [p.home.pal, p.away.pal], proj: projectedGap(p.score), live: live.live, h: 230 });
  return `<div class="panel wpanel"><div class="ph"><h3>Who’s ahead</h3><span>${out ? 'K.O.' : live.live ? `<span class="dot"></span>live · ${Math.floor(f.secs / 60)}:${String(f.secs % 60).padStart(2, '0')}` : 'the fight'}</span></div>${w}</div>`;
}

export function render(app) {
  const { state, main, header } = app;
  const live = state.live;
  // with auto betting on, a column on the right: its status and the stream's chat
  const auto = state.auto?.enabled ? state.auto : null;
  const wrap = (body) => (auto ? `<div class="lwrap grow"><div class="lmain">${body}</div>${column(auto)}</div>` : body);
  const done = () => {
    if (auto) wireColumn(app, () => render(app));
    wireShots(main);
  };
  const p = live?.prediction;
  // the day at a glance, beside the title: the calls right of those settled, and what your bets made. Off air, the last
  // stream's (today's, if there was one today)
  const last = !p ? live?.off_air?.last_stream : null;
  const [right, total] = last ? [last[1], last[2]] : live?.today || [0, 0];
  const profit = last ? live.off_air.last_profit : live?.today_profit;
  const when = !last || last[0] === todayIso() ? 'Today' : `Last stream · ${shortDay(last[0])}`;
  const today =
    (total ? `<div class="pill tday" title="${when === 'Today' ? 'Today’s' : 'The last stream’s'} calls right"><span>${esc(when)} <b>${fmt(right)}/${fmt(total)}</b> · ${pct(right / total)}</span></div>` : '') +
    (profit == null ? '' : `<div class="pill tday ${profit >= 0 ? 'ok' : 'bad'}" title="What your bets made ${when === 'Today' ? 'today' : 'that day'}"><span>${signed(profit)}</span></div>`);
  // the live loop stalled this session: fights went uncalled, said beside the status until Augur restarts
  const stalled = live?.stalled ? `<div class="pill ml warn" title="${esc(live.stalled)}"><span class="dot bad"></span>Missed calls</div>` : '';
  const status = today + stalled + (live?.error
    ? `<div class="pill ml" title="${esc(live.error)}"><span class="dot idle"></span>${feedProblem(live.error)[0]}</div>`
    : p
      ? `${upNext(live, true, today ? 2 : 3)}<div class="pill"><span class="dot"></span>${live.live ? 'Fight on' : 'Picks open'}</div>`
      : `<div class="pill ml"><span class="dot idle"></span>${esc(live?.title || 'Waiting')}</div>`);
  if (!p) {
    const r = live?.last_result;
    const last = r
      ? `Last fight: <span class="${r.right ? 'ok' : 'bad'}">${esc(r.winner_pal)} won ${r.right ? '✓' : '✕'}</span> (${esc(r.home_pal)} vs ${esc(r.away_pal)}${r.ko ? `, K.O. ${esc(r.ko)}` : ''}${r.hp_left != null ? `, ${r.hp_left}% HP left` : ''})`
      : 'Augur checks every few seconds and calls the next fight as soon as it’s up.';
    const o = live?.off_air;
    const between = (live?.queue || []).length > 0;
    const ls = o?.last_stream;
    const day = (d) => new Date(d + 'T12:00:00Z').toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short' });
    const all = o?.all_time?.[1] ? o.all_time[0] / o.all_time[1] : null;
    // the bars compare like for like on Augur's calls; every bet that day (the pill at the top) when that's different
    const allBets =
      o?.last_profit != null && o.last_profit !== o.last_bets?.[0]
        ? `<div class="small">All your bets that day: <b class="${o.last_profit >= 0 ? 'ok' : 'bad'}">${signed(o.last_profit)}</b>${o.last_bets ? ', with fights Augur didn’t call' : ''}</div>`
        : '';
    const stream = ls
      ? `<div class="panel col"><div class="ph"><h3>${between ? 'Today' : 'Last stream'}</h3><span>${esc(day(ls[0]))}</span></div>
          <div class="yrow">${ring(ls[1] / ls[2], { size: 84, sub: 'right' })}
            <div class="ycol"><div class="qn big"><b style="font-size:${Math.min(46, 330 / (fmt(ls[1]).length + 0.6 * (fmt(ls[2]).length + 1))).toFixed(1)}px">${fmt(ls[1])}<i>/${fmt(ls[2])}</i></b></div><span class="small">best run ${fmt(ls[3])}${o.all_time[1] ? ` · all time ${fmt(o.all_time[0])}/${fmt(o.all_time[1])}` : ''}</span></div></div>
          ${o.last_bets ? `<div class="lsb">${signedBar('You, on its calls', o.last_bets[0], Math.max(Math.abs(o.last_bets[0]), Math.abs(o.last_bets[1]), 1))}${signedBar('Following Augur', o.last_bets[1], Math.max(Math.abs(o.last_bets[0]), Math.abs(o.last_bets[1]), 1))}</div>` : ''}${allBets}</div>`
      : `<div class="panel col"><div class="ph"><h3>Last stream</h3></div>${empty('chart', 'No streams yet', 'Augur keeps score from the first call.')}</div>`;
    const recent = `<div class="panel col list lcalls"><div class="ph"><h3>Latest calls</h3>${o?.recent?.length ? `<span>${o.recent.filter((r) => r[2]).length} of ${o.recent.length} right</span>` : ''}</div>${
      o?.recent?.length
        ? `<div class="fillin">${o.recent.map(([pick, other, right, prob]) => `<div class="row"><span><span class="res ${right ? 'o' : 'x'}">${right ? '✓' : '✕'}</span> <b>${esc(pick)}</b> <span class="muted">over</span> ${esc(other)}</span><span class="small"><span class="cond lp">${prob ? pct(prob) : ''}</span> <span class="${right ? 'ok' : 'bad'}">${right ? 'Right' : 'Missed'}</span></span></div>`).join('')}</div>`
        : empty('swords', 'No calls yet', 'The first fight Augur calls shows here.')
    }</div>`;
    const known = o
      ? `<div class="known"><span class="label">What Augur knows</span><div>${[
          [o.store[0], 'duels', 'swords'],
          [o.store[1], 'fight tapes', 'chart'],
          [o.store[2], 'species', 'egg'],
          [o.store[3], 'your bets', 'star'],
        ]
          .map(([n, l, k]) => `<div title="from palduels.com">${icon(k, 18)}<b>${fmt(n)}</b><small>${l}</small></div>`)
          .join('')}</div></div>`
      : '';
    const hero = `<div class="panel offair"><div><b>${live?.error ? feedProblem(live.error)[0] : between ? 'Between duels' : 'Off air'}</b><span>${live?.error ? feedProblem(live.error)[1] : last}</span>
      <small>Every call stands on stats, types, moves and this history, never on chat.</small></div>${known}</div>`;
    const days = o?.days?.length
      ? `<div class="panel col lstreams"><div class="ph"><h3>Recent streams</h3><span>calls right, one bar per stream${all != null ? ` · dashed: all time ${pct(all)}` : ''}</span></div>${columns(
          o.days.map(([d, r, n]) => ({ v: r / n, label: d.slice(5).replace('-', '/'), top: `${short(r)}/${short(n)}`, title: `${d}: ${fmt(r)}/${fmt(n)} right`, tone: r / n >= 0.5 ? '' : 'bad' })),
          all,
        )}</div>`
      : `<div class="panel col lstreams"><div class="ph"><h3>Recent streams</h3></div>${empty('chart', 'No streams yet', 'One bar per stream, once Augur has called some fights.')}</div>`;
    main.innerHTML = header('Live · PalDuels', status) + wrap(hero + `<div class="loff grow">${stream}${upNext(live, false)}${recent}${days}</div>`);
    done();
    return;
  }
  const { voices, voice } = pickVoice(state.voice, state.settings);
  state.voice = voice;
  const command = betCommand(p, live.stake);
  const d = live.detail;
  const chat =
    state.settings?.chat_lines === false
      ? ''
      : `<div class="panel lchat"><div class="ph"><h3>Chat line</h3><div class="vo" id="vb" aria-label="Voices">${voices.map((v) => `<button class="${v === voice ? 'on' : ''}" data-v="${esc(v)}">${esc(SHORT[v] || v)}</button>`).join('')}</div></div>
        <div class="lq"><div class="q" id="vq">${esc(voiceLine(p, voice, state.settings?.include_chance !== false))}</div><button class="btn sm" id="cp">Copy</button></div></div>`;
  main.innerHTML =
    header(`Live · ${esc(p.title || 'PalDuels')}`, status) +
    wrap(d
      ? headline(d, { ...bet(p, live.stake, command, auto), chance: p.prob, bars: auto?.bars, stream: streamChip(viewReads(state.auto?.stream)) }).replace('class="stage cstage', 'class="stage cstage lhead') +
        `<div class="cgrid lgrid grow">
          <div class="stackc">${live.fight ? fightPanel(live, p) : hpRace(p)}${headToHead(p)}</div>
          <div class="stackc">${waterfall(d, '')}${chat}</div>
          <div class="stackc">${tape(d)}</div>
        </div>`
      : `<div class="panel col grow">${empty('eye', 'Working out the call', 'The breakdown shows as soon as Augur has made it.')}</div>`);
  done();
  wireWorm(main);
  // a panel with more below fades out at its foot, until it's scrolled to the end
  main.querySelectorAll('.lgrid .fillin').forEach((el) => {
    const more = () => el.classList.toggle('more', el.scrollTop + el.clientHeight < el.scrollHeight - 2);
    el.addEventListener('scroll', more, { passive: true });
    more();
  });
  main.querySelectorAll('#vb button').forEach((b) => {
    b.onclick = () => {
      state.voice = b.dataset.v;
      render(app);
    };
  });
  document.getElementById('cp')?.addEventListener('click', (e) => copyText(document.getElementById('vq').textContent, e.target));
  document.getElementById('cmd')?.addEventListener('click', (e) => copyText(command, e.target));
}
