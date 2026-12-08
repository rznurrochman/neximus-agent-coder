// The parts of the editor that need no browser and no CodeMirror: which language a file is, and the file's format
// (line endings, byte order mark, indentation), so a file is saved back exactly as it came except for the edits.

// The languages the editor knows. `load` names the loader in languages.js; `comment` is what toggle-comment uses for
// languages whose mode has none of its own.
export const LANGUAGES = [
  { id: 'text', label: 'Plain text' },
  { id: 'markdown', label: 'Markdown' },
  { id: 'javascript', label: 'JavaScript' },
  { id: 'jsx', label: 'JavaScript (JSX)' },
  { id: 'typescript', label: 'TypeScript' },
  { id: 'tsx', label: 'TypeScript (TSX)' },
  { id: 'json', label: 'JSON' },
  { id: 'html', label: 'HTML' },
  { id: 'css', label: 'CSS' },
  { id: 'scss', label: 'SCSS / Less' },
  { id: 'php', label: 'PHP' },
  { id: 'python', label: 'Python' },
  { id: 'sql', label: 'SQL' },
  { id: 'mysql', label: 'SQL (MySQL)' },
  { id: 'pgsql', label: 'SQL (PostgreSQL)' },
  { id: 'sqlite', label: 'SQL (SQLite)' },
  { id: 'mssql', label: 'SQL (SQL Server)' },
  { id: 'xml', label: 'XML / SVG' },
  { id: 'yaml', label: 'YAML' },
  { id: 'shell', label: 'Shell (bash, sh)' },
  { id: 'powershell', label: 'PowerShell' },
  { id: 'nginx', label: 'nginx config' },
  { id: 'dockerfile', label: 'Dockerfile' },
  { id: 'ini', label: 'INI / systemd unit' },
  { id: 'properties', label: 'Properties / .env' },
  { id: 'toml', label: 'TOML' },
  { id: 'diff', label: 'Diff / patch' },
  { id: 'crontab', label: 'crontab' },
  { id: 'go', label: 'Go' },
  { id: 'rust', label: 'Rust' },
  { id: 'clike', label: 'C / C++ / Java / C#' },
  { id: 'ruby', label: 'Ruby' },
  { id: 'lua', label: 'Lua' },
  { id: 'perl', label: 'Perl' },
  { id: 'makefile', label: 'Makefile' },
];
export const LANGUAGE_IDS = new Set(LANGUAGES.map((l) => l.id));
export const languageLabel = (id) => LANGUAGES.find((l) => l.id === id)?.label ?? 'Plain text';

const BY_EXT = {
  md: 'markdown', markdown: 'markdown', mdx: 'markdown',
  js: 'javascript', mjs: 'javascript', cjs: 'javascript', jsx: 'jsx',
  ts: 'typescript', mts: 'typescript', cts: 'typescript', tsx: 'tsx',
  json: 'json', jsonc: 'json', json5: 'json', webmanifest: 'json', map: 'json', ipynb: 'json',
  html: 'html', htm: 'html', xhtml: 'html', vue: 'html', svelte: 'html', ejs: 'html', hbs: 'html',
  css: 'css', scss: 'scss', sass: 'scss', less: 'scss',
  php: 'php', phtml: 'php', php3: 'php', php4: 'php', php5: 'php', php7: 'php', php8: 'php', phps: 'php', inc: 'php',
  py: 'python', pyw: 'python', pyi: 'python',
  sql: 'sql', mysql: 'mysql', pgsql: 'pgsql', psql: 'pgsql',
  xml: 'xml', svg: 'xml', xsd: 'xml', xsl: 'xml', xslt: 'xml', plist: 'xml', csproj: 'xml', xaml: 'xml', rss: 'xml', atom: 'xml', wsf: 'xml',
  yml: 'yaml', yaml: 'yaml',
  sh: 'shell', bash: 'shell', zsh: 'shell', ksh: 'shell', fish: 'shell', command: 'shell',
  ps1: 'powershell', psm1: 'powershell', psd1: 'powershell',
  ini: 'ini', cfg: 'ini', conf: 'ini', cnf: 'ini', service: 'ini', socket: 'ini', timer: 'ini', target: 'ini', mount: 'ini', path: 'ini', network: 'ini', netdev: 'ini', link: 'ini', desktop: 'ini', container: 'ini', reg: 'ini', editorconfig: 'ini', gitconfig: 'ini',
  properties: 'properties', env: 'properties',
  toml: 'toml', lock: 'text',
  diff: 'diff', patch: 'diff',
  go: 'go', rs: 'rust',
  c: 'clike', h: 'clike', cc: 'clike', cpp: 'clike', cxx: 'clike', hpp: 'clike', hh: 'clike', java: 'clike', cs: 'clike', kt: 'clike', kts: 'clike', scala: 'clike', dart: 'clike', m: 'clike',
  rb: 'ruby', rake: 'ruby', gemspec: 'ruby',
  lua: 'lua', pl: 'perl', pm: 'perl',
  mk: 'makefile', mak: 'makefile',
  txt: 'text', log: 'text', csv: 'text', tsv: 'text',
};

// Whole names (lower case) that say more than their extension.
const BY_NAME = {
  dockerfile: 'dockerfile', containerfile: 'dockerfile',
  makefile: 'makefile', gnumakefile: 'makefile',
  'nginx.conf': 'nginx', 'mime.types': 'nginx', 'fastcgi_params': 'nginx', 'fastcgi.conf': 'nginx', 'proxy_params': 'nginx', 'uwsgi_params': 'nginx', 'scgi_params': 'nginx',
  crontab: 'crontab', 'anacrontab': 'crontab',
  '.env': 'properties',
  '.bashrc': 'shell', '.bash_profile': 'shell', '.bash_logout': 'shell', '.profile': 'shell', '.zshrc': 'shell', '.zprofile': 'shell', '.zshenv': 'shell', 'pkgbuild': 'shell', '.bash_aliases': 'shell',
  '.gitconfig': 'ini', '.editorconfig': 'ini', '.npmrc': 'ini', '.gitmodules': 'ini', 'php.ini': 'ini', 'my.cnf': 'ini',
  '.gitignore': 'text', '.dockerignore': 'text',
  gemfile: 'ruby', rakefile: 'ruby', vagrantfile: 'ruby',
  'composer.lock': 'json', 'package-lock.json': 'json',
  'docker-compose.yml': 'yaml', 'compose.yml': 'yaml',
  'cmakelists.txt': 'text',
};

const SHEBANG = [
  [/\b(ba|z|k|da|fi)?sh\b/, 'shell'],
  [/\bpython[\d.]*\b/, 'python'],
  [/\b(node|deno|bun)\b/, 'javascript'],
  [/\bphp\b/, 'php'],
  [/\bruby\b/, 'ruby'],
  [/\bperl\b/, 'perl'],
  [/\bpwsh\b|\bpowershell\b/, 'powershell'],
  [/\blua\b/, 'lua'],
];

// The language of a file, from its path (name, extension, the folder it is in) and its first line.
export function detectLanguage(filePath = '', firstLine = '') {
  const parts = String(filePath).replace(/\\/g, '/').split('/');
  const name = (parts.pop() || '').toLowerCase();
  const dirs = parts.map((p) => p.toLowerCase());
  const first = String(firstLine).split(/\r?\n/, 1)[0];

  if (first.startsWith('#!')) {
    for (const [re, id] of SHEBANG) if (re.test(first)) return id;
  }
  if (first.startsWith('<?php') || first.startsWith('<?=')) return 'php';
  if (BY_NAME[name]) return BY_NAME[name];
  if (/^\.env(\..+)?$/.test(name) || name.endsWith('.env')) return 'properties';
  if (/^(dockerfile|containerfile)[.-]/.test(name) || name.endsWith('.dockerfile')) return 'dockerfile';
  if (/^(docker-)?compose[.-].*\.ya?ml$/.test(name)) return 'yaml';
  // nginx: anything under an nginx folder, and the usual site files
  if (dirs.includes('sites-available') || dirs.includes('sites-enabled')) return 'nginx';
  if (dirs.some((d) => d.startsWith('nginx')) && (name.endsWith('.conf') || !name.includes('.'))) return 'nginx';
  if (dirs.includes('cron.d') || dirs.at(-1) === 'crontabs' || (dirs.at(-1) === 'cron' && dirs.includes('spool'))) return 'crontab';
  if (dirs.includes('systemd') && /\.(service|socket|timer|target|mount|path|slice|scope|automount|swap)$/.test(name)) return 'ini';
  const dot = name.lastIndexOf('.');
  if (dot > 0 || (dot === 0 && name.length > 1)) {
    const ext = name.slice(dot + 1);
    if (BY_EXT[ext]) return BY_EXT[ext];
  }
  if (first.trimStart().startsWith('<?xml')) return 'xml';
  if (/^\s*<!doctype html|^\s*<html/i.test(first)) return 'html';
  if (!name.includes('.') && /^\s*[{[]\s*("|$|\[|\{)/.test(first)) return 'json';
  if (/^(diff --git|--- |Index: )/.test(first)) return 'diff';
  return 'text';
}

// ---------- the file's format ----------

const BOM = '﻿';

// What indentation a text uses: { tabs, width }. Spaces: the most common step between indented lines.
export function detectIndent(text, fallback = { tabs: false, width: 2 }) {
  const lines = String(text).split('\n', 2000);
  let tabs = 0;
  let spaces = 0;
  const steps = new Map();
  let prev = 0;
  for (const line of lines) {
    if (!line.trim()) continue;
    if (line[0] === '\t') {
      tabs++;
      continue;
    }
    const n = line.match(/^ */)[0].length;
    if (n > 0) spaces++;
    const step = Math.abs(n - prev);
    if (step >= 2 && step <= 8) steps.set(step, (steps.get(step) ?? 0) + 1);
    prev = n;
  }
  if (tabs > spaces && tabs > 0) return { tabs: true, width: 4 }; // a tab shows 4 columns wide
  if (!spaces) return { ...fallback };
  let best = fallback.width;
  let count = 0;
  for (const [step, c] of steps) if (c > count || (c === count && step < best)) [best, count] = [step, c];
  return { tabs: false, width: best };
}

// A file's text as the editor holds it (no BOM, "\n" line endings) and the format to save it back in.
// eol: 'LF' | 'CRLF' (CR alone is old Mac; saved as found, the editor shows it as LF lines). mixed: both were found.
export function splitFormat(raw) {
  let text = String(raw ?? '');
  const bom = text.startsWith(BOM);
  if (bom) text = text.slice(1);
  const crlf = (text.match(/\r\n/g) ?? []).length;
  const lf = (text.match(/(?<!\r)\n/g) ?? []).length;
  const cr = crlf || lf ? 0 : (text.match(/\r(?!\n)/g) ?? []).length;
  const eol = cr ? 'CR' : crlf > lf ? 'CRLF' : 'LF';
  text = text.replace(/\r\n?/g, '\n');
  return { text, format: { eol, bom, mixed: crlf > 0 && lf > 0, indent: detectIndent(text) } };
}

// The text to save: the editor's text with the file's line endings and byte order mark.
export function joinFormat(text, { eol = 'LF', bom = false } = {}) {
  let out = String(text ?? '').replace(/\r\n?/g, '\n');
  if (eol === 'CRLF') out = out.replace(/\n/g, '\r\n');
  else if (eol === 'CR') out = out.replace(/\n/g, '\r');
  return bom ? BOM + out : out;
}

// Text that is most likely not text: NUL characters, or many control characters near the start.
export function isProbablyBinary(text) {
  const sample = String(text ?? '').slice(0, 8000);
  if (sample.includes('\u0000')) return true;
  // eslint-disable-next-line no-control-regex
  const controls = (sample.match(/[\u0001-\u0008\u000E-\u001A\u001C-\u001F�]/g) ?? []).length;
  return sample.length > 0 && controls / sample.length > 0.1;
}

// Sizes from which the editor warns, and from which it turns off what slows it down on huge files.
export const LARGE_FILE = 5 * 1024 * 1024;
export const HUGE_FILE = 20 * 1024 * 1024;

export function sizeWarning(text) {
  const n = String(text ?? '').length;
  if (n >= HUGE_FILE) return `This file is very large (${Math.round(n / 1048576)} MB): highlighting and code folding are off.`;
  if (n >= LARGE_FILE) return `This file is large (${Math.round(n / 1048576)} MB): editing may be slow.`;
  return '';
}
