// Diffs in the Git menu: reading a unified diff, showing it unified (one column) or split (old | new), and making
// the patch for the hunks and lines someone picked, to stage, unstage or discard just those.
import { escapeHtml as esc } from '../ui.js';

// { header: [...lines before the first hunk], hunks: [{ head, oldStart, newStart, lines: [{ t, s, o, n }] }] }
// t: ' ' context, '-' removed, '+' added, '\\' "no newline at end of file"; o / n: old / new line numbers
export function parseDiff(text) {
  const header = [];
  const hunks = [];
  let hunk = null;
  let o = 0;
  let n = 0;
  for (const line of text.split('\n')) {
    const m = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/.exec(line);
    if (m) {
      hunk = { head: line, oldStart: Number(m[1]), newStart: Number(m[2]), context: m[3].trim(), lines: [] };
      hunks.push(hunk);
      o = Number(m[1]);
      n = Number(m[2]);
      continue;
    }
    if (!hunk) {
      if (line || header.length) header.push(line);
      continue;
    }
    const t = line[0];
    if (t === ' ') hunk.lines.push({ t: ' ', s: line.slice(1), o: o++, n: n++ });
    else if (t === '-') hunk.lines.push({ t, s: line.slice(1), o: o++, n: null });
    else if (t === '+') hunk.lines.push({ t, s: line.slice(1), o: null, n: n++ });
    else if (t === '\\') hunk.lines.push({ t, s: line.slice(1).trim(), o: null, n: null });
  }
  while (header.length && header[header.length - 1] === '') header.pop();
  const head = header.join('\n');
  return {
    header,
    hunks,
    isNew: /^new file mode/m.test(head),
    isDeleted: /^deleted file mode/m.test(head),
    isRename: /^rename from/m.test(head),
    binary: /^Binary files .* differ$/m.test(head),
  };
}

// Can single hunks / lines of this file be staged? Only a plain change of an existing file.
export const partial = (d) => d.hunks.length > 0 && !d.isNew && !d.isDeleted && !d.isRename && !d.binary;

// A patch with only the chosen lines. selected: Map(hunk index -> Set(line index)).
// reverse: the patch will be applied with -R (unstage, discard), which flips what an unchosen line becomes.
export function buildPatch(d, selected, reverse) {
  const out = d.header.filter((l) => /^(diff --git|--- |\+\+\+ |old mode|new mode)/.test(l));
  let any = false;
  d.hunks.forEach((h, hi) => {
    const pick = selected.get(hi);
    if (!pick || !pick.size) return;
    const body = [];
    let oldCount = 0;
    let newCount = 0;
    let kept = false; // whether the line before a "\ No newline" was kept
    h.lines.forEach((l, li) => {
      if (l.t === '\\') {
        if (kept) body.push(`\\ ${l.s}`);
        return;
      }
      kept = true;
      if (l.t === ' ') {
        body.push(` ${l.s}`);
        oldCount++;
        newCount++;
      } else if (pick.has(li)) {
        body.push(`${l.t}${l.s}`);
        if (l.t === '-') oldCount++;
        else newCount++;
        any = true;
      } else if ((l.t === '-' && !reverse) || (l.t === '+' && reverse)) {
        body.push(` ${l.s}`); // not chosen, but it stays: context
        oldCount++;
        newCount++;
      } else kept = false; // not chosen and not there: left out
    });
    out.push(`@@ -${h.oldStart},${oldCount} +${h.newStart},${newCount} @@`, ...body);
  });
  return any ? `${out.join('\n')}\n` : '';
}

// Every changed line of one hunk, as a selection.
export function hunkSelection(d, hi) {
  const set = new Set();
  d.hunks[hi].lines.forEach((l, li) => {
    if (l.t === '-' || l.t === '+') set.add(li);
  });
  return new Map([[hi, set]]);
}

const num = (v) => (v == null ? '' : v);
const SIGN = { ' ': ' ', '-': '−', '+': '+' };

// One column. actions: buttons in each hunk's header (html). selected: Map(hunk -> Set(line)) to highlight.
export function unifiedHtml(d, { actions = () => '', selected = new Map(), selectable = false } = {}) {
  if (d.binary) return '<div class="gk-diff-note">Binary file: no text to compare.</div>';
  if (!d.hunks.length) return '<div class="gk-diff-note">No changes in the content (only the mode, or an empty file).</div>';
  return d.hunks
    .map((h, hi) => {
      const sel = selected.get(hi);
      const rows = h.lines
        .map((l, li) => {
          if (l.t === '\\') return `<div class="gk-dl note"><span class="gk-ln"></span><span class="gk-ln"></span><span class="gk-sg"></span><span class="gk-tx">${esc(l.s)}</span></div>`;
          const kind = l.t === '-' ? 'del' : l.t === '+' ? 'add' : 'ctx';
          const pickable = selectable && l.t !== ' ';
          return `<div class="gk-dl ${kind}${sel?.has(li) ? ' sel' : ''}${pickable ? ' pick' : ''}" data-h="${hi}" data-l="${li}"><span class="gk-ln">${num(l.o)}</span><span class="gk-ln">${num(l.n)}</span><span class="gk-sg">${SIGN[l.t]}</span><span class="gk-tx">${esc(l.s) || ' '}</span></div>`;
        })
        .join('');
      return `<section class="gk-hunk" data-h="${hi}"><header class="gk-hunk-head"><code>${esc(h.head.replace(/^(@@[^@]*@@).*$/, '$1'))}</code><span class="gk-hunk-ctx">${esc(h.context)}</span><span class="spacer"></span>${actions(hi)}</header>${rows}</section>`;
    })
    .join('');
}

// Two columns: removed lines on the left, added ones on the right, side by side.
export function splitHtml(d, { actions = () => '' } = {}) {
  if (d.binary || !d.hunks.length) return unifiedHtml(d);
  return d.hunks
    .map((h, hi) => {
      const pairs = [];
      let dels = [];
      let adds = [];
      const flush = () => {
        const n = Math.max(dels.length, adds.length);
        for (let i = 0; i < n; i++) pairs.push([dels[i] ?? null, adds[i] ?? null]);
        dels = [];
        adds = [];
      };
      for (const l of h.lines) {
        if (l.t === '-') dels.push(l);
        else if (l.t === '+') adds.push(l);
        else if (l.t === ' ') {
          flush();
          pairs.push([l, l]);
        }
      }
      flush();
      const cell = (l, side) => {
        if (!l) return `<span class="gk-ln"></span><span class="gk-tx empty"></span>`;
        const kind = l.t === ' ' ? 'ctx' : l.t === '-' ? 'del' : 'add';
        return `<span class="gk-ln ${kind}">${num(side === 'old' ? l.o : l.n)}</span><span class="gk-tx ${kind}">${esc(l.s) || ' '}</span>`;
      };
      const rows = pairs.map(([a, b]) => `<div class="gk-sl">${cell(a, 'old')}${cell(b, 'new')}</div>`).join('');
      return `<section class="gk-hunk split" data-h="${hi}"><header class="gk-hunk-head"><code>${esc(h.head.replace(/^(@@[^@]*@@).*$/, '$1'))}</code><span class="gk-hunk-ctx">${esc(h.context)}</span><span class="spacer"></span>${actions(hi)}</header>${rows}</section>`;
    })
    .join('');
}

// ---------- conflicts ----------

// The working file with conflict markers, as [{ text }] and [{ ours, base, theirs, oursLabel, theirsLabel }].
export function parseConflicts(text) {
  const parts = [];
  const lines = text.split('\n');
  let plain = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (line.startsWith('<<<<<<<')) {
      if (plain.length) parts.push({ text: plain });
      plain = [];
      const block = { ours: [], base: null, theirs: [], oursLabel: line.slice(7).trim(), theirsLabel: '' };
      let where = 'ours';
      i++;
      for (; i < lines.length; i++) {
        const l = lines[i];
        if (where === 'ours' && l.startsWith('|||||||')) {
          where = 'base';
          block.base = [];
        } else if ((where === 'ours' || where === 'base') && l.startsWith('=======')) where = 'theirs';
        else if (where === 'theirs' && l.startsWith('>>>>>>>')) {
          block.theirsLabel = l.slice(7).trim();
          break;
        } else block[where].push(l);
      }
      parts.push(block);
      i++;
      continue;
    }
    plain.push(line);
    i++;
  }
  if (plain.length) parts.push({ text: plain });
  return parts;
}

// The resolved text: per conflict, ours and / or theirs as chosen (choice: Set of 'ours' | 'theirs').
export function resolveConflicts(parts, choices) {
  const out = [];
  let k = 0;
  for (const p of parts) {
    if (p.text) out.push(...p.text);
    else {
      const c = choices[k++] ?? new Set();
      if (c.has('ours')) out.push(...p.ours);
      if (c.has('theirs')) out.push(...p.theirs);
    }
  }
  return out.join('\n');
}
