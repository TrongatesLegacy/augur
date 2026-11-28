// The stream frames behind a read: the "stream ✓" chip a call's breakdown and Live show, and the frame it kept,
// beside the chip while it's hovered and full size on a click. Live redraws every few seconds, so a frame stays up
// across a redraw while the pointer is still on its chip.
import { invoke } from './bridge.js';
import { esc } from './format.js';

// A call's stream reads, in a word: ✓ read (and the site agreed at the bell), ✕ the site differed, or couldn't read
// it. A fight with nothing hidden shows the reader's check on it instead: ✓ both sides read as the site showed them,
// ✕ a misread, or – no panel to check. Nothing when the reader had no part in the call
export function streamChip(reads) {
  const rs = reads || [];
  const first = rs.find((r) => r.outcome === 'read' || r.outcome === 'missed');
  if (!first) return streamCheck(rs);
  const bell = rs.find((r) => r.outcome === 'agreed' || r.outcome === 'differed');
  const read = first.outcome === 'read';
  const said = read
    ? `Read the ${first.side} side off the stream: ${first.stats}${behind(first)}`
    : `Couldn't read the ${first.side} side off the stream: ${first.detail}${behind(first)}`;
  const atBell = !bell ? '' : bell.outcome === 'agreed' ? '. The site agreed at the bell' : `. At the bell ${bell.detail}`;
  const ok = read && bell?.outcome !== 'differed';
  return chip(ok ? 'ok' : 'bad', ok ? '✓' : '✕', said + atBell, first.shot);
}

// Live's stream view as the read it stands for, for `streamChip`: none until the reader has read or checked this fight
export function viewReads(v) {
  if (!v || !['read', 'checked', 'misread'].includes(v.status)) return [];
  const stats = v.status === 'read' ? (v.stats || []).join('/') : '';
  const detail = v.status === 'misread' ? v.message.replace(/^The reader misread this fight: /, '') : '';
  return [{ outcome: v.status, side: v.side || 'both', stats, detail, latency: v.latency, height: v.height, shot: v.shot }];
}

// Wires every chip with a frame under `root` (see `shotAttrs`). Call after each render: a frame that was up stays up
// if its chip is still under the pointer
export function wireShots(root) {
  const chips = [...root.querySelectorAll('[data-shot]')];
  chips.forEach((el) => {
    const show = () => open(el);
    el.onmouseenter = show;
    el.onfocus = show;
    el.onmouseleave = close;
    el.onblur = close;
    el.onclick = async (e) => {
      e.stopPropagation();
      close();
      const url = await load(el.dataset.shot);
      if (!url) return;
      const big = document.createElement('div');
      big.className = 'shotbig';
      big.innerHTML = `<img src="${url}" alt="The stream's frame">`;
      big.onclick = () => big.remove();
      document.body.appendChild(big);
    };
  });
  if (!up) return;
  // redrawn: the frame moves to the new chip under the pointer, or goes
  const under = pointer && document.elementFromPoint(pointer.x, pointer.y)?.closest('[data-shot]');
  const again = under && root.contains(under) && under.dataset.shot === up.name ? under : null;
  if (again) {
    up.chip = again;
    place();
  } else if (!up.chip.isConnected) close();
}

// the attributes that make an element a chip with a frame
export const shotAttrs = (shot, said) => `data-shot="${esc(shot)}" data-said="${esc(said)}" tabindex="0"`;

// --- the frame beside its chip ---

const how = (r) => [r.height ? `${r.height}p` : '', r.latency != null ? `${r.latency.toFixed(1)}s behind live` : ''].filter(Boolean).join(', ');
const behind = (r) => (how(r) ? ` (${how(r)})` : '');

function streamCheck(rs) {
  const c = rs.find((r) => ['checked', 'misread', 'unchecked'].includes(r.outcome));
  if (!c) return '';
  const [tone, mark, said] = {
    checked: ['ok', '✓', `Nothing was hidden, so the reader was checked: both sides read as the site showed them${c.stats ? `, ${c.stats}` : ''}`],
    misread: ['bad', '✕', `Nothing was hidden, so the reader was checked: ${c.detail}`],
    unchecked: ['', '–', `Nothing was hidden, and the reader couldn't be checked: ${c.detail}`],
  }[c.outcome];
  return chip(tone, mark, said + behind(c), c.shot);
}

// "stream ✓": with a frame kept, hovering shows it with `said` under it; without one, `said` is the tooltip
const chip = (tone, mark, said, shot) =>
  shot
    ? `<span class="ts sr ${tone} has" ${shotAttrs(shot, said)}>stream <b>${mark}</b></span>`
    : `<span class="ts sr ${tone}" title="${esc(said)}">stream <b>${mark}</b></span>`;

// each frame loaded once, on its first hover
const urls = new Map();
const load = (name) => {
  if (!urls.has(name)) urls.set(name, invoke('stream_shot', { name }).catch(() => null));
  return urls.get(name);
};

// the frame that's up: its name, the chip it's beside and its box; and where the pointer last was
let up = null;
let pointer = null;
addEventListener('mousemove', (e) => (pointer = { x: e.clientX, y: e.clientY }), { passive: true });

async function open(el) {
  close();
  const pop = document.createElement('div');
  pop.className = 'shotpop';
  pop.innerHTML = `<div class="sp"></div><p>${esc(el.dataset.said)}</p>`;
  document.body.appendChild(pop);
  const me = (up = { name: el.dataset.shot, chip: el, pop });
  place();
  const url = await load(me.name);
  if (up !== me) return;
  pop.querySelector('.sp').innerHTML = url ? `<img src="${url}" alt="The stream's frame">` : '<span>The frame couldn’t be loaded</span>';
  // the words under it may have changed with a redraw
  pop.querySelector('p').textContent = up.chip.dataset.said;
  place();
}

function close() {
  up?.pop.remove();
  up = null;
}

// below the chip, or above when there's no room, inside the window. In Live's auto bet column it goes to the
// column's left instead: the stream's player and the chat under the chip are webviews drawn over the page
function place() {
  if (!up) return;
  const { chip: el, pop } = up;
  const r = el.getBoundingClientRect();
  const col = el.closest('.kcol')?.getBoundingClientRect();
  const w = Math.min(480, (col ? col.left : innerWidth) - 24);
  pop.style.width = `${w}px`;
  const h = pop.offsetHeight;
  if (col) {
    pop.style.left = `${col.left - 12 - w}px`;
    pop.style.top = `${Math.max(12, Math.min(r.top + r.height / 2 - h / 2, innerHeight - h - 12))}px`;
    return;
  }
  pop.style.left = `${Math.max(12, Math.min(r.left + r.width / 2 - w / 2, innerWidth - w - 12))}px`;
  pop.style.top = `${r.bottom + 8 + h <= innerHeight - 12 ? r.bottom + 8 : Math.max(12, r.top - 8 - h)}px`;
}
