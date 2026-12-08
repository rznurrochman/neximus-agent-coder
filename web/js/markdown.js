// A small Markdown renderer for notes: headings, paragraphs, emphasis, code, links, images, quotes, lists, task
// lists, tables and rules. Every bit of text is escaped first, so a note can never put its own HTML in the page.
// Task items carry data-line (their line in the source), so a click in the preview can tick them in the text.
import { escapeHtml } from './ui.js';

// url(u): what a link or image points at ("att:<id>" becomes an attachment's address); unsafe schemes become '#'
function safeUrl(raw, url) {
  const u = String(raw ?? '').trim();
  if (/^att:[\w-]+$/i.test(u)) return url(u);
  if (/^(https?:|mailto:|#|\/(?!\/))/i.test(u) || !/^[a-z][\w+.-]*:/i.test(u)) return u;
  return '#';
}

function inline(text, url) {
  const slots = [];
  const keep = (html) => `\u0000${slots.push(html) - 1}\u0000`;
  let s = String(text);
  s = s.replace(/(`+)([\s\S]*?[^`])\1(?!`)/g, (_, _ticks, code) => keep(`<code>${escapeHtml(code.trim() ? code.replace(/^ (.*) $/, '$1') : code)}</code>`));
  s = s.replace(/\\([\\`*_{}[\]()#+\-.!|~>])/g, (_, ch) => keep(escapeHtml(ch)));
  s = s.replace(/!\[([^\]]*)\]\(\s*<?([^)\s>]+)>?(?:\s+"([^"]*)")?\s*\)/g, (_, alt, src, title) =>
    keep(`<img src="${escapeHtml(safeUrl(src, url))}" alt="${escapeHtml(alt)}"${title ? ` title="${escapeHtml(title)}"` : ''} loading="lazy" />`),
  );
  s = s.replace(/\[([^\]]+)\]\(\s*<?([^)\s>]+)>?(?:\s+"([^"]*)")?\s*\)/g, (_, label, href, title) => {
    const target = safeUrl(href, url);
    const internal = target.startsWith('#');
    return keep(`<a href="${escapeHtml(target)}"${internal ? '' : ' target="_blank" rel="noopener noreferrer"'}${title ? ` title="${escapeHtml(title)}"` : ''}>${inline(label, url)}</a>`);
  });
  s = s.replace(/<(https?:\/\/[^\s>]+)>|(^|[\s(])(https?:\/\/[^\s<)]+[^\s<).,;:!?'"])/g, (m, bracketed, lead, bare) => {
    const href = bracketed ?? bare;
    return `${lead ?? ''}${keep(`<a href="${escapeHtml(href)}" target="_blank" rel="noopener noreferrer">${escapeHtml(href)}</a>`)}`;
  });
  s = escapeHtml(s);
  s = s.replace(/(\*\*|__)(?=\S)([\s\S]*?\S)\1/g, '<strong>$2</strong>');
  s = s.replace(/(^|[^\w*])\*(?=\S)([\s\S]*?\S)\*(?!\*)/g, '$1<em>$2</em>');
  s = s.replace(/(^|[^\w])_(?=\S)([\s\S]*?\S)_(?!\w)/g, '$1<em>$2</em>');
  s = s.replace(/~~(?=\S)([\s\S]*?\S)~~/g, '<del>$1</del>');
  s = s.replace(/ {2,}\n|\\\n/g, '<br />');
  // eslint-disable-next-line no-control-regex
  return s.replace(/\u0000(\d+)\u0000/g, (_, i) => slots[Number(i)]);
}

const indentOf = (line) => line.match(/^ */)[0].length;
const LIST = /^( *)([-*+]|\d{1,9}[.)])\s+(.*)$/;
const blank = (line) => !line.trim();

function splitRow(line) {
  let row = line.trim();
  if (row.startsWith('|')) row = row.slice(1);
  if (row.endsWith('|') && !row.endsWith('\\|')) row = row.slice(0, -1);
  return row.split(/(?<!\\)\|/).map((cell) => cell.trim().replace(/\\\|/g, '|'));
}

function blocks(lines, offset, url) {
  const out = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (blank(line)) {
      i++;
      continue;
    }
    // fenced code
    const fence = /^ {0,3}(```+|~~~+)\s*([\w+#.-]*)/.exec(line);
    if (fence) {
      const close = new RegExp(`^ {0,3}${fence[1][0]}{${fence[1].length},}\\s*$`);
      const code = [];
      i++;
      while (i < lines.length && !close.test(lines[i])) code.push(lines[i++]);
      i++;
      out.push(`<pre><code${fence[2] ? ` data-lang="${escapeHtml(fence[2])}"` : ''}>${escapeHtml(code.join('\n'))}</code></pre>`);
      continue;
    }
    const heading = /^ {0,3}(#{1,6})\s+(.*?)\s*#*\s*$/.exec(line);
    if (heading) {
      out.push(`<h${heading[1].length}>${inline(heading[2], url)}</h${heading[1].length}>`);
      i++;
      continue;
    }
    if (/^ {0,3}([-*_])( *\1){2,}\s*$/.test(line)) {
      out.push('<hr />');
      i++;
      continue;
    }
    if (/^ {0,3}>/.test(line)) {
      const start = i;
      const quoted = [];
      while (i < lines.length && /^ {0,3}>/.test(lines[i])) quoted.push(lines[i++].replace(/^ {0,3}> ?/, ''));
      out.push(`<blockquote>${blocks(quoted, offset + start, url)}</blockquote>`);
      continue;
    }
    // table: a header row, then a row of dashes
    if (line.includes('|') && i + 1 < lines.length && /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/.test(lines[i + 1])) {
      const head = splitRow(line);
      const align = splitRow(lines[i + 1]).map((c) => (c.startsWith(':') && c.endsWith(':') ? 'center' : c.endsWith(':') ? 'right' : ''));
      i += 2;
      const rows = [];
      while (i < lines.length && lines[i].includes('|') && !blank(lines[i])) rows.push(splitRow(lines[i++]));
      const cell = (tag, text, k) => `<${tag}${align[k] ? ` style="text-align:${align[k]}"` : ''}>${inline(text ?? '', url)}</${tag}>`;
      out.push(`<div class="md-table"><table><thead><tr>${head.map((h, k) => cell('th', h, k)).join('')}</tr></thead><tbody>${rows.map((r) => `<tr>${head.map((_, k) => cell('td', r[k], k)).join('')}</tr>`).join('')}</tbody></table></div>`);
      continue;
    }
    const item = LIST.exec(line);
    if (item) {
      const base = item[1].length;
      const ordered = /\d/.test(item[2]);
      const start = ordered ? parseInt(item[2], 10) : 1;
      const items = [];
      while (i < lines.length) {
        const m = LIST.exec(lines[i]);
        if (!m || m[1].length !== base || /\d/.test(m[2]) !== ordered) break;
        const itemLine = i;
        const body = [m[3]];
        const pad = base + m[2].length + 1;
        i++;
        while (i < lines.length) {
          if (blank(lines[i])) {
            // a blank line ends the item unless more of it (indented) follows
            if (i + 1 < lines.length && indentOf(lines[i + 1]) > base && !blank(lines[i + 1])) {
              body.push('');
              i++;
              continue;
            }
            break;
          }
          const next = LIST.exec(lines[i]);
          if (indentOf(lines[i]) <= base && (next || !body.length)) break;
          if (indentOf(lines[i]) <= base && !next && /^ {0,3}(#|>|```|~~~)/.test(lines[i])) break;
          body.push(lines[i].slice(Math.min(indentOf(lines[i]), pad)));
          i++;
        }
        items.push({ line: offset + itemLine, body });
      }
      const html = items.map(({ line: at, body }) => {
        const task = /^\[([ xX])\]\s+(.*)$/.exec(body[0]);
        const first = task ? task[2] : body[0];
        const rest = body.length > 1 ? blocks(body.slice(1), at + 1, url) : '';
        if (!task) return `<li>${inline(first, url)}${rest}</li>`;
        const done = task[1] !== ' ';
        return `<li class="task${done ? ' done' : ''}"><input type="checkbox" data-line="${at}"${done ? ' checked' : ''} /><span>${inline(first, url)}</span>${rest}</li>`;
      });
      out.push(ordered ? `<ol${start !== 1 ? ` start="${start}"` : ''}>${html.join('')}</ol>` : `<ul>${html.join('')}</ul>`);
      continue;
    }
    // paragraph: up to a blank line or the start of another block
    const para = [];
    while (i < lines.length && !blank(lines[i]) && !(para.length && (/^ {0,3}(#{1,6}\s|>|```|~~~)/.test(lines[i]) || LIST.test(lines[i])))) para.push(lines[i++]);
    out.push(`<p>${inline(para.join('\n'), url)}</p>`);
  }
  return out.join('');
}

// url: how "att:<id>" links and images are resolved
export function renderMarkdown(source, { url = (u) => u } = {}) {
  return blocks(String(source ?? '').replace(/\r\n?/g, '\n').replace(/\t/g, '    ').split('\n'), 0, url);
}

// The source with the task item on `line` ticked or unticked.
export function toggleTask(source, line, done) {
  const lines = String(source).split('\n');
  if (line < 0 || line >= lines.length) return source;
  lines[line] = lines[line].replace(/^(\s*(?:[-*+]|\d{1,9}[.)])\s+)\[[ xX]\]/, `$1[${done ? 'x' : ' '}]`);
  return lines.join('\n');
}
