// A request of the API menu (web/js/apiclient.js, the Requests page): method and URL, name, Save / Save as / Code /
// curl / Load test, the request's parts (Params, Headers, Auth, Body, Pre-request, Tests, Settings) and the answer
// (Pretty, Raw, Preview, Headers, Cookies, Tests, Console; Copy, File, Example). On a phone the request and the
// answer are two views; side by side on a wide screen.
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/code_lang.dart';
import '../sql/dev_shared.dart';
import 'api_model.dart';

const reqTabs = ['Params', 'Headers', 'Auth', 'Body', 'Pre-request', 'Tests', 'Settings'];
const respTabs = ['Pretty', 'Raw', 'Preview', 'Headers', 'Cookies', 'Tests', 'Console'];

class RequestEditor extends StatefulWidget {
  const RequestEditor({super.key, required this.model, required this.tab});
  final ApiModel model;
  final ReqTab tab;
  @override
  State<RequestEditor> createState() => _RequestEditorState();
}

class _RequestEditorState extends State<RequestEditor> {
  ApiModel get m => widget.model;
  ReqTab get t => widget.tab;
  Map<String, dynamic> get r => t.req;
  late final _url = TextEditingController(text: '${r['url'] ?? ''}');
  late final _name = TextEditingController(text: '${r['name'] ?? ''}');
  String _reqTab = 'Params';
  String _respTab = 'Pretty';
  String _view = 'request';
  int _paramsV = 0;

  @override
  void initState() {
    super.initState();
    m.addListener(_sync);
  }

  @override
  void dispose() {
    m.removeListener(_sync);
    super.dispose();
  }

  /// the model changed (an answer came, a rename): the fields follow when they differ
  void _sync() {
    if (!mounted) return;
    if (_url.text != '${r['url'] ?? ''}') _url.text = '${r['url'] ?? ''}';
    if (_name.text != '${r['name'] ?? ''}') _name.text = '${r['name'] ?? ''}';
    setState(() {});
  }

  void _edit(void Function(Map<String, dynamic> r) f) => m.edit(f);

  Future<void> _send() async {
    if (Breakpoint.of(context).isCompact) setState(() => _view = 'response');
    await m.send(context);
  }

  Future<void> _save(bool asNew) async {
    final inPlace = !asNew && t.col != null && t.saved != null;
    Map<String, dynamic> body = {'req': r, 'col': t.col};
    if (!inPlace) {
      final name = TextEditingController(text: '${r['name']}');
      final newCol = TextEditingController();
      var col = t.col ?? (m.collections.isNotEmpty ? '${m.collections.first['id']}' : '');
      var folder = '';
      final picked = await formSheet<Map<String, dynamic>>(
        context,
        title: 'Save request',
        ok: 'Save',
        fields: (ctx, set) => [
          Field('Name', name),
          Pick<String>(label: 'Collection', value: col, items: [for (final c in m.collections) ('${c['id']}', '${c['name']}'), ('', 'New collection...')], onChanged: (v) => set(() {
                col = v;
                folder = '';
              })),
          if (col.isEmpty) Field('New collection', newCol, hint: 'Name'),
          Pick<String>(label: 'Folder', value: folder, items: m.folderOptions(col), onChanged: (v) => set(() => folder = v)),
        ],
        submit: (ctx) async => {'name': name.text.trim(), 'col': col, 'folder': folder, 'newCollection': newCol.text},
      );
      if (picked == null) return;
      body = {
        'req': {...r, 'name': '${picked['name']}'.isEmpty ? r['name'] : picked['name']},
        'col': '${picked['col']}'.isEmpty ? null : picked['col'],
        'folder': picked['folder'],
        'newCollection': picked['newCollection'],
        'asNew': true,
      };
    }
    try {
      final saved = asMap(await m.api.post('/api/apiclient/save', body));
      t.req = asMap(saved['req']);
      t.col = '${saved['col']}';
      t.saved = jsonEncode(t.req);
      t.preview = false;
      m.expanded.add(t.col!);
      await m.refresh();
      if (mounted) toast(context, 'Saved.');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _code() async {
    final langs = m.pairs('langs', const [('curl', 'curl')]);
    var lang = langs.first.$1;
    String? out;
    await showForm<void>(context, title: 'Code', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, set) {
        Future<void> load() async {
          try {
            out = '${asMap(await m.api.post('/api/apiclient/code', {'req': r, 'col': t.col, 'lang': lang}))['code']}';
          } catch (e) {
            out = '$e';
          }
          if (ctx.mounted) set(() {});
        }

        if (out == null) load();
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Pick<String>(label: 'Language', value: lang, items: langs, onChanged: (v) => set(() {
                lang = v;
                out = null;
              })),
          MonoBlock(out ?? '...', maxHeight: MediaQuery.sizeOf(ctx).height * 0.5),
          Buttons([FilledButton.tonalIcon(onPressed: () => copyText(ctx, out ?? ''), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy')), TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close'))], end: true),
        ]);
      });
    });
  }

  Future<void> _curl() async {
    try {
      final c = asMap(await m.api.post('/api/apiclient/code', {'req': r, 'col': t.col, 'lang': 'curl'}));
      copyQuiet('${c['code']}');
      if (mounted) toast(context, 'Copied as curl.');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _example() async {
    final resp = asMap(t.resp?['resp']);
    if (resp.isEmpty) {
      toast(context, 'Send the request first.', error: true);
      return;
    }
    if (t.col == null || t.saved == null) {
      toast(context, 'Save the request in a collection first.', error: true);
      return;
    }
    final name = await prompt(context, 'Save as example', initial: '${resp['status']} ${resp['reason'] ?? ''}');
    if (name == null || !mounted) return;
    try {
      final res = asMap(await m.api.post('/api/apiclient/example', {'req': r, 'col': t.col, 'resp': resp, 'name': name}));
      final ex = asMap(res['req'])['examples'];
      t.req['examples'] = ex;
      final saved = asMap(jsonDecode(t.saved!));
      saved['examples'] = ex;
      t.saved = jsonEncode(saved);
      await m.refresh();
      if (mounted) toast(context, 'Example saved (the mock server can answer with it).');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  void _saveResp() {
    final resp = asMap(t.resp?['resp']);
    if (resp.isEmpty) return;
    final ct = '${resp['ctype'] ?? ''}';
    final ext = ct.contains('json') ? 'json' : ct.contains('html') ? 'html' : ct.contains('xml') ? 'xml' : 'txt';
    if (resp['base64'] != null) {
      saveOrShare(context, 'response.$ext', base64Decode('${resp['base64']}'), mime: ct.isEmpty ? 'application/octet-stream' : ct);
    } else {
      saveText(context, 'response.$ext', '${resp['text'] ?? ''}');
    }
  }

  // ----- the request -----

  int _count(List<dynamic> l) => l.map(asMap).where((k) => k['enabled'] == true && '${k['key'] ?? ''}'.isNotEmpty).length;

  String _badge(String tab) {
    final b = asMap(r['body']);
    final a = asMap(r['auth']);
    return switch (tab) {
      'Params' => _count(asList(r['params'])) > 0 ? ' ${_count(asList(r['params']))}' : '',
      'Headers' => _count(asList(r['headers'])) > 0 ? ' ${_count(asList(r['headers']))}' : '',
      'Body' => b['mode'] != 'none' ? ' •' : '',
      'Auth' => a['kind'] != 'inherit' && a['kind'] != 'noauth' ? ' •' : '',
      'Pre-request' => '${r['pre'] ?? ''}'.trim().isNotEmpty ? ' •' : '',
      'Tests' => '${r['test'] ?? ''}'.trim().isNotEmpty ? ' •' : '',
      _ => '',
    };
  }

  String _varsUsed() {
    final text = [r['url'], ...asList(r['headers']).map(asMap).map((h) => '${h['key']} ${h['value']}'), asMap(r['body'])['raw'], ...asMap(asMap(r['auth'])['p']).values].join(' ');
    final names = RegExp(r'\{\{\s*([^{}\s]+)\s*\}\}').allMatches(text).map((x) => x.group(1)!).toSet();
    final missing = asList(t.resp?['missing']);
    if (names.isEmpty) return '';
    return 'Variables: ${names.map((n) => '{{$n}}').join(' ')}${missing.isEmpty ? '' : ' · no value for ${missing.join(', ')}'}';
  }

  Widget _reqBody() {
    switch (_reqTab) {
      case 'Params':
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          const Note('Query parameters: kept in step with the URL. Unticked rows are not sent.'),
          KvEditor(
            key: ValueKey('params-${t.id}-$_paramsV'),
            rows: asList(r['params']),
            onChanged: (list) => _edit((x) {
              x['params'] = list;
              x['url'] = urlWithParams('${x['url'] ?? ''}', list);
              _url.text = '${x['url']}';
            }),
          ),
        ]);
      case 'Headers':
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          KvEditor(key: ValueKey('headers-${t.id}'), rows: asList(r['headers']), onChanged: (list) => _edit((x) => x['headers'] = list)),
          const Note("Added when sent: Host, User-Agent, Accept, Accept-Encoding, the auth's header, the body's Content-Type and the jar's Cookie (when they are not set here)."),
        ]);
      case 'Auth':
        return AuthEditor(key: ValueKey('auth-${t.id}'), model: m, auth: asMap(r['auth']), col: t.col, req: r, onChanged: (a) => _edit((x) => x['auth'] = a));
      case 'Body':
        return BodyEditor(key: ValueKey('body-${t.id}'), model: m, body: asMap(r['body']), onChanged: (b) => _edit((x) => x['body'] = b));
      case 'Pre-request':
      case 'Tests':
        final pre = _reqTab == 'Pre-request';
        return ScriptEditor(key: ValueKey('$_reqTab-${t.id}'), model: m, pre: pre, text: '${r[pre ? 'pre' : 'test'] ?? ''}', onChanged: (v) => _edit((x) => x[pre ? 'pre' : 'test'] = v));
      default:
        return SettingsEditor(key: ValueKey('settings-${t.id}'), req: r, onChanged: () => _edit((_) {}));
    }
  }

  Widget _request(bool split) {
    final vars = _varsUsed();
    return ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 24), children: [
      if (vars.isNotEmpty) Note(vars),
      SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: Row(children: [
          for (final x in reqTabs)
            Padding(
              padding: const EdgeInsets.only(right: 6),
              child: ChoiceChip(label: Text('$x${_badge(x)}'), selected: _reqTab == x, onSelected: (_) => setState(() => _reqTab = x), visualDensity: VisualDensity.compact),
            ),
        ]),
      ),
      const Gap(8),
      _reqBody(),
    ]);
  }

  // ----- the answer -----

  Widget _response() {
    final nx = Nx.of(context);
    final ex = t.resp;
    if (ex == null) {
      return Center(child: Padding(padding: const EdgeInsets.all(24), child: Text(t.busy ? 'Sending...' : 'Send the request to see its answer.', style: TextStyle(color: nx.muted))));
    }
    final resp = ex['resp'] == null ? null : asMap(ex['resp']);
    final tests = [...asList(asMap(ex['pre'])['tests']), ...asList(asMap(ex['tests'])['tests'])].map(asMap).toList();
    final failed = tests.where((x) => x['passed'] != true).length;
    final logs = [...asList(asMap(ex['pre'])['logs']), ...asList(asMap(ex['tests'])['logs'])];
    final errors = [...asList(asMap(ex['pre'])['errors']), ...asList(asMap(ex['tests'])['errors'])];
    String status;
    Color statusColor = nx.text;
    if (ex['skipped'] == true) {
      status = 'Skipped by the pre-request script';
    } else if (ex['error'] != null) {
      status = 'Error: ${asMap(ex['error'])['msg']}';
      statusColor = nx.bad;
    } else if (resp == null) {
      status = 'Not sent: ${ex['notSent'] ?? ''}';
      statusColor = nx.bad;
    } else {
      status = '${resp['status']} ${resp['reason'] ?? ''}'.trim();
      statusColor = ((resp['status'] as num?) ?? 0) < 400 ? nx.good : nx.bad;
    }
    String kb(num n) => humanBytes(n);
    final timing = asMap(resp?['timing']);
    String f(String k) => ((timing[k] as num?) ?? 0).toStringAsFixed(1);
    final badges = <String, String>{
      if (tests.isNotEmpty) 'Tests': ' ${tests.length - failed}/${tests.length}',
      if (resp != null) 'Headers': ' ${asList(resp['headers']).length}',
      if (resp != null && asList(resp['cookies']).isNotEmpty) 'Cookies': ' ${asList(resp['cookies']).length}',
      if (errors.isNotEmpty) 'Console': ' ${errors.length}!',
    };
    Widget pre(String text, {bool json = false}) => Container(
          padding: const EdgeInsets.all(10),
          decoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
          child: json && text.length < 200000 ? SelectableText.rich(jsonSpans(context, text)) : SelectableText(text, style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12, height: 1.35, color: nx.text)),
        );
    Widget body;
    switch (_respTab) {
      case 'Pretty':
        if (resp == null) {
          body = pre('${asMap(ex['error'])['msg'] ?? ex['notSent'] ?? 'No answer.'}');
        } else if (resp['text'] == null) {
          body = pre('(a binary body of ${kb((resp['size'] as num?) ?? 0)}, ${'${resp['ctype'] ?? ''}'.isEmpty ? 'no type' : resp['ctype']}: File keeps it)');
        } else {
          final isJson = resp['pretty'] != null && ('${resp['ctype']}'.contains('json') || RegExp(r'^\s*[\[{]').hasMatch('${resp['text']}'));
          body = Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            pre('${resp['pretty'] ?? resp['text']}', json: isJson),
            if (resp['truncated'] == true) const Note('The body is longer than 4 MB: File has all of it.'),
          ]);
        }
      case 'Raw':
        body = pre(resp == null ? '' : '${resp['text'] ?? '(binary)'}');
      case 'Preview':
        final ct = '${resp?['ctype'] ?? ''}';
        if (resp != null && ct.startsWith('image/') && resp['base64'] != null) {
          body = Image.memory(base64Decode('${resp['base64']}'), fit: BoxFit.contain, errorBuilder: (_, _, _) => const Note('This image cannot be shown.'));
        } else if (resp != null && resp['isHtml'] == true) {
          body = Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [const Note('An HTML page: its text is shown (the app does not run pages).'), pre(_htmlText('${resp['text'] ?? ''}'))]);
        } else {
          final text = '${resp?['text'] ?? ''}';
          body = pre(text.length > 200000 ? text.substring(0, 200000) : text);
        }
      case 'Headers':
        body = resp == null ? const SizedBox.shrink() : TextTable(columns: const ['Name', 'Value'], rows: [for (final h in asList(resp['headers']).map(asList)) ['${h[0]}', '${h.length > 1 ? h[1] : ''}']], maxCell: 420);
      case 'Cookies':
        body = resp == null
            ? const SizedBox.shrink()
            : asList(resp['cookies']).isEmpty
                ? const Note('No cookie set by this answer.')
                : TextTable(columns: const ['Name', 'Value', 'Domain', 'Path', 'Expires'], rows: [for (final c in asList(resp['cookies']).map(asMap)) ['${c['name']}', '${c['value']}', '${c['domain']}', '${c['path']}', '${c['expires'] ?? 'Session'}']]);
      case 'Tests':
        body = tests.isEmpty
            ? const Note('No test. Write them in the Tests tab of the request (assert status == 200).')
            : Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                for (final x in tests)
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 3),
                    child: Text('${x['passed'] == true ? '✓' : '✗'} ${x['name']}${'${x['message'] ?? ''}'.isNotEmpty ? ' — ${x['message']}' : ''}', style: TextStyle(color: x['passed'] == true ? nx.good : nx.bad)),
                  ),
              ]);
      default:
        final lines = <String>[];
        final sent = asMap(ex['sent']);
        if (sent.isNotEmpty) {
          lines.add('${sent['method']} ${sent['url']}');
          final hs = asList(resp?['sentHeaders']).isNotEmpty ? asList(resp?['sentHeaders']) : asList(sent['headers']);
          for (final h in hs.map(asList)) {
            lines.add('${h[0]}: ${h.length > 1 ? h[1] : ''}');
          }
          if (sent['body'] != null) {
            lines.addAll(['', '${sent['body']}']);
          } else if (((sent['bodySize'] as num?) ?? 0) > 0) {
            lines.addAll(['', '(${sent['bodySize']} bytes)']);
          }
        }
        final redirects = asList(resp?['redirects']);
        if (redirects.isNotEmpty) lines.addAll(['', ...redirects.map((u) => '→ $u')]);
        if (asList(ex['missing']).isNotEmpty) lines.addAll(['', 'No value for: ${asList(ex['missing']).join(', ')}']);
        if (logs.isNotEmpty) lines.addAll(['', '— log —', ...logs.map((x) => '$x')]);
        if (errors.isNotEmpty) lines.addAll(['', '— script errors —', ...errors.map((x) => '$x')]);
        body = pre(lines.join('\n'));
    }
    return ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 24), children: [
      Wrap(spacing: 10, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
        Text(status, style: TextStyle(fontWeight: FontWeight.w700, fontSize: 16, color: statusColor)),
        if (resp != null) Text('${((timing['total'] as num?) ?? 0).round()} ms', style: TextStyle(color: nx.muted)),
        if (resp != null) Text('${kb((resp['size'] as num?) ?? 0)}${resp['wireSize'] != null && resp['wireSize'] != resp['size'] ? ' (${kb(resp['wireSize'] as num)} on the wire)' : ''}', style: TextStyle(color: nx.muted)),
      ]),
      if (resp != null)
        Note('DNS ${f('dns')} · Connect ${f('connect')} · TLS ${f('tls')} · First byte ${f('firstByte')} · Download ${f('download')} · Total ${f('total')} ms${asList(resp['redirects']).isNotEmpty ? '  ·  ${plural(asList(resp['redirects']).length, 'redirect')}' : ''}'),
      Wrap(children: [
        TextButton.icon(onPressed: resp?['text'] == null ? null : () => copyText(context, '${resp!['text']}'), icon: const Icon(Icons.copy, size: 16), label: const Text('Copy')),
        TextButton.icon(onPressed: resp == null ? null : _saveResp, icon: const Icon(Icons.save_alt, size: 16), label: const Text('File')),
        TextButton.icon(onPressed: _example, icon: const Icon(Icons.bookmark_add_outlined, size: 16), label: const Text('Example')),
      ]),
      SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: Row(children: [
          for (final x in respTabs)
            Padding(
              padding: const EdgeInsets.only(right: 6),
              child: ChoiceChip(label: Text('$x${badges[x] ?? ''}'), selected: _respTab == x, onSelected: (_) => setState(() => _respTab = x), visualDensity: VisualDensity.compact),
            ),
        ]),
      ),
      const Gap(8),
      body,
    ]);
  }

  static String _htmlText(String html) => html.replaceAll(RegExp(r'<(script|style)[^>]*>[\s\S]*?</\1>', caseSensitive: false), '').replaceAll(RegExp(r'<[^>]+>'), ' ').replaceAll(RegExp(r'[ \t]+'), ' ').replaceAll(RegExp(r'\n\s*\n+'), '\n\n').trim();

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final methods = m.methods;
    final method = '${r['method'] ?? 'GET'}';
    final urlBar = Padding(
      padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
      child: Row(children: [
        SizedBox(
          width: 104,
          child: Pick<String>(label: '', dense: true, value: method, items: [for (final x in {...methods, method}) (x, x)], onChanged: (v) => _edit((x) => x['method'] = v)),
        ),
        const Gap.h(6),
        Expanded(
          child: TextField(
            controller: _url,
            autocorrect: false,
            enableSuggestions: false,
            keyboardType: TextInputType.url,
            style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13),
            decoration: const InputDecoration(hintText: 'https://api.example.com/users/{{id}}'),
            onChanged: (v) {
              _edit((x) {
                x['url'] = v;
                x['params'] = paramsFromUrl(v, asList(x['params']));
              });
              _paramsV++;
            },
            onSubmitted: (_) => _send(),
          ),
        ),
        const Gap.h(6),
        FilledButton(onPressed: t.busy ? null : _send, child: t.busy ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : const Text('Send')),
      ]),
    );
    final nameBar = Padding(
      padding: const EdgeInsets.fromLTRB(12, 6, 4, 0),
      child: Row(children: [
        Expanded(
          child: TextField(
            controller: _name,
            style: const TextStyle(fontSize: 14),
            decoration: InputDecoration(hintText: 'Request name', isDense: true, suffixIcon: t.dirty ? Icon(Icons.circle, size: 10, color: nx.warn) : null),
            onChanged: (v) => _edit((x) => x['name'] = v),
          ),
        ),
        IconButton(tooltip: 'Save', onPressed: () => _save(false), icon: const Icon(Icons.save_outlined)),
        PopupMenuButton<int>(
          tooltip: 'More',
          onSelected: (i) {
            switch (i) {
              case 0:
                _save(true);
              case 1:
                _code();
              case 2:
                _curl();
              case 3:
                m.loadPick = (req: cloneMap(r), col: t.col);
                m.page = 'load';
                m.changed();
            }
          },
          itemBuilder: (_) => const [
            PopupMenuItem(value: 0, child: Text('Save as...')),
            PopupMenuItem(value: 1, child: Text('Code')),
            PopupMenuItem(value: 2, child: Text('Copy as curl')),
            PopupMenuItem(value: 3, child: Text('Load test')),
          ],
        ),
      ]),
    );
    return LayoutBuilder(builder: (context, c) {
      final split = c.maxWidth >= 900;
      Widget content;
      if (split) {
        content = Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [Expanded(child: _request(true)), const VerticalDivider(width: 1), Expanded(child: _response())]);
      } else {
        content = Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 6, 12, 0),
            child: Segments<String>(
              value: _view,
              items: [('request', 'Request'), ('response', t.resp == null ? 'Response' : 'Response · ${asMap(t.resp?['resp'])['status'] ?? (t.resp?['notSent'] != null || t.resp?['error'] != null ? 'error' : '—')}')],
              onChanged: (v) => setState(() => _view = v),
            ),
          ),
          Expanded(child: _view == 'request' ? _request(false) : _response()),
        ]);
      }
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [urlBar, nameBar, Expanded(child: content)]);
    });
  }
}

/// The colours of a pretty JSON text (keys, strings, numbers, literals).
TextSpan jsonSpans(BuildContext context, String text) {
  final nx = Nx.of(context);
  final base = TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12, height: 1.35, color: nx.text);
  final re = RegExp(r'("(?:[^"\\]|\\.)*")(\s*:)?|\b(true|false|null)\b|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)');
  final spans = <TextSpan>[];
  var at = 0;
  for (final x in re.allMatches(text)) {
    if (x.start > at) spans.add(TextSpan(text: text.substring(at, x.start)));
    if (x.group(1) != null) {
      final key = x.group(2) != null;
      spans.add(TextSpan(text: x.group(1), style: TextStyle(color: key ? nx.accent2 : nx.good)));
      if (key) spans.add(TextSpan(text: x.group(2)));
    } else if (x.group(3) != null) {
      spans.add(TextSpan(text: x.group(3), style: const TextStyle(color: Color(0xFFA78BFA))));
    } else {
      spans.add(TextSpan(text: x.group(4), style: TextStyle(color: nx.warn)));
    }
    at = x.end;
  }
  if (at < text.length) spans.add(TextSpan(text: text.substring(at)));
  return TextSpan(style: base, children: spans);
}

// ---------------------------------------------------------------- key / value rows

/// Rows of key / value (params, headers, form fields), a new empty row always at the end; `files` adds the file
/// toggle of multipart forms.
class KvEditor extends StatefulWidget {
  const KvEditor({super.key, required this.rows, required this.onChanged, this.files = false});
  final List<dynamic> rows;
  final ValueChanged<List<Map<String, dynamic>>> onChanged;
  final bool files;
  @override
  State<KvEditor> createState() => _KvEditorState();
}

class _KvRow {
  _KvRow(Map<String, dynamic> m)
      : key = TextEditingController(text: '${m['key'] ?? ''}'),
        value = TextEditingController(text: '${m['value'] ?? ''}'),
        desc = TextEditingController(text: '${m['desc'] ?? ''}'),
        enabled = m['enabled'] != false,
        file = m['file'] == true;
  final TextEditingController key, value, desc;
  bool enabled, file;
  Map<String, dynamic> toMap() => {'key': key.text, 'value': value.text, 'enabled': enabled, 'desc': desc.text, 'file': file};
}

class _KvEditorState extends State<KvEditor> {
  late final List<_KvRow> _rows = [for (final r in widget.rows.map(asMap)) _KvRow(r)];
  _KvRow _blank = _KvRow(const {});

  void _emit() => widget.onChanged([for (final r in _rows) r.toMap()]);

  void _typedInBlank() {
    if (_blank.key.text.isEmpty && _blank.value.text.isEmpty && _blank.desc.text.isEmpty) return;
    setState(() {
      _rows.add(_blank);
      _blank = _KvRow(const {});
    });
  }

  Widget _row(_KvRow r, bool blank, bool wide) {
    final nx = Nx.of(context);
    InputDecoration dec(String hint) => InputDecoration(hintText: hint, isDense: true, contentPadding: const EdgeInsets.symmetric(horizontal: 8, vertical: 10));
    const st = TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5);
    void changed(_) {
      if (blank) {
        _typedInBlank();
      }
      _emit();
    }

    final key = TextField(controller: r.key, style: st, autocorrect: false, enableSuggestions: false, decoration: dec('Key'), onChanged: changed);
    final value = TextField(controller: r.value, style: st, autocorrect: false, enableSuggestions: false, decoration: dec(widget.files && r.file ? '/path/on/the/server' : 'Value'), onChanged: changed);
    final desc = TextField(controller: r.desc, style: const TextStyle(fontSize: 12.5), decoration: dec('Description'), onChanged: changed);
    final check = Checkbox(
      value: r.enabled,
      onChanged: blank
          ? null
          : (v) {
              setState(() => r.enabled = v ?? true);
              _emit();
            },
    );
    final fileToggle = widget.files
        ? FilterChip(
            label: const Text('file'),
            selected: r.file,
            visualDensity: VisualDensity.compact,
            onSelected: (v) {
              setState(() => r.file = v);
              if (blank) _typedInBlank();
              _emit();
            },
          )
        : null;
    final del = blank
        ? const SizedBox(width: 40)
        : IconButton(
            tooltip: 'Delete',
            icon: Icon(Icons.close, size: 18, color: nx.muted),
            onPressed: () {
              setState(() => _rows.remove(r));
              _emit();
            },
          );
    if (wide) {
      return Padding(
        padding: const EdgeInsets.only(bottom: 4),
        child: Row(children: [check, Expanded(flex: 3, child: key), const Gap.h(6), ?fileToggle, if (fileToggle != null) const Gap.h(4), Expanded(flex: 4, child: value), const Gap.h(6), Expanded(flex: 3, child: desc), del]),
      );
    }
    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        check,
        Expanded(
          child: Column(children: [
            Row(children: [Expanded(child: key), if (fileToggle != null) ...[const Gap.h(4), fileToggle]]),
            const Gap(4),
            value,
            const Gap(4),
            desc,
          ]),
        ),
        del,
      ]),
    );
  }

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(builder: (context, c) {
      final wide = c.maxWidth >= 620;
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        for (final r in _rows) _row(r, false, wide),
        _row(_blank, true, wide),
      ]);
    });
  }
}

// ---------------------------------------------------------------- auth

class AuthEditor extends StatefulWidget {
  const AuthEditor({super.key, required this.model, required this.auth, required this.onChanged, this.col, this.req, this.collectionLevel = false});
  final ApiModel model;
  final Map<String, dynamic> auth;
  final ValueChanged<Map<String, dynamic>> onChanged;
  final String? col;
  final Map<String, dynamic>? req;
  /// the auth of a collection: no "inherit"
  final bool collectionLevel;
  @override
  State<AuthEditor> createState() => _AuthEditorState();
}

class _AuthEditorState extends State<AuthEditor> {
  late final Map<String, dynamic> _a = {'kind': widget.auth['kind'] ?? 'inherit', 'p': {...asMap(widget.auth['p'])}};
  final Map<String, TextEditingController> _c = {};
  String? _inherited;
  String _tokenState = '';

  @override
  void initState() {
    super.initState();
    _fill();
    _loadInherited();
  }

  void _fill() {
    final p = asMap(_a['p']);
    for (final f in authFields[_a['kind']] ?? const <(String, String, Object, String)>[]) {
      if (f.$3 is List && '${p[f.$1] ?? ''}'.isEmpty) p[f.$1] = (f.$3 as List<(String, String)>).first.$1;
      _c.putIfAbsent(f.$1, () => TextEditingController(text: '${p[f.$1] ?? ''}'));
    }
    _a['p'] = p;
  }

  Future<void> _loadInherited() async {
    if (_a['kind'] != 'inherit' || widget.col == null || widget.req == null) return;
    try {
      final c = asMap(await widget.model.api.post('/api/apiclient/code', {'req': widget.req, 'col': widget.col, 'lang': 'curl'}));
      if (c['inheritedFrom'] != null && mounted) setState(() => _inherited = '${c['inheritedFrom']}');
    } catch (_) {}
  }

  void _emit() => widget.onChanged({'kind': _a['kind'], 'p': {...asMap(_a['p'])}});

  Future<void> _token() async {
    setState(() => _tokenState = 'Asking for a token...');
    try {
      final tok = asMap(await widget.model.api.post('/api/apiclient/oauth', {'req': {...?widget.req, 'auth': _a}, 'col': widget.col}));
      if (tok['auth'] != null) {
        final a = asMap(tok['auth']);
        _a['p'] = {...asMap(a['p'])};
      } else {
        asMap(_a['p'])['accessToken'] = tok['accessToken'];
      }
      _c['accessToken']?.text = '${asMap(_a['p'])['accessToken'] ?? ''}';
      _emit();
      if (mounted) {
        setState(() => _tokenState = '');
        toast(context, 'Got a ${tok['kind']} token${tok['expiresIn'] != null ? ', expires in ${tok['expiresIn']} s' : ''}.');
      }
    } catch (e) {
      if (mounted) setState(() => _tokenState = '$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final kinds = widget.model.pairs('authKinds', const [('inherit', 'Inherit from parent'), ('noauth', 'No auth')]).where((k) => !(widget.collectionLevel && k.$1 == 'inherit')).toList();
    final kind = '${_a['kind']}';
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Pick<String>(label: 'Type', value: kind, items: kinds, onChanged: (v) {
        setState(() {
          _a['kind'] = v;
          _fill();
        });
        _emit();
        _loadInherited();
      }),
      for (final f in authFields[kind] ?? const <(String, String, Object, String)>[])
        if (f.$3 is List)
          Pick<String>(label: f.$2, value: '${asMap(_a['p'])[f.$1] ?? ''}', items: f.$3 as List<(String, String)>, onChanged: (v) {
            setState(() => asMap(_a['p'])[f.$1] = v);
            _emit();
          })
        else
          Field(f.$2, _c[f.$1]!, obscure: f.$3 == 'secret', mono: true, hint: f.$1 == 'redirect_uri' ? '${widget.model.s?['redirect'] ?? ''}' : f.$4, onChanged: (v) {
            asMap(_a['p'])[f.$1] = v;
            _emit();
          }),
      if (kind == 'inherit') Note(_inherited != null ? 'The auth of $_inherited is used.' : 'The auth of the folder or the collection is used.'),
      if (kind == 'oauth2') ...[
        const Note('In the app only the client-credentials grant gets a token here; for the authorization-code grant paste a token in "Access token".'),
        if (widget.req != null) Buttons([OutlinedButton(onPressed: _token, child: const Text('Get new access token')), if (_tokenState.isNotEmpty) Text(_tokenState)]),
      ],
    ]);
  }
}

// ---------------------------------------------------------------- body

class BodyEditor extends StatefulWidget {
  const BodyEditor({super.key, required this.model, required this.body, required this.onChanged});
  final ApiModel model;
  final Map<String, dynamic> body;
  final ValueChanged<Map<String, dynamic>> onChanged;
  @override
  State<BodyEditor> createState() => _BodyEditorState();
}

class _BodyEditorState extends State<BodyEditor> {
  late final Map<String, dynamic> _b = {...widget.body};
  late final _raw = HighlightController(text: '${_b['raw'] ?? ''}', language: '${_b['lang'] ?? 'json'}');
  late final _file = TextEditingController(text: '${_b['file'] ?? ''}');
  late final _q = HighlightController(text: '${_b['gqlQuery'] ?? ''}', language: 'graphql');
  late final _v = HighlightController(text: '${_b['gqlVars'] ?? ''}', language: 'json');

  void _emit() => widget.onChanged({..._b});

  Future<void> _beautify() async {
    try {
      final res = asMap(await widget.model.api.post('/api/devtoys/run', {'key': 'json', 'vals': {'mode': 'Format (2 spaces)'}, 'input': _raw.text}));
      if (res['error'] != null) {
        if (mounted) toast(context, '${res['error']}', error: true);
        return;
      }
      _raw.text = '${res['output']}';
      _b['raw'] = _raw.text;
      _emit();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final modes = widget.model.pairs('bodyModes', const [('none', 'None'), ('raw', 'Raw')]);
    final langs = widget.model.pairs('rawLangs', const [('json', 'JSON'), ('text', 'Text')]);
    final mode = '${_b['mode'] ?? 'none'}';
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
        SizedBox(width: 200, child: Pick<String>(label: 'Body', dense: true, value: mode, items: modes, onChanged: (v) {
          setState(() => _b['mode'] = v);
          _emit();
        })),
        if (mode == 'raw') ...[
          SizedBox(width: 150, child: Pick<String>(label: 'Language', dense: true, value: '${_b['lang'] ?? 'json'}', items: langs, onChanged: (v) {
            setState(() => _b['lang'] = v);
            _raw.language = v;
            _emit();
          })),
          OutlinedButton(onPressed: _beautify, child: const Text('Beautify')),
        ],
      ]),
      const Gap(8),
      if (mode == 'none') const Note('This request has no body.'),
      if (mode == 'raw') MonoField(controller: _raw, hint: '{ "name": "{{name}}" }', minLines: 8, maxLines: 30, onChanged: (v) {
        _b['raw'] = v;
        _emit();
      }),
      if (mode == 'urlencoded') KvEditor(rows: asList(_b['urlencoded']), onChanged: (l) {
        _b['urlencoded'] = l;
        _emit();
      }),
      if (mode == 'formdata') ...[
        const Note('Tick "file" to send a file: its value is a path on the server.'),
        KvEditor(rows: asList(_b['formdata']), files: true, onChanged: (l) {
          _b['formdata'] = l;
          _emit();
        }),
      ],
      if (mode == 'file') Field('A file of the server (its path): the body is its bytes', _file, hint: '/home/me/data.bin', mono: true, onChanged: (v) {
        _b['file'] = v;
        _emit();
      }),
      if (mode == 'graphql') ...[
        MonoField(controller: _q, label: 'Query', hint: 'query { users { id name } }', minLines: 6, maxLines: 24, onChanged: (v) {
          _b['gqlQuery'] = v;
          _emit();
        }),
        const Gap(8),
        MonoField(controller: _v, label: 'Variables (JSON)', hint: '{ }', minLines: 3, maxLines: 12, onChanged: (v) {
          _b['gqlVars'] = v;
          _emit();
        }),
      ],
    ]);
  }
}

// ---------------------------------------------------------------- scripts and settings

class ScriptEditor extends StatefulWidget {
  const ScriptEditor({super.key, required this.model, required this.pre, required this.text, required this.onChanged});
  final ApiModel model;
  final bool pre;
  final String text;
  final ValueChanged<String> onChanged;
  @override
  State<ScriptEditor> createState() => _ScriptEditorState();
}

class _ScriptEditorState extends State<ScriptEditor> {
  late final _c = TextEditingController(text: widget.text);

  @override
  Widget build(BuildContext context) {
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Note(widget.pre ? 'Runs before the request is sent.' : 'Runs on the answer.'),
      Wrap(spacing: 6, runSpacing: 6, children: [
        for (final s in snippets[widget.pre ? 'pre' : 'test']!)
          ActionChip(
            label: Text(s.$1),
            visualDensity: VisualDensity.compact,
            onPressed: () {
              _c.text = _c.text.trim().isEmpty ? s.$2 : '${_c.text.trimRight()}\n${s.$2}';
              widget.onChanged(_c.text);
            },
          ),
        ActionChip(label: const Text('Syntax'), avatar: const Icon(Icons.help_outline, size: 16), visualDensity: VisualDensity.compact, onPressed: () => showScriptHelp(context, widget.model)),
      ]),
      const Gap(8),
      MonoField(controller: _c, hint: widget.pre ? 'set header X-Request-Id = {{\$guid}}' : 'assert status == 200', minLines: 8, maxLines: 30, onChanged: widget.onChanged),
    ]);
  }
}

void showScriptHelp(BuildContext context, ApiModel m) {
  pushPage(context, 'NxScript', (ctx) => SingleChildScrollView(padding: const EdgeInsets.all(16), child: MarkdownBody(data: '${m.s?['scriptHelp'] ?? ''}', selectable: true)));
}

class SettingsEditor extends StatefulWidget {
  const SettingsEditor({super.key, required this.req, required this.onChanged});
  final Map<String, dynamic> req;
  final VoidCallback onChanged;
  @override
  State<SettingsEditor> createState() => _SettingsEditorState();
}

class _SettingsEditorState extends State<SettingsEditor> {
  Map<String, dynamic> get st {
    final s = asMap(widget.req['settings']);
    widget.req['settings'] = s;
    return s;
  }

  late final _timeout = TextEditingController(text: '${st['timeoutMs'] ?? 30000}');
  late final _desc = TextEditingController(text: '${widget.req['desc'] ?? ''}');

  @override
  Widget build(BuildContext context) {
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Field('Timeout (ms)', _timeout, number: true, onChanged: (v) {
        st['timeoutMs'] = (int.tryParse(v) ?? 0).clamp(0, 1 << 31);
        widget.onChanged();
      }),
      Check('Follow redirects', st['follow'] != false, (v) {
        setState(() => st['follow'] = v);
        widget.onChanged();
      }),
      Check('Verify TLS certificates', st['verify'] != false, (v) {
        setState(() => st['verify'] = v);
        widget.onChanged();
      }),
      const Gap(8),
      TextField(
        controller: _desc,
        minLines: 4,
        maxLines: 12,
        decoration: const InputDecoration(labelText: 'Description', alignLabelWithHint: true),
        onChanged: (v) {
          widget.req['desc'] = v;
          widget.onChanged();
        },
      ),
    ]);
  }
}
