// Tools › HTTP: a request (method, URL, headers, body, follow redirects, any certificate) sent by the server, with
// {{NAME}} filled in from the project's .env files and vault; saved requests of the project; Copy as curl.
import 'package:flutter/material.dart';

import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';
import '../quality/quality_common.dart';
import 'tools_page.dart';

const httpMethods = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'];

/// The HTTP tab's form and answer, kept while the page is open.
class HttpModel {
  List<Map<String, dynamic>> requests = [];
  String? current;
  String method = 'GET', url = '', name = '', headers = '', body = '';
  bool follow = true, insecure = false;
  Map<String, dynamic>? resp;
  bool busy = false;
  int envVars = 0, vaultVars = 0;
  bool respHeaders = false, reqHeaders = false;
  bool loaded = false;

  void reset() {
    requests = [];
    current = null;
    clearForm();
    resp = null;
    loaded = false;
  }

  void clearForm() {
    method = 'GET';
    url = name = headers = body = '';
    follow = true;
    insecure = false;
  }

  void fill(Map<String, dynamic> d) {
    method = str(d['method']).isEmpty ? 'GET' : str(d['method']);
    url = str(d['url']);
    name = str(d['name']);
    final h = d['headers'];
    headers = h is String ? h : asList(h).map(asMap).map((x) => '${x['name']}: ${x['value']}').join('\n');
    body = str(d['body']);
    follow = d['follow'] != false;
    insecure = d['insecure'] == true;
  }

  Map<String, dynamic> form() => {'method': method, 'url': url, 'name': name, 'headers': headers, 'body': body, 'follow': follow, 'insecure': insecure};
}

class HttpTab extends StatefulWidget {
  const HttpTab({super.key, required this.st});
  final ToolsState st;
  @override
  State<HttpTab> createState() => _HttpTabState();
}

class _HttpTabState extends State<HttpTab> {
  HttpModel get h => widget.st.http;
  String get folder => widget.st.folder;
  late final _url = TextEditingController(text: h.url);
  late final _name = TextEditingController(text: h.name);
  late final _headers = TextEditingController(text: h.headers);
  late final _body = TextEditingController(text: h.body);
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _url.dispose();
    _name.dispose();
    _headers.dispose();
    _body.dispose();
    super.dispose();
  }

  void _toFields() {
    _url.text = h.url;
    _name.text = h.name;
    _headers.text = h.headers;
    _body.text = h.body;
  }

  void _fromFields() {
    h.url = _url.text;
    h.name = _name.text;
    h.headers = _headers.text;
    h.body = _body.text;
  }

  Future<void> _load({bool full = false}) async {
    try {
      final r = asMap(await apiOf(context).get('/api/tools/http', query: {'folder': folder}));
      if (!mounted) return;
      setState(() {
        h.requests = asList(r['requests']).map(asMap).toList();
        h.envVars = intOf(r['envVars']);
        h.vaultVars = intOf(r['vaultVars']);
        if (full || !h.loaded) {
          final cur = h.requests.where((d) => d['id'] == h.current).firstOrNull;
          if (cur != null) {
            h.fill(cur);
          } else if (full) {
            h.clearForm();
          }
          _toFields();
        }
        h.loaded = true;
        _error = null;
      });
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _send() async {
    _fromFields();
    if (h.url.trim().isEmpty) {
      toast(context, 'Type a URL first', error: true);
      return;
    }
    final api = apiOf(context);
    setState(() => h.busy = true);
    try {
      h.resp = asMap(await api.post('/api/tools/http/send', {'folder': folder, ...h.form(), 'id': h.current ?? ''}));
    } catch (e) {
      h.resp = {'error': '$e'};
    }
    h.busy = false;
    h.respHeaders = false;
    if (mounted) setState(() {});
  }

  Future<void> _save() async {
    _fromFields();
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/tools/http', {'folder': folder, ...h.form(), 'id': h.current ?? ''}));
    if (r == null || !mounted) return;
    final doc = asMap(r);
    h.current = str(doc['id']);
    toast(context, 'Saved ${doc['name']}');
    await _load(full: true);
  }

  Future<void> _delete() async {
    final name = str(h.requests.where((d) => d['id'] == h.current).firstOrNull?['name']);
    if (!await confirm(context, 'Delete the request', message: 'Delete the saved request $name?', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    final api = apiOf(context);
    final r = await run(context, () => api.delete('/api/tools/http/${Uri.encodeComponent(h.current!)}'));
    if (r == null || !mounted) return;
    h.current = null;
    h.clearForm();
    _toFields();
    await _load(full: true);
  }

  Future<void> _curl() async {
    _fromFields();
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/tools/http/curl', {'folder': folder, ...h.form()}));
    if (r == null || !mounted) return;
    final m = asMap(r);
    final missing = asList(m['missing']);
    copyText(context, str(m['curl']));
    if (missing.isNotEmpty) toast(context, 'Copied (no value for ${missing.join(', ')})');
  }

  void _pick(int i) {
    setState(() {
      if (i == 0) {
        h.current = null;
        h.clearForm();
      } else {
        final d = h.requests[i - 1];
        h.current = str(d['id']);
        h.fill(d);
      }
      h.resp = null;
      _toFields();
    });
  }

  Widget _response() {
    final nx = Nx.of(context);
    final r = h.resp;
    if (r == null) return const Note('No answer yet.', padding: EdgeInsets.all(4));
    if (r['error'] != null) return Note(str(r['error']), error: true, padding: const EdgeInsets.all(4));
    final status = intOf(r['status']);
    final color = status < 300 ? nx.good : (status < 400 ? nx.muted : nx.bad);
    final redirects = asList(r['redirects']).map(str).toList();
    final missing = asList(r['missing']).map(str).toList();
    final hdrs = asList(r['headers']).map((x) => asList(x)).toList();
    final head = 'HTTP $status ${r['reason']}\n${hdrs.map((x) => '${x.isNotEmpty ? x[0] : ''}: ${x.length > 1 ? x[1] : ''}').join('\n')}'
        '${redirects.isNotEmpty ? '\n\nRedirects\n${redirects.map((x) => '  $x').join('\n')}' : ''}';
    final binary = r['binary'] == true;
    final text = binary ? '(binary body, ${r['size']})' : str(r['pretty'] ?? r['body']);
    final shown = text.length > 300000 ? '${text.substring(0, 300000)}\n\n… (more not shown: Copy body copies all of it)' : text;
    final meta = [
      '${r['elapsedMs']} ms',
      str(r['size']),
      if (str(r['contentType']).isNotEmpty) str(r['contentType']),
      if (redirects.isNotEmpty) '${redirects.length} redirect(s)',
      if (missing.isNotEmpty) 'no value for ${missing.map((m) => '{{$m}}').join(', ')}',
    ].join(' · ');
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Row(children: [
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text('$status ${r['reason']}', style: TextStyle(color: color, fontWeight: FontWeight.w700, fontSize: 16)),
            Text(meta, style: TextStyle(color: nx.muted, fontSize: 12)),
          ]),
        ),
        if (!binary) TextButton.icon(icon: const Icon(Icons.copy, size: 18), label: const Text('Copy body'), onPressed: () => copyText(context, str(r['body']))),
      ]),
      const SizedBox(height: 8),
      SegmentedButton<bool>(
        segments: const [ButtonSegment(value: false, label: Text('Response')), ButtonSegment(value: true, label: Text('Headers'))],
        selected: {h.respHeaders},
        onSelectionChanged: (s) => setState(() => h.respHeaders = s.first),
      ),
      const SizedBox(height: 8),
      MonoBlock(h.respHeaders ? head : shown, maxHeight: 600),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final vars = h.envVars > 0 || h.vaultVars > 0
        ? '${h.envVars} from .env${h.vaultVars > 0 ? ' + ${h.vaultVars} from the vault' : ''} for {{NAME}}'
        : 'No .env variables: {{NAME}} stays as typed';
    final savedIdx = h.current == null ? 0 : h.requests.indexWhere((d) => d['id'] == h.current) + 1;
    return ListView(padding: const EdgeInsets.fromLTRB(12, 10, 12, 24), children: [
      if (_error != null) Note(_error!, error: true),
      ChoiceField(
        label: 'Saved requests of this project',
        options: ['Unsaved request', for (final d in h.requests) '${d['method']} ${str(d['name']).isNotEmpty ? d['name'] : d['url']}'],
        index: savedIdx,
        onChanged: _pick,
      ),
      ActionStrip(padding: const EdgeInsets.symmetric(vertical: 6), children: [
        OutlinedButton.icon(icon: const Icon(Icons.add, size: 18), label: const Text('New'), onPressed: () => _pick(0)),
        OutlinedButton.icon(icon: const Icon(Icons.save_outlined, size: 18), label: const Text('Save'), onPressed: _save),
        OutlinedButton.icon(
          style: OutlinedButton.styleFrom(foregroundColor: nx.bad),
          icon: const Icon(Icons.delete_outline, size: 18),
          label: const Text('Delete'),
          onPressed: h.current == null ? null : _delete,
        ),
        OutlinedButton.icon(icon: const Icon(Icons.terminal, size: 18), label: const Text('Copy as curl'), onPressed: _curl),
      ]),
      Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        SizedBox(
          width: 112,
          child: ChoiceField(label: 'Method', options: httpMethods, index: httpMethods.indexOf(h.method), onChanged: (i) => setState(() => h.method = httpMethods[i])),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: TextField(
            controller: _url,
            keyboardType: TextInputType.url,
            autocorrect: false,
            style: const TextStyle(fontFamily: mono, fontSize: 13),
            decoration: const InputDecoration(labelText: 'URL', hintText: 'http://localhost:3000/api  ({{NAME}} = a value of .env)'),
            onSubmitted: (_) => _send(),
          ),
        ),
      ]),
      const SizedBox(height: 8),
      FilledButton.icon(
        icon: h.busy ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.send),
        label: Text(h.busy ? 'Sending…' : 'Send'),
        onPressed: h.busy ? null : _send,
      ),
      const SizedBox(height: 10),
      TextField(controller: _name, decoration: const InputDecoration(labelText: 'Name to save it under')),
      Wrap(spacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
        FilterChip(label: const Text('Follow redirects'), selected: h.follow, onSelected: (v) => setState(() => h.follow = v)),
        FilterChip(label: const Text('Accept any certificate'), selected: h.insecure, onSelected: (v) => setState(() => h.insecure = v)),
      ]),
      Text(vars, style: TextStyle(color: nx.muted, fontSize: 12)),
      const SizedBox(height: 10),
      SegmentedButton<bool>(
        segments: const [ButtonSegment(value: false, label: Text('Body')), ButtonSegment(value: true, label: Text('Headers'))],
        selected: {h.reqHeaders},
        onSelectionChanged: (s) => setState(() => h.reqHeaders = s.first),
      ),
      const SizedBox(height: 8),
      TextField(
        key: ValueKey(h.reqHeaders),
        controller: h.reqHeaders ? _headers : _body,
        minLines: 5,
        maxLines: 14,
        keyboardType: TextInputType.multiline,
        autocorrect: false,
        enableSuggestions: false,
        style: const TextStyle(fontFamily: mono, fontSize: 12.5),
        decoration: InputDecoration(hintText: h.reqHeaders ? 'Content-Type: application/json\nAuthorization: Bearer {{TOKEN}}' : 'Request body (JSON, form, text)'),
      ),
      const ListHeading('Answer'),
      _response(),
    ]);
  }
}
