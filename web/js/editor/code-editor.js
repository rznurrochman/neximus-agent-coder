// One text editor for every menu (Notepad++ style), on CodeMirror 6: highlighting by file type, find & replace,
// go to line, multi-cursor, folding, and a status bar with the file's language, indentation, line endings and
// encoding. Markdown gets a live preview beside it.
//
//   const ed = await createEditor(host, { value, filename, language, readOnly, onChange, onSave, ... })
//   upgradeTextarea(textarea, { language })   // a form field becomes an editor; textarea.value keeps working
//
// CodeMirror is loaded the first time an editor opens (through the import map in index.html, see
// scripts/cm6-importmap.mjs), and each language when a file of that language opens (languages.js).
//
// Keys: Ctrl+F find, Ctrl+H replace, F3 / Shift+F3 next / previous, Ctrl+G go to line, Ctrl+D select the next match,
// Ctrl+click add a cursor, Alt+drag column selection, Alt+Up/Down move lines, Shift+Alt+Down or Ctrl+Shift+D
// duplicate, Ctrl+/ comment, Ctrl+[ / Ctrl+] (un)indent, Ctrl+Shift+[ / ] fold / unfold, Ctrl+S save.
import { escapeHtml } from '../ui.js';
import { renderMarkdown, toggleTask } from '../markdown.js';
import { HUGE_FILE, LANGUAGES, LANGUAGE_IDS, detectIndent, detectLanguage, isProbablyBinary, joinFormat, languageLabel, sizeWarning, splitFormat } from './format.js';
import { loadLanguage } from './languages.js';

export { detectLanguage, joinFormat, splitFormat } from './format.js';

let cmModules = null;
function loadCM() {
  cmModules ??= Promise.all([
    import('@codemirror/state'),
    import('@codemirror/view'),
    import('@codemirror/commands'),
    import('@codemirror/language'),
    import('@codemirror/search'),
    import('@codemirror/autocomplete'),
    import('@lezer/highlight'),
  ]).then(([state, view, commands, language, search, autocomplete, highlight]) => ({ ...state, ...view, ...commands, ...language, ...search, ...autocomplete, tags: highlight.tags }));
  return cmModules;
}

const pref = {
  get(key, fallback) {
    try {
      const v = localStorage.getItem(`neximus.editor.${key}`);
      return v === null ? fallback : JSON.parse(v);
    } catch {
      return fallback;
    }
  },
  set(key, value) {
    try {
      localStorage.setItem(`neximus.editor.${key}`, JSON.stringify(value));
    } catch {
      // not remembered
    }
  },
};

// ---------- the look: the dashboard's HUD colours (light-dark(): Light / Dark follow the app) ----------

let themeExt = null;
function theme(cm) {
  if (themeExt) return themeExt;
  const { EditorView, HighlightStyle, syntaxHighlighting, tags: t } = cm;
  const base = EditorView.theme(
    {
      '&': { color: 'var(--text)', backgroundColor: 'var(--term-bg)', height: '100%', fontSize: '13px' },
      '.cm-scroller': { fontFamily: 'var(--mono)', lineHeight: '1.55', fontVariantLigatures: 'none' },
      '.cm-content': { caretColor: 'var(--accent-2)', padding: '6px 0' },
      '&.cm-focused': { outline: 'none' },
      '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--accent-2)', borderLeftWidth: '2px' },
      '&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection': { backgroundColor: 'rgba(47, 107, 255, 0.32) !important' },
      '.cm-activeLine': { backgroundColor: 'rgba(47, 107, 255, 0.07)' },
      '.cm-activeLineGutter': { backgroundColor: 'rgba(47, 107, 255, 0.12)', color: 'var(--text-2)' },
      '.cm-gutters': { backgroundColor: 'var(--field)', color: 'light-dark(#8a97b0, #4c5a76)', borderRight: '1px solid var(--line)' },
      '.cm-lineNumbers .cm-gutterElement': { padding: '0 8px 0 10px' },
      '.cm-foldGutter .cm-gutterElement': { color: 'var(--muted)', cursor: 'pointer', padding: '0 4px' },
      '.cm-foldPlaceholder': { backgroundColor: 'var(--accent-soft)', border: '1px solid var(--edge)', color: 'var(--accent-2)', padding: '0 6px', borderRadius: '4px' },
      '.cm-matchingBracket, &.cm-focused .cm-matchingBracket': { backgroundColor: 'light-dark(rgba(234, 179, 8, 0.2), rgba(253, 230, 138, 0.14))', outline: '1px solid light-dark(#d4b44a, #6b5f2a)', color: 'light-dark(#854d0e, #fde68a)' },
      '.cm-nonmatchingBracket': { color: 'var(--bad)' },
      '.cm-selectionMatch': { backgroundColor: 'rgba(110, 162, 255, 0.18)' },
      '.cm-searchMatch': { backgroundColor: 'rgba(251, 191, 36, 0.22)', outline: '1px solid rgba(251, 191, 36, 0.45)' },
      '.cm-searchMatch.cm-searchMatch-selected': { backgroundColor: 'rgba(251, 191, 36, 0.5)' },
      '.cm-highlightSpace': { backgroundImage: 'radial-gradient(circle at 50% 55%, light-dark(#c3cde0, #3b4a6b) 12%, transparent 13%)' },
      '.cm-highlightTab': { backgroundImage: 'linear-gradient(to right, transparent 20%, light-dark(#c3cde0, #3b4a6b) 20%, light-dark(#c3cde0, #3b4a6b) 75%, transparent 75%)', backgroundSize: 'auto 1px', backgroundPosition: 'left 55%', backgroundRepeat: 'no-repeat' },
      '.cm-trailingSpace': { backgroundColor: 'rgba(255, 84, 112, 0.18)' },
      '.cm-panels': { backgroundColor: 'var(--panel-2)', color: 'var(--text)' },
      '.cm-panels.cm-panels-top': { borderBottom: '1px solid var(--line)' },
      '.cm-panels.cm-panels-bottom': { borderTop: '1px solid var(--line)' },
      '.cm-panel.cm-search': { padding: '6px 28px 6px 8px', fontFamily: 'var(--ui)', fontSize: '12px' },
      '.cm-panel.cm-search label': { fontSize: '12px', color: 'var(--text-2)' },
      '.cm-panel.cm-gotoLine': { padding: '6px 8px', fontSize: '12px' },
      '.cm-textfield': { backgroundColor: 'var(--field)', color: 'var(--text)', border: '1px solid var(--line-strong)', borderRadius: '5px', padding: '3px 7px', font: '12px var(--mono)' },
      '.cm-textfield:focus': { borderColor: 'var(--accent)', outline: 'none' },
      '.cm-button': { backgroundImage: 'none', backgroundColor: 'var(--panel-3)', color: 'var(--text)', border: '1px solid var(--line-strong)', borderRadius: '5px', padding: '2px 9px', fontSize: '12px' },
      '.cm-button:hover': { borderColor: 'var(--accent)' },
      '.cm-panel button[name=close]': { color: 'var(--muted)', fontSize: '16px' },
      '.cm-tooltip': { backgroundColor: 'var(--panel-2)', border: '1px solid var(--line-strong)', color: 'var(--text)', borderRadius: '6px' },
      '.cm-tooltip-autocomplete > ul': { fontFamily: 'var(--mono)', fontSize: '12px', maxHeight: '18em' },
      '.cm-tooltip-autocomplete > ul > li[aria-selected]': { backgroundColor: 'light-dark(#dbe6fb, #34405f)', color: 'light-dark(#0f1a33, #fff)' },
      '.cm-completionDetail': { color: 'var(--muted)', fontStyle: 'normal', marginLeft: '8px' },
      '.cm-completionIcon': { opacity: '0.7' },
      '.cm-placeholder': { color: 'var(--muted)' },
      '.cm-specialChar': { color: 'var(--bad)' },
    },
    { dark: true },
  );
  const style = HighlightStyle.define([
    { tag: [t.keyword, t.controlKeyword, t.moduleKeyword, t.operatorKeyword, t.definitionKeyword], color: 'light-dark(#0a58ca, #7cc4ff)', fontWeight: '600' },
    { tag: [t.typeName, t.className, t.namespace, t.standard(t.variableName), t.self], color: 'light-dark(#6f42c1, #c4b5fd)' },
    { tag: [t.atom, t.bool, t.null, t.constant(t.variableName)], color: 'light-dark(#c2410c, #fb923c)' },
    { tag: [t.number, t.integer, t.float], color: 'light-dark(#a15c00, #fbbf24)' },
    { tag: [t.string, t.character, t.attributeValue, t.docString], color: 'light-dark(#15803d, #86efac)' },
    { tag: [t.special(t.string), t.regexp, t.escape, t.url], color: 'light-dark(#a21caf, #f0abfc)' },
    { tag: [t.comment, t.lineComment, t.blockComment, t.docComment], color: 'light-dark(#6e7891, #6b7391)', fontStyle: 'italic' },
    { tag: [t.operator, t.punctuation, t.bracket, t.separator, t.derefOperator], color: 'light-dark(#5b6b85, #94a3b8)' },
    { tag: [t.function(t.variableName), t.function(t.propertyName), t.macroName], color: 'light-dark(#1d5fd6, #93c5fd)' },
    { tag: [t.definition(t.variableName), t.definition(t.propertyName)], color: 'light-dark(#0f1a33, #e6edfa)' },
    { tag: [t.propertyName, t.labelName], color: 'light-dark(#0e7490, #a5f3fc)' },
    { tag: [t.variableName, t.name], color: 'var(--text)' },
    { tag: [t.tagName, t.angleBracket], color: 'light-dark(#0a58ca, #7cc4ff)' },
    { tag: t.attributeName, color: 'light-dark(#6f42c1, #c4b5fd)' },
    { tag: [t.meta, t.processingInstruction, t.annotation, t.modifier], color: 'light-dark(#a21caf, #f0abfc)' },
    { tag: t.heading1, color: 'light-dark(#1e3a8a, #cfe0ff)', fontWeight: '700', fontSize: '1.2em' },
    { tag: t.heading2, color: 'light-dark(#1e3a8a, #cfe0ff)', fontWeight: '700', fontSize: '1.1em' },
    { tag: [t.heading, t.heading3, t.heading4, t.heading5, t.heading6], color: 'light-dark(#1e3a8a, #cfe0ff)', fontWeight: '700' },
    { tag: t.strong, fontWeight: '700', color: 'var(--text)' },
    { tag: t.emphasis, fontStyle: 'italic' },
    { tag: t.strikethrough, textDecoration: 'line-through' },
    { tag: t.link, color: 'var(--accent-2)', textDecoration: 'underline' },
    { tag: t.quote, color: 'light-dark(#4f46e5, #a5b4fc)', fontStyle: 'italic' },
    { tag: t.monospace, color: 'light-dark(#0e7490, #a5f3fc)' },
    { tag: [t.contentSeparator, t.list], color: 'var(--muted)' },
    { tag: t.inserted, color: 'light-dark(#15803d, #86efac)' },
    { tag: t.deleted, color: 'light-dark(#be123c, #ff8fa3)' },
    { tag: t.changed, color: 'light-dark(#a15c00, #fbbf24)' },
    { tag: t.invalid, color: 'light-dark(#e11d48, #ff5470)' },
  ]);
  themeExt = [base, syntaxHighlighting(style)];
  return themeExt;
}

// ---------- marks: highlighted ranges and lines that the code using the editor sets (SQL errors, ...) ----------

let markSupport = null;
function marks(cm) {
  if (markSupport) return markSupport;
  const { StateEffect, StateField, Decoration, EditorView } = cm;
  const add = StateEffect.define({ map: (v, changes) => ({ ...v, from: changes.mapPos(v.from), to: changes.mapPos(v.to) }) });
  const remove = StateEffect.define();
  const field = StateField.define({
    create: () => Decoration.none,
    update(set, tr) {
      set = set.map(tr.changes);
      for (const e of tr.effects) {
        if (e.is(add)) {
          const v = e.value;
          const deco = v.line ? Decoration.line({ class: v.className, markId: v.id }) : Decoration.mark({ class: v.className, markId: v.id, inclusive: false });
          const from = v.line ? tr.state.doc.lineAt(v.from).from : v.from;
          const to = v.line ? from : Math.max(v.to, v.from + 1);
          set = set.update({ add: [deco.range(from, Math.min(to, tr.state.doc.length))], sort: true });
        } else if (e.is(remove)) {
          set = set.update({ filter: (_f, _t, d) => e.value !== '*' && d.spec.markId !== e.value });
        }
      }
      return set;
    },
    provide: (f) => EditorView.decorations.from(f),
  });
  markSupport = { add, remove, field };
  return markSupport;
}

// ---------- the editor ----------

let counter = 0;

export class Editor {
  #cm;
  #view;
  #opts;
  #comp;
  #listeners = { change: new Set(), save: new Set() };
  #silent = 0;
  #mdMode = 'edit';
  #previewTimer = null;
  #syncing = false;

  constructor(cm, root, opts) {
    this.#cm = cm;
    this.root = root;
    this.#opts = opts;
    this.language = opts.language;
    this.format = opts.format;
    this.#comp = { history: new cm.Compartment(), language: new cm.Compartment(), readOnly: new cm.Compartment(), indent: new cm.Compartment(), whitespace: new cm.Compartment(), wrap: new cm.Compartment(), heavy: new cm.Compartment() };
  }

  // ----- building -----

  async mount(value) {
    const cm = this.#cm;
    const o = this.#opts;
    const huge = value.length >= HUGE_FILE;
    const { field } = marks(cm);
    const keys = [
      { key: 'Mod-s', run: () => (this.#emit('save'), true), preventDefault: true },
      { key: 'Mod-Shift-v', run: () => (this.language === 'markdown' && this.#opts.preview !== false ? (this.togglePreview(), true) : false) },
      { key: 'Mod-g', run: cm.gotoLine, preventDefault: true },
      { key: 'Mod-h', run: cm.openSearchPanel, preventDefault: true },
      { key: 'Mod-Shift-d', run: cm.copyLineDown, preventDefault: true },
      ...Object.entries(o.keys ?? {}).map(([key, fn]) => ({ key, run: () => fn(this) !== false, preventDefault: true })),
    ];
    if (this.language === 'markdown') keys.push({ key: 'Mod-b', run: () => (this.markdownAction('bold'), true) }, { key: 'Mod-i', run: () => (this.markdownAction('italic'), true) });
    const ws = o.whitespace ?? pref.get('whitespace', false);
    const wrap = o.wrap ?? pref.get(`wrap.${this.language}`, this.language === 'markdown' || this.language === 'text');
    const extensions = [
      cm.keymap.of(keys),
      o.lineNumbers === false ? [] : [cm.lineNumbers(), cm.highlightActiveLineGutter()],
      cm.highlightSpecialChars(),
      this.#comp.history.of(cm.history()),
      this.#comp.heavy.of(huge ? [] : [o.lineNumbers === false && !o.folding ? [] : cm.foldGutter({ openText: '▾', closedText: '▸' }), cm.highlightSelectionMatches(), cm.bracketMatching()]),
      cm.drawSelection(),
      cm.dropCursor(),
      cm.EditorState.allowMultipleSelections.of(true),
      cm.indentOnInput(),
      o.readOnly ? [] : cm.closeBrackets(),
      o.autocomplete === false ? [] : cm.autocompletion({ activateOnTyping: o.autocomplete !== 'manual' }),
      cm.rectangularSelection(),
      cm.crosshairCursor(),
      o.readOnly ? [] : cm.highlightActiveLine(),
      cm.search({ top: true }),
      cm.keymap.of([...cm.closeBracketsKeymap, ...cm.defaultKeymap, ...cm.searchKeymap, ...cm.historyKeymap, ...cm.foldKeymap, ...cm.completionKeymap, cm.indentWithTab]),
      this.#comp.language.of(huge ? [] : await loadLanguage(this.language, { sql: o.sql })),
      this.#comp.readOnly.of(cm.EditorState.readOnly.of(Boolean(o.readOnly))),
      this.#comp.indent.of(this.#indentExt(cm)),
      this.#comp.whitespace.of(ws ? [cm.highlightWhitespace(), cm.highlightTrailingWhitespace()] : []),
      this.#comp.wrap.of(wrap ? cm.EditorView.lineWrapping : []),
      o.placeholder ? cm.placeholder(o.placeholder) : [],
      // more suggestions beside the language's own: (CompletionContext) => CompletionResult | null
      o.completion ? cm.EditorState.languageData.of(() => [{ autocomplete: o.completion }]) : [],
      field,
      theme(cm),
      cm.EditorView.updateListener.of((u) => {
        if (u.docChanged) {
          if (!this.#silent) this.#emit('change');
          this.#schedulePreview();
        }
        if (u.docChanged || u.selectionSet) this.#renderPos();
      }),
      o.domEvents ? cm.EditorView.domEventHandlers(Object.fromEntries(Object.entries(o.domEvents).map(([name, fn]) => [name, (e) => fn(e, this) === true || e.defaultPrevented]))) : [],
      o.extensions ?? [],
    ];
    this.#view = new cm.EditorView({ state: cm.EditorState.create({ doc: value, extensions }), parent: this.root.querySelector('.nx-ed-cm') });
    this.root.dataset.lang = this.language;
    this.#renderChrome();
    this.#renderPos();
    this.#setWarning([o.warning, sizeWarning(value), o.format?.mixed ? 'This file mixes LF and CRLF line endings: it is saved with ' + o.format.eol + ' everywhere.' : ''].filter(Boolean).join(' '));
    if (this.language === 'markdown' && o.preview !== false) this.setMarkdownMode(pref.get('mdView', 'split'));
    if (o.autofocus) this.focus();
    return this;
  }

  #indentExt(cm) {
    const { tabs, width } = this.format.indent;
    return [cm.EditorState.tabSize.of(width), cm.indentUnit.of(tabs ? '\t' : ' '.repeat(width))];
  }

  // ----- reading and writing the text -----

  get view() {
    return this.#view;
  }

  get value() {
    return this.#view.state.doc.toString();
  }

  getValue() {
    return this.value;
  }

  get length() {
    return this.#view.state.doc.length;
  }

  // The text as it goes back into the file: the file's line endings and byte order mark.
  serialize() {
    return joinFormat(this.value, this.format);
  }

  // Replaces the whole text. keepPosition: the cursor and scroll stay where they were (as far as the text allows);
  // resetHistory: undo starts from here (another file or note). It does not count as a change by the user.
  setValue(text, { keepPosition = false, resetHistory = !keepPosition } = {}) {
    const cm = this.#cm;
    const view = this.#view;
    text = String(text ?? '').replace(/\r\n?/g, '\n');
    if (text === this.value && !resetHistory) return;
    const head = Math.min(view.state.selection.main.head, text.length);
    const top = view.scrollDOM.scrollTop;
    this.#silent++;
    try {
      // dropping the history extension and adding it again starts a new undo history
      view.dispatch({
        changes: { from: 0, to: view.state.doc.length, insert: text },
        selection: { anchor: keepPosition ? head : 0 },
        ...(resetHistory ? { effects: this.#comp.history.reconfigure([]) } : {}),
      });
      if (resetHistory) view.dispatch({ effects: this.#comp.history.reconfigure(cm.history()) });
    } finally {
      this.#silent--;
    }
    if (keepPosition) view.scrollDOM.scrollTop = top;
    else view.scrollDOM.scrollTop = 0;
    this.#renderPos();
    this.#schedulePreview(true);
  }

  getSelection() {
    const s = this.#view.state;
    return s.selection.ranges.map((r) => s.sliceDoc(r.from, r.to)).join('\n');
  }

  // Replaces the selection (every cursor). select: 'end' (default), 'around' (the inserted text), 'start'.
  replaceSelection(text, select = 'end') {
    const cm = this.#cm;
    const view = this.#view;
    view.dispatch(
      view.state.changeByRange((r) => ({
        changes: { from: r.from, to: r.to, insert: text },
        range: select === 'around' ? cm.EditorSelection.range(r.from, r.from + text.length) : cm.EditorSelection.cursor(select === 'start' ? r.from : r.from + text.length),
      })),
      { scrollIntoView: true, userEvent: 'input' },
    );
  }

  get cursor() {
    return this.#view.state.selection.main.head;
  }

  get selectionRange() {
    const { from, to } = this.#view.state.selection.main;
    return { from, to };
  }

  setCursor(offset) {
    this.select(offset, offset);
  }

  select(from, to = from) {
    const len = this.length;
    this.#view.dispatch({ selection: { anchor: Math.max(0, Math.min(from, len)), head: Math.max(0, Math.min(to, len)) }, scrollIntoView: true });
  }

  get lineCount() {
    return this.#view.state.doc.lines;
  }

  // 0-based line numbers, like CodeMirror 5
  lineText(n) {
    const doc = this.#view.state.doc;
    return n >= 0 && n < doc.lines ? doc.line(n + 1).text : undefined;
  }

  lineOf(offset) {
    return this.#view.state.doc.lineAt(Math.max(0, Math.min(offset, this.length))).number - 1;
  }

  lineStart(n) {
    const doc = this.#view.state.doc;
    return doc.line(Math.max(1, Math.min(n + 1, doc.lines))).from;
  }

  replaceLine(n, text) {
    const doc = this.#view.state.doc;
    if (n < 0 || n >= doc.lines) return;
    const line = doc.line(n + 1);
    this.replaceRange(line.from, line.to, text);
  }

  replaceRange(from, to, text) {
    this.#view.dispatch({ changes: { from, to, insert: text }, userEvent: 'input' });
  }

  insertAtEnd(text) {
    const end = this.length;
    this.#view.dispatch({ changes: { from: end, insert: text }, selection: { anchor: end + text.length }, scrollIntoView: true });
  }

  scrollIntoView(offset, margin = 60) {
    this.#view.dispatch({ effects: this.#cm.EditorView.scrollIntoView(Math.max(0, Math.min(offset, this.length)), { y: 'center', yMargin: margin }) });
  }

  // A highlighted range (or the whole line of `from`, with line: true) until clear() or clearMarks().
  mark(from, to, className, { line = false } = {}) {
    const { add, remove } = marks(this.#cm);
    const id = `m${++counter}`;
    this.#view.dispatch({ effects: add.of({ id, from: Math.max(0, Math.min(from, this.length)), to: Math.max(0, Math.min(to, this.length)), className, line }) });
    return { clear: () => this.#view?.dispatch({ effects: remove.of(id) }) };
  }

  markLine(offset, className) {
    return this.mark(offset, offset, className, { line: true });
  }

  clearMarks() {
    this.#view.dispatch({ effects: marks(this.#cm).remove.of('*') });
  }

  // ----- state of the editor -----

  focus() {
    this.#view.focus();
  }

  hasFocus() {
    return this.#view.hasFocus;
  }

  refresh() {
    this.#view.requestMeasure();
  }

  setReadOnly(readOnly) {
    this.#view.dispatch({ effects: this.#comp.readOnly.reconfigure(this.#cm.EditorState.readOnly.of(Boolean(readOnly))) });
  }

  async setLanguage(id, { sql } = {}) {
    if (!LANGUAGE_IDS.has(id)) id = 'text';
    if (sql) this.#opts.sql = sql;
    this.language = id;
    this.root.dataset.lang = id;
    const ext = this.length >= HUGE_FILE ? [] : await loadLanguage(id, { sql: this.#opts.sql });
    if (!this.#view) return;
    this.#view.dispatch({ effects: this.#comp.language.reconfigure(ext) });
    this.#renderChrome();
    if (id === 'markdown' && this.#opts.preview !== false) this.setMarkdownMode(pref.get('mdView', 'split'));
    else this.setMarkdownMode('edit');
  }

  setIndent(tabs, width) {
    this.format = { ...this.format, indent: { tabs, width } };
    this.#view.dispatch({ effects: this.#comp.indent.reconfigure(this.#indentExt(this.#cm)) });
    this.#renderChrome();
  }

  setEol(eol) {
    this.format = { ...this.format, eol, mixed: false };
    this.#renderChrome();
    this.#emit('change');
  }

  setBom(bom) {
    this.format = { ...this.format, bom };
    this.#renderChrome();
    this.#emit('change');
  }

  toggleWhitespace(on = !pref.get('whitespace', false)) {
    pref.set('whitespace', on);
    const cm = this.#cm;
    this.#view.dispatch({ effects: this.#comp.whitespace.reconfigure(on ? [cm.highlightWhitespace(), cm.highlightTrailingWhitespace()] : []) });
    this.#renderChrome();
  }

  toggleWrap(on) {
    const now = Boolean(this.root.querySelector('.cm-lineWrapping'));
    on ??= !now;
    pref.set(`wrap.${this.language}`, on);
    this.#view.dispatch({ effects: this.#comp.wrap.reconfigure(on ? this.#cm.EditorView.lineWrapping : []) });
    this.#renderChrome();
  }

  on(event, fn) {
    this.#listeners[event]?.add(fn);
    return () => this.#listeners[event]?.delete(fn);
  }

  #emit(event) {
    for (const fn of this.#listeners[event] ?? []) fn(this);
  }

  destroy() {
    clearTimeout(this.#previewTimer);
    this.#view?.destroy();
    this.#view = null;
    this.root.remove();
  }

  // ----- the status bar -----

  #renderChrome() {
    const bar = this.root.querySelector('.nx-ed-status');
    if (!bar) return;
    const mode = this.#opts.statusBar;
    const f = this.format;
    const ws = pref.get('whitespace', false);
    const wrapped = Boolean(this.root.querySelector('.cm-lineWrapping'));
    const indentValue = `${f.indent.tabs ? 'tabs' : 'spaces'}:${f.indent.width}`;
    const indentOptions = ['spaces:2', 'spaces:4', 'spaces:8', 'tabs:2', 'tabs:4', 'tabs:8'];
    if (!indentOptions.includes(indentValue)) indentOptions.push(indentValue);
    bar.querySelector('[data-right]').innerHTML = `
      <select data-st="lang" title="Language (highlighting)">${LANGUAGES.map((l) => `<option value="${l.id}" ${l.id === this.language ? 'selected' : ''}>${escapeHtml(l.label)}</option>`).join('')}</select>
      <select data-st="indent" title="Indentation: what Tab inserts">${indentOptions.map((v) => { const [k, w] = v.split(':'); return `<option value="${v}" ${v === indentValue ? 'selected' : ''}>${k === 'tabs' ? `Tabs (${w})` : `Spaces: ${w}`}</option>`; }).join('')}</select>
      ${mode === 'full' ? `<select data-st="eol" title="Line endings, used when saving">${['LF', 'CRLF', ...(f.eol === 'CR' ? ['CR'] : [])].map((e) => `<option ${e === f.eol ? 'selected' : ''}>${e}</option>`).join('')}</select>
      <select data-st="bom" title="Encoding, used when saving"><option value="0" ${f.bom ? '' : 'selected'}>UTF-8</option><option value="1" ${f.bom ? 'selected' : ''}>UTF-8 with BOM</option></select>` : ''}
      <button type="button" data-st="ws" class="${ws ? 'on' : ''}" title="Show spaces and tabs">¶</button>
      <button type="button" data-st="wrap" class="${wrapped ? 'on' : ''}" title="Wrap long lines">↵</button>`;
    const toolbar = this.root.querySelector('.nx-ed-toolbar');
    if (toolbar) toolbar.hidden = this.language !== 'markdown';
  }

  #renderPos() {
    const pos = this.root.querySelector('[data-pos]');
    if (!pos || !this.#view) return;
    const s = this.#view.state;
    const head = s.selection.main.head;
    const line = s.doc.lineAt(head);
    const col = countColumn(line.text.slice(0, head - line.from), this.format.indent.width) + 1;
    const chars = s.selection.ranges.reduce((n, r) => n + r.to - r.from, 0);
    const many = s.selection.ranges.length;
    pos.textContent = `Ln ${line.number}, Col ${col}${chars ? ` · ${chars} selected` : ''}${many > 1 ? ` · ${many} cursors` : ''}${this.#opts.statusBar === 'full' ? ` · ${s.doc.lines} lines` : ''}`;
  }

  #setWarning(text) {
    const el = this.root.querySelector('.nx-ed-warn');
    if (!el) return;
    el.hidden = !text;
    el.textContent = text;
  }

  onStatusEvent(e) {
    const st = e.target.closest('[data-st]')?.dataset.st;
    if (!st) return;
    const value = e.target.value;
    if (e.type === 'change') {
      if (st === 'lang') this.setLanguage(value);
      else if (st === 'indent') {
        const [k, w] = value.split(':');
        this.setIndent(k === 'tabs', Number(w));
      } else if (st === 'eol') this.setEol(value);
      else if (st === 'bom') this.setBom(value === '1');
      this.focus();
    } else if (e.type === 'click') {
      if (st === 'ws') this.toggleWhitespace();
      else if (st === 'wrap') this.toggleWrap();
    }
  }

  // ----- Markdown: preview and formatting -----

  get markdownMode() {
    return this.#mdMode;
  }

  setMarkdownMode(mode) {
    if (this.language !== 'markdown' || this.#opts.preview === false) mode = 'edit';
    if (!['edit', 'split', 'preview'].includes(mode)) mode = 'split';
    this.#mdMode = mode;
    if (this.language === 'markdown' && this.#opts.preview !== false) pref.set('mdView', mode);
    this.root.dataset.md = mode;
    for (const b of this.root.querySelectorAll('[data-md-mode]')) b.classList.toggle('active', b.dataset.mdMode === mode);
    if (mode !== 'edit' && this.language === 'markdown') pref.set('mdLastPreview', mode);
    const toggle = this.root.querySelector('[data-md-toggle]');
    if (toggle) {
      const on = mode !== 'edit';
      toggle.classList.toggle('on', on);
      toggle.setAttribute('aria-pressed', String(on));
      toggle.querySelector('span').textContent = on ? 'Preview on' : 'Preview off';
      toggle.title = on ? 'Turn the preview off: only the text (Ctrl+Shift+V)' : 'Turn the preview on again (Ctrl+Shift+V)';
    }
    const preview = this.root.querySelector('.nx-ed-preview');
    if (preview) preview.hidden = mode === 'edit';
    if (mode !== 'edit') this.#schedulePreview(true);
    this.refresh();
  }

  // Preview off (only the text) <-> on again, as it was last time (Split, or Preview when the editor is narrow).
  togglePreview() {
    if (this.language !== 'markdown' || this.#opts.preview === false) return;
    if (this.#mdMode !== 'edit') return this.setMarkdownMode('edit');
    const last = pref.get('mdLastPreview', 'split');
    const narrow = this.root.getBoundingClientRect().width < 800;
    return this.setMarkdownMode(narrow && last === 'split' ? 'preview' : last);
  }

  #schedulePreview(now = false) {
    if (this.#mdMode === 'edit' || this.language !== 'markdown') return;
    clearTimeout(this.#previewTimer);
    this.#previewTimer = setTimeout(() => this.#renderPreview(), now ? 0 : 150);
  }

  #renderPreview() {
    const preview = this.root.querySelector('.nx-ed-preview');
    if (!preview || !this.#view) return;
    preview.innerHTML = `<div class="md">${renderMarkdown(this.value, { url: this.#opts.markdownUrl }) || '<p class="muted">Nothing to preview yet.</p>'}</div>`;
    this.#syncPreviewScroll();
  }

  // the preview follows the editor's scroll position (as a share of the whole), and the other way round
  #syncPreviewScroll(fromPreview = false) {
    const preview = this.root.querySelector('.nx-ed-preview');
    const scroller = this.#view?.scrollDOM;
    if (!preview || !scroller || this.#mdMode !== 'split' || this.#syncing) return;
    const [src, dst] = fromPreview ? [preview, scroller] : [scroller, preview];
    const max = src.scrollHeight - src.clientHeight;
    const ratio = max > 0 ? src.scrollTop / max : 0;
    this.#syncing = true;
    dst.scrollTop = ratio * (dst.scrollHeight - dst.clientHeight);
    requestAnimationFrame(() => (this.#syncing = false));
  }

  bindScrollSync() {
    this.#view.scrollDOM.addEventListener('scroll', () => this.#syncPreviewScroll(false), { passive: true });
    const preview = this.root.querySelector('.nx-ed-preview');
    preview?.addEventListener('scroll', () => this.#syncPreviewScroll(true), { passive: true });
    // ticking a task in the preview ticks it in the text
    preview?.addEventListener('change', (e) => {
      const box = e.target.closest('input[data-line]');
      if (!box) return;
      const n = Number(box.dataset.line);
      const before = this.lineText(n);
      if (before === undefined || this.#view.state.readOnly) return;
      const after = toggleTask(before, 0, box.checked);
      if (after !== before) this.replaceLine(n, after);
    });
  }

  markdownAction(act) {
    const view = this.#view;
    const cm = this.#cm;
    const s = view.state;
    const sel = s.selection.main;
    const text = s.sliceDoc(sel.from, sel.to);
    const wrap = (mark, placeholder) => {
      const inner = text || placeholder;
      view.dispatch({ changes: { from: sel.from, to: sel.to, insert: `${mark}${inner}${mark}` }, selection: cm.EditorSelection.range(sel.from + mark.length, sel.from + mark.length + inner.length), userEvent: 'input' });
    };
    // a prefix on every selected line; again removes it
    const prefix = (make, test) => {
      const first = s.doc.lineAt(sel.from).number;
      const last = s.doc.lineAt(sel.to).number;
      const lines = [];
      for (let n = first; n <= last; n++) lines.push(s.doc.line(n));
      const all = lines.every((l) => test.test(l.text));
      view.dispatch({
        changes: lines.map((l, i) => {
          const m = test.exec(l.text);
          return all ? { from: l.from, to: l.from + m[0].length, insert: '' } : { from: l.from, to: l.from + (m?.[0].length ?? 0), insert: make(i) };
        }),
        userEvent: 'input',
      });
    };
    if (act === 'bold') wrap('**', 'bold text');
    else if (act === 'italic') wrap('*', 'italic text');
    else if (act === 'code') {
      if (text.includes('\n')) view.dispatch({ changes: { from: sel.from, to: sel.to, insert: `\`\`\`\n${text}\n\`\`\`` }, userEvent: 'input' });
      else wrap('`', 'code');
    } else if (act === 'heading') {
      const line = s.doc.lineAt(sel.from);
      const m = /^(#{1,6})\s+/.exec(line.text);
      const level = m ? m[1].length : 0;
      const next = level >= 3 ? '' : `${'#'.repeat(level + 1)} `;
      view.dispatch({ changes: { from: line.from, to: line.from + (m?.[0].length ?? 0), insert: next }, userEvent: 'input' });
    } else if (act === 'list') prefix(() => '- ', /^\s*[-*+]\s+/);
    else if (act === 'olist') prefix((i) => `${i + 1}. `, /^\s*\d+[.)]\s+/);
    else if (act === 'task') prefix(() => '- [ ] ', /^\s*[-*+]\s+\[[ xX]\]\s+/);
    else if (act === 'quote') prefix(() => '> ', /^\s*>\s?/);
    else if (act === 'link') {
      const label = text || 'link text';
      const insert = `[${label}](https://)`;
      const urlAt = sel.from + label.length + 3;
      view.dispatch({ changes: { from: sel.from, to: sel.to, insert }, selection: cm.EditorSelection.range(urlAt, urlAt + 8), userEvent: 'input' });
    } else if (act === 'table') {
      const line = s.doc.lineAt(sel.from);
      const lead = line.text.trim() ? '\n\n' : '';
      const table = `${lead}| Column 1 | Column 2 | Column 3 |\n| --- | --- | --- |\n|  |  |  |\n`;
      const at = line.text.trim() ? line.to : line.from;
      view.dispatch({ changes: { from: at, insert: table }, selection: { anchor: at + lead.length + 2, head: at + lead.length + 10 }, userEvent: 'input' });
    }
    view.focus();
  }
}

// columns as a tab of `width` counts
function countColumn(text, width) {
  let col = 0;
  for (const ch of text) col = ch === '\t' ? col + width - (col % width) : col + 1;
  return col;
}

const MD_TOOLS = [
  ['bold', '<b>B</b>', 'Bold (Ctrl+B)'],
  ['italic', '<i>I</i>', 'Italic (Ctrl+I)'],
  ['heading', 'H', 'Heading (again: smaller)'],
  ['list', '•', 'Bulleted list'],
  ['olist', '1.', 'Numbered list'],
  ['task', '☐', 'Task list'],
  ['quote', '❝', 'Quote'],
  ['link', '🔗', 'Link'],
  ['code', '&lt;/&gt;', 'Code (a block for several lines)'],
  ['table', '▦', 'Table'],
];

// Creates an editor in `host` (which it fills). Options:
//   value, filename (picks the language), language ('auto' | an id of LANGUAGES), readOnly, placeholder,
//   statusBar: 'full' (file editor: + line endings, encoding) | 'mini' | false, lineNumbers, wrap, autocomplete,
//   preview (Markdown: Edit / Split / Preview; default on), toolbar (Markdown formatting buttons; default: preview),
//   markdownUrl(url) for links and images in the preview,
//   format ({ eol, bom, indent } from splitFormat; else taken from value), sql ({ schema, defaultSchema }),
//   keys ({ 'Mod-Enter': (editor) => ... }), domEvents ({ paste: (event, editor) => ... }),
//   completion ((context) => CodeMirror completion result: suggestions beside the language's own),
//   onChange(editor), onSave(editor), autofocus, warning (shown above the text), className
export async function createEditor(host, options = {}) {
  const cm = await loadCM();
  let value = options.value ?? '';
  let format = options.format;
  if (!format) {
    const split = splitFormat(value);
    value = split.text;
    format = split.format;
  } else {
    value = String(value).replace(/^﻿/, '').replace(/\r\n?/g, '\n');
    format = { eol: 'LF', bom: false, mixed: false, ...format, indent: format.indent ?? detectIndent(value) };
  }
  let language = options.language && options.language !== 'auto' ? options.language : detectLanguage(options.filename ?? '', value.slice(0, 200));
  if (!LANGUAGE_IDS.has(language)) language = 'text';
  const statusBar = options.statusBar === undefined ? 'mini' : options.statusBar;
  const preview = options.preview !== false;
  const toolbar = options.toolbar ?? preview;

  const root = document.createElement('div');
  root.className = `nx-editor ${options.className ?? ''}`.trim();
  root.innerHTML = `
    ${toolbar ? `<div class="nx-ed-toolbar" hidden>
      <span class="nx-ed-tools">${MD_TOOLS.map(([act, label, title]) => `<button type="button" data-md="${act}" title="${title}">${label}</button>`).join('')}</span>
      ${preview ? '<span class="nx-ed-spacer"></span><button type="button" class="nx-ed-pvtoggle" data-md-toggle title="Turn the preview off / on (Ctrl+Shift+V)" aria-pressed="false"><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M1.5 8s2.4-4.5 6.5-4.5S14.5 8 14.5 8 12.1 12.5 8 12.5 1.5 8 1.5 8z"/><circle cx="8" cy="8" r="2"/><path class="nx-off" d="M2.5 2.5l11 11"/></svg><span>Preview</span></button><span class="nx-ed-seg"><button type="button" data-md-mode="edit">Edit</button><button type="button" data-md-mode="split">Split</button><button type="button" data-md-mode="preview">Preview</button></span>' : ''}
    </div>` : ''}
    <div class="nx-ed-warn" hidden></div>
    <div class="nx-ed-main"><div class="nx-ed-cm"></div>${preview ? '<div class="nx-ed-preview" hidden></div>' : ''}</div>
    ${statusBar ? '<div class="nx-ed-status"><span data-pos></span><span class="nx-ed-spacer"></span><span class="nx-ed-st" data-right></span></div>' : ''}`;
  host.append(root);

  const editor = new Editor(cm, root, { ...options, language, format, statusBar, preview });
  if (options.onChange) editor.on('change', options.onChange);
  if (options.onSave) editor.on('save', options.onSave);
  await editor.mount(value);
  editor.bindScrollSync();
  root.addEventListener('change', (e) => e.target.closest('.nx-ed-status') && editor.onStatusEvent(e));
  root.addEventListener('click', (e) => {
    if (e.target.closest('.nx-ed-status')) return editor.onStatusEvent(e);
    // only the toolbar's buttons: the editor's root also has a data-md attribute (the current view, for the CSS)
    const mode = e.target.closest('button[data-md-mode]')?.dataset.mdMode;
    if (mode) return editor.setMarkdownMode(mode);
    if (e.target.closest('button[data-md-toggle]')) return editor.togglePreview();
    const tool = e.target.closest('button[data-md]')?.dataset.md;
    if (tool) return editor.markdownAction(tool);
    return undefined;
  });
  return editor;
}

// A <textarea> of a form becomes an editor. The textarea stays (hidden) in the form: reading and setting
// textarea.value goes to the editor, typing updates the textarea and fires its 'input' event, so the form's code
// keeps working unchanged. Returns a promise of the Editor. Options as createEditor (default: mini status bar, no
// line numbers for fields of under 4 rows); `language` or `filename` pick the highlighting.
const NATIVE_VALUE = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');

export function upgradeTextarea(textarea, options = {}) {
  if (textarea.nxEditor) return textarea.nxEditor;
  const rows = Number(textarea.getAttribute('rows')) || 4;
  const host = document.createElement('div');
  host.className = 'nx-editor-field';
  host.style.setProperty('--rows', String(rows));
  host.nxTextarea = textarea;
  textarea.after(host);
  textarea.hidden = true;
  textarea.removeAttribute('required'); // a hidden field the browser cannot focus would block the form silently
  let editor = null;
  Object.defineProperty(textarea, 'value', {
    configurable: true,
    get: () => (editor ? editor.value : NATIVE_VALUE.get.call(textarea)),
    set: (v) => {
      NATIVE_VALUE.set.call(textarea, v);
      editor?.setValue(v ?? '', { resetHistory: true });
    },
  });
  textarea.focus = () => (editor ? editor.focus() : host.focus());
  const create = () =>
    createEditor(host, {
      value: NATIVE_VALUE.get.call(textarea),
      placeholder: textarea.getAttribute('placeholder') || undefined,
      lineNumbers: rows >= 4,
      readOnly: textarea.readOnly,
      statusBar: 'mini',
      preview: false,
      className: 'compact',
      ...options,
    }).then((ed) => {
      editor = ed;
      textarea.nxEditorReady = ed;
      // text set while the editor was loading
      const pending = NATIVE_VALUE.get.call(textarea);
      if (pending !== ed.value) ed.setValue(pending);
      ed.on('change', () => {
        NATIVE_VALUE.set.call(textarea, ed.value);
        textarea.dispatchEvent(new Event('input', { bubbles: true }));
      });
      return ed;
    });
  // in a dialog that is not open yet: made when it first opens, so CodeMirror loads only when it is needed
  const dialog = textarea.closest('dialog');
  const made = dialog && !dialog.open
    ? new Promise((resolve, reject) => {
        const watch = new MutationObserver(() => {
          if (!dialog.open) return;
          watch.disconnect();
          create().then(resolve, reject);
        });
        watch.observe(dialog, { attributes: true, attributeFilter: ['open'] });
      })
    : create();
  // resolves to the Editor, or to null when it did not load (the plain textarea is shown again)
  textarea.nxEditor = made.catch((err) => {
    console.warn(`The editor did not load: ${err.message}`);
    delete textarea.value;
    delete textarea.focus;
    host.remove();
    textarea.hidden = false;
    return null;
  });
  return textarea.nxEditor;
}

// The textareas of a page part that hold code or configuration: [selector, language] pairs, upgraded once each.
export function upgradeFields(root, pairs) {
  for (const [selector, language] of pairs) for (const t of root.querySelectorAll(selector)) upgradeTextarea(t, { language });
}

// Warnings for a file that is opened as text: binary content, or too large.
export function fileWarning(text) {
  if (isProbablyBinary(text)) return 'This looks like a binary file: saving it from here can damage it.';
  return sizeWarning(text);
}

export { languageLabel };
