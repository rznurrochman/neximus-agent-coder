// CodeMirror 6 language support, loaded only when a file of that language is opened.
// load(id, { sql }) -> a CodeMirror extension (or [] for plain text).

const legacy = async (file, name, extra = {}) => {
  const [{ StreamLanguage }, mode] = await Promise.all([import('@codemirror/language'), import(`@codemirror/legacy-modes/mode/${file}.js`)]);
  const parser = mode[name];
  return StreamLanguage.define({ ...parser, languageData: { ...(parser.languageData ?? {}), ...extra } });
};

const SQL_DIALECTS = { sql: 'StandardSQL', mysql: 'MySQL', pgsql: 'PostgreSQL', sqlite: 'SQLite', mssql: 'MSSQL' };

const LOADERS = {
  text: async () => [],
  markdown: async () => {
    const [{ markdown, markdownLanguage }, { languages }] = await Promise.all([import('@codemirror/lang-markdown'), languageDescriptions()]);
    return markdown({ base: markdownLanguage, codeLanguages: languages });
  },
  javascript: async () => (await import('@codemirror/lang-javascript')).javascript(),
  jsx: async () => (await import('@codemirror/lang-javascript')).javascript({ jsx: true }),
  typescript: async () => (await import('@codemirror/lang-javascript')).javascript({ typescript: true }),
  tsx: async () => (await import('@codemirror/lang-javascript')).javascript({ jsx: true, typescript: true }),
  json: async () => (await import('@codemirror/lang-json')).json(),
  html: async () => (await import('@codemirror/lang-html')).html(),
  css: async () => (await import('@codemirror/lang-css')).css(),
  scss: async () => (await import('@codemirror/lang-css')).css(),
  php: async () => (await import('@codemirror/lang-php')).php(),
  python: async () => (await import('@codemirror/lang-python')).python(),
  xml: async () => (await import('@codemirror/lang-xml')).xml(),
  yaml: async () => (await import('@codemirror/lang-yaml')).yaml(),
  shell: () => legacy('shell', 'shell', { commentTokens: { line: '#' } }),
  crontab: () => legacy('shell', 'shell', { commentTokens: { line: '#' } }),
  makefile: () => legacy('shell', 'shell', { commentTokens: { line: '#' } }),
  powershell: () => legacy('powershell', 'powerShell', { commentTokens: { line: '#', block: { open: '<#', close: '#>' } } }),
  nginx: () => legacy('nginx', 'nginx', { commentTokens: { line: '#' } }),
  dockerfile: () => legacy('dockerfile', 'dockerFile', { commentTokens: { line: '#' } }),
  ini: () => legacy('properties', 'properties', { commentTokens: { line: '#' } }),
  properties: () => legacy('properties', 'properties', { commentTokens: { line: '#' } }),
  toml: () => legacy('toml', 'toml', { commentTokens: { line: '#' } }),
  diff: () => legacy('diff', 'diff'),
  go: () => legacy('go', 'go', { commentTokens: { line: '//', block: { open: '/*', close: '*/' } } }),
  rust: () => legacy('rust', 'rust', { commentTokens: { line: '//', block: { open: '/*', close: '*/' } } }),
  clike: () => legacy('clike', 'cpp', { commentTokens: { line: '//', block: { open: '/*', close: '*/' } } }),
  ruby: () => legacy('ruby', 'ruby', { commentTokens: { line: '#' } }),
  lua: () => legacy('lua', 'lua', { commentTokens: { line: '--' } }),
  perl: () => legacy('perl', 'perl', { commentTokens: { line: '#' } }),
};

// SQL takes the dialect, and the tables and columns to suggest: { schema: { table: [columns] }, defaultTable }.
for (const [id, dialect] of Object.entries(SQL_DIALECTS)) {
  LOADERS[id] = async ({ sql = {} } = {}) => {
    const mod = await import('@codemirror/lang-sql');
    return mod.sql({ dialect: mod[dialect], upperCaseKeywords: true, schema: sql.schema, defaultSchema: sql.defaultSchema });
  };
}

export async function loadLanguage(id, options) {
  const loader = LOADERS[id] ?? LOADERS.text;
  try {
    return await loader(options);
  } catch (err) {
    console.warn(`Could not load the ${id} language: ${err.message}`);
    return [];
  }
}

// Fenced code blocks in Markdown: highlighted with the same loaders, by their info string.
let descriptions = null;
function languageDescriptions() {
  descriptions ??= (async () => {
    const { LanguageDescription, LanguageSupport } = await import('@codemirror/language');
    const names = {
      javascript: ['js', 'javascript', 'node', 'mjs'], typescript: ['ts', 'typescript'], jsx: ['jsx'], tsx: ['tsx'], json: ['json', 'jsonc'],
      html: ['html', 'htm'], css: ['css'], scss: ['scss', 'less'], php: ['php'], python: ['py', 'python'], sql: ['sql'], mysql: ['mysql'], pgsql: ['pgsql', 'postgres', 'postgresql'],
      xml: ['xml', 'svg'], yaml: ['yaml', 'yml'], shell: ['sh', 'bash', 'shell', 'zsh', 'console'], powershell: ['ps1', 'powershell', 'pwsh'], nginx: ['nginx'], dockerfile: ['dockerfile', 'docker'],
      ini: ['ini', 'systemd'], properties: ['env', 'properties', 'dotenv'], toml: ['toml'], diff: ['diff', 'patch'], go: ['go'], rust: ['rs', 'rust'], clike: ['c', 'cpp', 'c++', 'java', 'cs', 'csharp'],
      ruby: ['rb', 'ruby'], lua: ['lua'], perl: ['perl', 'pl'],
    };
    const languages = Object.entries(names).map(([id, alias]) =>
      LanguageDescription.of({
        name: id,
        alias,
        load: async () => {
          const ext = await loadLanguage(id);
          return ext instanceof LanguageSupport ? ext : new LanguageSupport(ext);
        },
      }),
    );
    return { languages };
  })();
  return descriptions;
}
