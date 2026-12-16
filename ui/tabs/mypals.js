// You › Pals: your own pal box, what one reroll would do for each pal against the pals it meets, and the reroll
// itself. A roll spends credits, so it takes two clicks, and the price it's sent with is the one you saw; after it,
// the old and new rolls sit side by side with Augur's pick, and you choose with the site's own buttons.
import { invoke } from '../lib/bridge.js';
import { esc, fmt, pct } from '../lib/format.js';
import { boxCard, boxCols, boxGrid, ivRow, STATS, ivTone } from '../lib/box.js';
import { art, orb, passivePills } from '../lib/pal.js';
import { empty } from '../lib/viz.js';

const TAG = { Reroll: 'rr', Maybe: 'maybe', Keep: 'keep', Replace: 'no' };
const ORDER = { Reroll: 0, Maybe: 1, Keep: 2, Replace: 3 };
// how often to ask again while the site is still working on a roll, as its own page does
const POLL = { busy: 1500, sync: 2500, wait: 10000 };

const gain = (a) => (a ? a.after - a.now : 0);
// win-chance points per 1,000 credits: what the order and the tags go by
const worth = (p) => (p.advice ? (gain(p.advice) * 100) / ((p.price || 1000) / 1000) : -1);
const byWorth = (a, b) => (ORDER[a.advice?.tag] ?? 4) - (ORDER[b.advice?.tag] ?? 4) || worth(b) - worth(a);
const pts = (x) => `${(x * 100).toFixed(1)}%`;

let view = null; // the box as last shown
let sheet = null; // the selected pal's reroll panel
// the order the cards had when the page opened: opening a pal reads its panel fresh (a new price, new advice) and the
// prices arrive one by one, and re-sorting on each moved cards under the pointer. A pal not seen before goes last.
let order = [];
// a new roll just kept, until the site's box shows it ({ id, ivs: [HP, ATK, DEF], at }): the site can take a while
// to catch up (or show the old roll once more), so the card shows the kept IVs meanwhile
let pending = null;
let recheck = null;
const IVS = ['HP', 'ATK', 'DEF'];
// how long the kept IVs stand in before Augur says the site never showed them, and how often it looks meanwhile
const PENDING_FOR = 5 * 60_000;
const RECHECK_EVERY = 20_000;
const palKey = (p) => p.id ?? p.pal;

// One pal, one answer: the selected pal's panel is read fresh (its price, the rolls the site has just shown), so its
// tag and price go into the box too, and the card on the left says what the panel on the right says
function fold() {
  if (!view || !sheet) return;
  view = { ...view, pals: view.pals.map((p) => (p.id === sheet.id ? { ...p, price: sheet.pal.price, advice: sheet.pal.advice } : p)) };
}
let selected = null;
let confirming = false;
let poll = null;

// the box in the order it opened in
function ordered(pals) {
  const at = new Map(order.map((k, i) => [k, i]));
  const known = pals.filter((p) => at.has(palKey(p))).sort((a, b) => at.get(palKey(a)) - at.get(palKey(b)));
  const fresh = pals.filter((p) => !at.has(palKey(p))).sort(byWorth);
  order = [...known, ...fresh].map(palKey);
  return [...known, ...fresh];
}

// which of a panel's rolls is the one you have, and which the new one
function rollSides(panel) {
  const old = panel.rolls.findIndex(([l]) => /now|old|current|before/i.test(l));
  const o = old >= 0 ? old : 0;
  return { o, n: o === panel.rolls.length - 1 ? 0 : panel.rolls.length - 1 };
}

// a box read from the site, with a kept roll the site doesn't show yet laid over it
function setView(app, v) {
  view = v;
  if (!pending || !view) return;
  const p = view.pals.find((x) => x.id === pending.id);
  if (!p) return (pending = null);
  const same = IVS.every((k, i) => !Number.isFinite(pending.ivs[i]) || Math.abs((p.stats?.[k]?.[1] ?? NaN) - pending.ivs[i]) < 0.5);
  if (same) return (pending = null), clearTimeout(recheck);
  if (Date.now() - pending.at > PENDING_FOR) {
    app.flash(`PalDuels still shows ${p.pal}'s old IVs: the new roll may not have been kept. Open it to check.`);
    return (pending = null);
  }
  const stats = Object.fromEntries(Object.entries(p.stats || {}).map(([k, s]) => {
    const i = IVS.indexOf(k);
    return [k, i >= 0 && Number.isFinite(pending.ivs[i]) ? [s[0], pending.ivs[i]] : s];
  }));
  view = { ...view, pals: view.pals.map((x) => (x.id === pending.id ? { ...x, stats, pending: true } : x)) };
}

// while a kept roll waits for the site, read the box again now and then until it shows it (or it's given up on)
function recheckSoon(app) {
  clearTimeout(recheck);
  if (!pending) return;
  recheck = setTimeout(async () => {
    if (!pending || app.state.tab !== 'you' || app.state.youView !== 'pals') return;
    const v = await invoke('own_box', { prices: false, refresh: true }).catch(() => null);
    if (v) setView(app, v), fold(), draw(app);
    recheckSoon(app);
  }, RECHECK_EVERY);
}

// a card's foot, on one line: its win chance now → after a reroll, then the tag with the price
function cardFoot(p) {
  const a = p.advice;
  if (!a) return `<div class="bxa"><small class="muted">Too few duels known for its species</small></div>`;
  const price = p.price != null ? ` · ${fmt(p.price)}` : p.id ? ' · …' : '';
  return `<div class="bxa" title="Win chance against the pals it meets: ${pts(a.now)} now, ${pts(a.after)} on average after one reroll${p.price != null ? `, for ${fmt(p.price)} credits` : ''}">
    <div class="bxw"><b>${Math.round(a.now * 100)}%</b><span aria-hidden="true">→</span><b class="${gain(a) >= 0.01 ? 'ok' : ''}">${Math.round(a.after * 100)}%</b></div>
    <span class="tag ${TAG[a.tag]}">${esc(a.tag)}${price}</span></div>`;
}

function card(p) {
  const on = p.id && p.id === selected;
  return boxCard(p, {
    extra: (p.pending ? '<div class="bxpend"><span class="spin" aria-hidden="true"></span>New IVs kept · PalDuels is catching up</div>' : '') + cardFoot(p),
    cls: `own ${on ? 'on' : ''}`,
    passives: false,
    attrs: p.id ? `data-pal="${esc(p.id)}" tabindex="0" role="button" aria-pressed="${on}"` : '',
    title: p.id ? `Reroll ${p.pal}` : '',
  });
}

// the right-hand panel with nothing selected: what's worth doing, and how the advice works
function overview(v) {
  const worthIt = v.pals.filter((p) => p.advice?.tag === 'Reroll').sort(byWorth);
  const cost = worthIt.reduce((n, p) => n + (p.price || 0), 0);
  return `<div class="panel col mrr"><div class="ph"><h3>Rerolls</h3><span>pick a pal</span></div>
    <div class="mrr-sum">
      <div><span class="label">Your balance</span><b>${v.balance != null ? fmt(v.balance) : '—'}</b><small>credits</small></div>
      <div><span class="label">Worth it</span><b>${fmt(worthIt.length)}</b><small>${worthIt.length ? `${fmt(cost)} credits to reroll each once` : 'no rerolls right now'}</small></div>
    </div>
    ${worthIt.length ? `<div class="mrr-best"><div class="mrr-bh"><span class="label">Best value first</span><small>win chance · price</small></div>${worthIt.slice(0, 6).map((p) => `<button class="mrr-row" data-pal="${esc(p.id)}">${orb(p.pal, p.slug, 'h av', 26)}<span>${esc(p.pal)}</span><b class="ok">+${(gain(p.advice) * 100).toFixed(1)}%</b><small>${p.price != null ? `${fmt(p.price)} cr` : '…'}</small></button>`).join('')}</div>` : ''}
    <div class="mrr-how small">
      <p>Duels are matched by power, so a pal meets the same pals whatever its rolls: Augur takes the ones its species has met, and works out its win chance against them with its rolls now and with every possible new roll.</p>
      <p>A reroll keeps the better of the new three and the old, so it can only help. <b>Reroll</b> means it buys at least 2 points of win chance per 1,000 credits; <b>Maybe</b> at least 0.75. The price doubles each time.</p>
    </div></div>`;
}

// a set of rolls as three big dice; a stat Augur couldn't read (null) shows as "—", not a 0
const dice = (ivs) =>
  `<div class="mrr-dice">${STATS.map((k, i) => (ivs[i] == null ? `<div style="--c:var(--t3);--v:0%" title="Augur couldn't read this one"><span>${k}</span><b>—</b><i></i></div>` : `<div style="--c:${ivTone(ivs[i])};--v:${ivs[i]}%"><span>${k}</span><b>${fmt(ivs[i])}</b><i></i></div>`)).join('')}</div>`;

// How new rolls' win chances spread (every possible roll, the share of them at each win chance), with a line at
// each mark ({at, label, cls}): the bars right of "now" are rolls that would help, the rest you'd keep yours over.
function spreadChart(a, marks, foot = '') {
  if (!a?.spread?.length) return '';
  const top = Math.max(...a.spread, 1e-9);
  const span = a.high - a.low || 1;
  const x = (w) => Math.max(0, Math.min(100, ((w - a.low) / span) * 100));
  const bars = a.spread
    .map((s, i) => {
      const mid = a.low + ((i + 0.5) / a.spread.length) * span;
      return `<i class="${mid > a.now ? 'up' : ''}" style="height:${Math.max(2, (100 * s) / top).toFixed(1)}%" title="${pct(s)} of rolls give ${pts(mid)}"></i>`;
    })
    .join('');
  const lines = marks
    .map((m) => `<s class="${m.cls || ''} ${x(m.at) > 62 ? 'flip' : ''}" style="left:${x(m.at).toFixed(1)}%"><em>${esc(m.label)} ${pts(m.at)}</em></s>`)
    .join('');
  return `<div class="mrr-chart"><div class="mrr-ch"><span class="label">New rolls</span><small>${pct(a.better)} beat ${marks.length > 1 ? 'the old' : 'these'}</small></div>
    <div class="mrr-bars">${bars}${lines}</div>
    <div class="mrr-axis"><span>${pts(a.low)}</span><span>win chance</span><span>${pts(a.high)}</span></div>${foot ? `<small class="mrr-foot">${foot}</small>` : ''}</div>`;
}

// the selected pal: its rolls, what a reroll would do, and the panel's forms as buttons
function rerollPanel(s) {
  const p = s.pal;
  const a = p.advice;
  const panel = s.panel;
  // busy (rolling, saving a choice) or waiting: the site's own status, a spinner, no buttons; syncing (a choice
  // saved, the card catching up) shows as done
  const working = panel.busy || panel.wait;
  const head = `<div class="ph"><h3>Reroll</h3><button class="btn ghost sm" id="mrr-x">Back</button></div>
    <div class="mrr-pal"><div><b>${esc(p.pal)}</b><small>${p.tier ? `<span class="tierb tier-${esc(p.tier.toLowerCase())}">${esc(p.tier)}</span>` : ''}power ${p.power != null ? fmt(p.power) : '—'}${a ? `<span class="tag ${TAG[a.tag]}">${esc(a.tag)}</span>` : ''}${p.rerolls ? ` · rerolled ×${fmt(p.rerolls)}` : ''}</small>${p.passives?.length ? `<div class="pills">${passivePills(p.passives)}</div>` : ''}</div></div>`;
  let body;
  if (working && panel.rolls.length < 2) {
    body = `${panel.rolls[0] ? dice(panel.rolls[0][1]) : ''}<div class="mrr-wait"><span class="spin" aria-hidden="true"></span><b>${esc(panel.state || 'The site is working on it…')}</b><small>${esc(panel.note || '')}</small></div>`;
  } else if (panel.rolls.length >= 2) {
    // after a roll: the two side by side, Augur's pick marked, and the site's choices
    const keep = s.recommend === 'keep';
    const { o, n } = rollSides(panel);
    const side = (i, pick) =>
      `<div class="mrr-roll ${pick ? 'pick' : ''}"><span class="label">${esc(panel.rolls[i][0] || (i === o ? 'Your IVs now' : 'The new roll'))}</span>${dice(panel.rolls[i][1])}
        <div class="mrr-win"><b>${s.wins[i] != null ? pts(s.wins[i]) : '—'}</b><small>win chance</small></div>${pick ? '<span class="tag keep">Augur’s pick</span>' : ''}</div>`;
    const marks = [{ at: s.wins[o] ?? a?.now, label: 'old' }];
    if (s.wins[n] != null) marks.push({ at: s.wins[n], label: 'new', cls: 'new' });
    body = `<div class="mrr-vs">${side(o, s.recommend && !keep)}${side(n, s.recommend && keep)}</div>
      ${panel.verdict ? `<div class="mrr-verdict ${keep ? 'ok' : ''}">${esc(panel.verdict)}</div>` : ''}
      ${a && marks[0].at != null ? spreadChart(a, marks) : ''}
      <div class="mrr-acts">${panel.forms.map((f, i) => `<button class="btn ${(f.fields.find(([k]) => k === 'op')?.[1] === s.recommend) ? '' : 'ghost'}" data-form="${i}">${esc(f.label || 'Choose')}</button>`).join('')}</div>
      <p class="small mrr-note ${/minute/i.test(panel.note) ? 'gold' : ''}">${esc(panel.note || 'Credits are spent either way.')}</p>`;
  } else {
    const roll = panel.forms.findIndex((f) => f.fields.some(([k, v]) => k === 'op' && v === 'roll'));
    // the price is the roll form's own limit: what's sent, and the most the site may charge
    const max = roll >= 0 ? panel.forms[roll].fields.find(([k]) => k === 'max')?.[1] : null;
    const price = max != null ? Number(String(max).replace(/,/g, '')) : null;
    body = `${panel.rolls[0] ? dice(panel.rolls[0][1]) : ''}
      ${a ? `<div class="mrr-odds"><div><b>${pts(a.now)}</b><small>win chance now</small></div><span aria-hidden="true">→</span><div><b class="${gain(a) >= 0.01 ? 'ok' : ''}">${pts(a.after)}</b><small>on average after one reroll</small></div></div>
        ${spreadChart(a, [{ at: a.now, label: 'now' }], `Against the pals it meets: ${a.own_duels ? `its species' last ${fmt(a.duels)} duels` : 'species of its power'}.`)}` : '<p class="small">Augur doesn’t know enough duels for this species to say what a reroll would do.</p>'}
      ${roll >= 0 && price != null
        ? `<div class="mrr-acts">${confirming
            ? `<button class="btn big" data-form="${roll}" data-price="${price}">Spend ${fmt(price)} credits</button><button class="btn ghost no" id="mrr-no">Cancel</button>`
            : `<button class="btn big" id="mrr-roll">Roll for ${fmt(price)} credits</button>`}</div>
          <p class="small mrr-note">${esc(panel.note || '')}${panel.note ? ` Next: ${fmt(price * 2)}.` : ''}</p>`
        : `<p class="small">${esc(panel.said || 'No roll offered right now.')}</p>`}`;
  }
  // what the site last said: its flash, or its status once a step is done ("Kept! …")
  const said = panel.said || (!working && panel.rolls.length < 2 ? panel.state : '');
  return `<div class="panel col mrr sel">${art(p.pal, p.slug)}${head}${said ? `<div class="mrr-said">${esc(said)}</div>` : ''}<div class="mrr-body">${body}</div></div>`;
}

function draw(app) {
  const v = view;
  const pals = ordered(v.pals);
  const left = `<div class="panel col"><div class="ph"><h3>Your pals</h3><span>win chance now → after a reroll · best value first when opened${v.priced ? '' : ' · reading prices…'}</span></div>
    ${v.error ? `<div class="small bad">Couldn't read your box: ${esc(v.error)}</div>` : ''}
    ${pals.length ? boxGrid(pals.map(card), Math.min(3, boxCols(pals.length)), 'own') : empty('box', 'No pals in your box', 'Hatch one on the stream and it shows here.')}</div>`;
  const right = sheet && sheet.id === selected ? rerollPanel(sheet) : overview(v);
  app.main.querySelector('.mpg').innerHTML = left + right;
  wire(app);
}

async function open(app, id) {
  selected = id;
  confirming = false;
  sheet = null;
  draw(app);
  const right = app.main.querySelector('.mrr');
  if (right) right.innerHTML = `<div class="ph"><h3>Reroll</h3></div>${empty('egg', 'Reading its reroll panel…')}`;
  try {
    sheet = await invoke('reroll_open', { id });
    fold();
  } catch (e) {
    app.flash(e);
    selected = null;
  }
  if (app.state.tab === 'you' && app.state.youView === 'pals') draw(app), keepPolling(app);
}

// while the site is still working on a roll, read the panel again as often as its own page would
function keepPolling(app) {
  clearTimeout(poll);
  const p = sheet?.panel;
  const wait = p && (p.busy ? POLL.busy : p.sync ? POLL.sync : p.wait ? POLL.wait : 0);
  if (!wait) return;
  const id = sheet.id;
  poll = setTimeout(async () => {
    if (app.state.tab !== 'you' || app.state.youView !== 'pals' || selected !== id) return;
    try {
      const was = sheet.panel;
      sheet = await invoke('reroll_open', { id });
      const now = sheet.panel;
      // a step just finished (a choice saved, the card caught up): read the box again, so the pal's rolls, advice and
      // next price are the new ones
      const settled = (((was.busy || was.wait) && !(now.busy || now.wait)) || (was.sync && !now.sync)) && now.rolls.length < 2;
      if (settled) {
        setView(app, await invoke('own_box', { prices: false, refresh: true }));
        sheet = await invoke('reroll_open', { id });
      }
      fold();
      draw(app);
      keepPolling(app);
    } catch (e) {
      app.flash(e);
    }
  }, wait);
}

async function send(app, form, price) {
  const id = sheet.id;
  const panel = sheet.panel;
  const op = panel.forms[form]?.fields.find(([k]) => k === 'op')?.[1];
  // keeping the new roll: its IVs are known now, whatever the site's box says for the next while
  if (op === 'keep' && panel.rolls.length >= 2) pending = { id, ivs: panel.rolls[rollSides(panel).n][1].map((x) => (x == null ? NaN : x)), at: Date.now() };
  else if (pending?.id === id) pending = null;
  app.main.querySelectorAll('.mrr button').forEach((b) => (b.disabled = true));
  try {
    sheet = await invoke('reroll_send', { id, form, price: price ?? null });
  } catch (e) {
    if (pending?.id === id) pending = null;
    app.flash(e);
    try {
      sheet = await invoke('reroll_open', { id });
    } catch {
      /* the flash already says what went wrong */
    }
  }
  confirming = false;
  // anything sent may have changed the box (a roll spends credits and doubles the price, even one that went wrong
  // partway), so read it again from the site, not the copy cached before the roll: the cards then show what it has now
  setView(app, (await invoke('own_box', { prices: false, refresh: true }).catch(() => null)) || view);
  fold();
  draw(app);
  keepPolling(app);
  recheckSoon(app);
}

function wire(app) {
  const m = app.main;
  m.querySelectorAll('[data-pal]').forEach((el) => {
    el.onclick = () => open(app, el.dataset.pal);
    el.onkeydown = (e) => (e.key === 'Enter' || e.key === ' ') && (e.preventDefault(), open(app, el.dataset.pal));
  });
  const on = (sel, f) => m.querySelector(sel)?.addEventListener('click', f);
  on('#mrr-x', () => ((selected = null), (sheet = null), (confirming = false), clearTimeout(poll), draw(app)));
  on('#mrr-roll', () => ((confirming = true), draw(app)));
  on('#mrr-no', () => ((confirming = false), draw(app)));
  m.querySelectorAll('.mrr [data-form]').forEach((b) => (b.onclick = () => send(app, +b.dataset.form, b.dataset.price ? +b.dataset.price : null)));
}

// You › Pals inside the You tab's frame (`top` is its header, `wireTop` wires it as soon as it's there)
export async function render(app, top, wireTop = () => {}) {
  const { main } = app;
  main.innerHTML = top + `<div class="mpg grow"><div class="panel col grow">${empty('box', 'Reading your box…')}</div></div>`;
  wireTop();
  try {
    setView(app, await invoke('own_box', { prices: false }));
  } catch (e) {
    main.querySelector('.mpg').innerHTML = `<div class="panel col">${empty('box', 'Couldn’t read your box', esc(e))}</div>`;
    return;
  }
  if (app.state.tab !== 'you' || app.state.youView !== 'pals') return;
  if (!view.signed_in) {
    main.querySelector('.mpg').innerHTML = `<div class="panel col">${empty('box', 'Sign in to see your pals', 'Settings › Account. Augur reads your box, and rerolls only when you click Roll and confirm.')}</div>`;
    return;
  }
  // opening the page sorts the box afresh; from then on the cards stay put
  order = [...view.pals].sort(byWorth).map(palKey);
  draw(app);
  recheckSoon(app);
  if (!view.priced) {
    // each pal's real price, read one at a time; the advice then goes by it
    const priced = await invoke('own_box', { prices: true }).catch(() => null);
    if (priced && app.state.tab === 'you' && app.state.youView === 'pals') {
      setView(app, priced);
      // the real prices change the order: sort once more, unless a pal's open (its card would move under the pointer)
      if (!selected) order = [...view.pals].sort(byWorth).map(palKey);
      fold();
      draw(app);
    }
  }
}
