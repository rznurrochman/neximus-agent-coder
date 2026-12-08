// The other pages of the API menu (web/js/apiclient.js): the collection Runner, the WebSocket / Server-Sent Events
// client, the Mock server and webhook catcher, and the HTTP Load test. Long work runs as jobs of the server.
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/code_lang.dart';
import '../sql/dev_shared.dart';
import 'api_model.dart';

// ---------------------------------------------------------------- runner

class RunnerPage extends StatefulWidget {
  const RunnerPage({super.key, required this.model});
  final ApiModel model;
  @override
  State<RunnerPage> createState() => _RunnerPageState();
}

class _RunnerPageState extends State<RunnerPage> {
  String _col = '';
  String _folder = '';
  final _iter = TextEditingController(text: '1');
  final _delay = TextEditingController(text: '0');
  bool _stopFail = false, _keep = false;
  PickedFile? _data;
  DevJob? _job;
  List<Map<String, dynamic>> _rows = [];
  String _csv = '';
  String _state = '';
  int? _planned;
  ApiModel get m => widget.model;

  @override
  void initState() {
    super.initState();
    m.addListener(_pick);
    _pick();
  }

  @override
  void dispose() {
    m.removeListener(_pick);
    _job?.detach();
    super.dispose();
  }

  void _pick() {
    final p = m.runPick;
    if (p != null) {
      m.runPick = null;
      _col = p.col;
      _folder = p.folder ?? '';
    }
    if (_col.isEmpty && m.collections.isNotEmpty) _col = '${m.collections.first['id']}';
    if (mounted) setState(() {});
  }

  Future<void> _run() async {
    if (_job != null) return;
    setState(() {
      _rows = [];
      _csv = '';
      _state = '';
    });
    try {
      final r = asMap(await m.api.post('/api/apiclient/run', {'col': _col, 'folder': _folder, 'iterations': int.tryParse(_iter.text) ?? 1, 'delay': int.tryParse(_delay.text) ?? 0, 'stopOnFailure': _stopFail, 'keep': _keep, 'data': _data?.text ?? ''}));
      final started = DateTime.now();
      _planned = (r['planned'] as num?)?.toInt();
      final job = _job = DevJob(m.api, '${r['job']}', onProgress: (p) {
        if (!mounted) return;
        setState(() {
          _rows = asList(asMap(p)['rows']).map(asMap).toList();
          _planned = (asMap(p)['planned'] as num?)?.toInt() ?? _planned;
        });
      });
      setState(() {});
      final end = await job.done;
      _job = null;
      if (end.error != null) {
        if (mounted) toast(context, end.error!, error: true);
      } else {
        final res = asMap(end.result);
        _rows = asList(res['rows']).map(asMap).toList();
        _csv = '${res['csv'] ?? ''}';
        _state = '${res['stopped'] == true ? 'Stopped after' : 'Done in'} ${(DateTime.now().difference(started).inMilliseconds / 1000).toStringAsFixed(1)} s';
      }
    } catch (e) {
      _job = null;
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() {});
  }

  void _detail(Map<String, dynamic> r) {
    showTextSheet(context, '${r['name']}', [
      '${r['method']} ${r['url']}',
      'status ${r['status'] ?? '–'} · ${r['ms']} ms · ${r['size']} bytes',
      if (r['error'] != null && '${r['error']}'.isNotEmpty) 'error: ${r['error']}',
      '',
      ...(asList(r['failures']).isEmpty ? ['No failure.'] : asList(r['failures']).map((x) => '$x')),
    ].join('\n'));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final cols = m.collections;
    final passed = _rows.fold<int>(0, (a, r) => a + ((r['passed'] as num?) ?? 0).toInt());
    final failed = _rows.fold<int>(0, (a, r) => a + ((r['failed'] as num?) ?? 0).toInt());
    final errors = _rows.where((r) => r['error'] != null && '${r['error']}'.isNotEmpty).length;
    final sent = _rows.where((r) => r['status'] != null).toList();
    final avg = sent.isEmpty ? 0 : sent.fold<num>(0, (a, r) => a + ((r['ms'] as num?) ?? 0)) / sent.length;
    return ListView(padding: const EdgeInsets.fromLTRB(16, 10, 16, 30), children: [
      Pick<String>(label: 'Collection', value: _col, items: cols.isEmpty ? [('', '(no collection)')] : [for (final c in cols) ('${c['id']}', '${c['name']}')], onChanged: (v) => setState(() {
            _col = v;
            _folder = '';
          })),
      Pick<String>(label: 'Folder', value: _folder, items: [for (final f in m.folderOptions(_col)) (f.$1, f.$1.isEmpty ? '(all of it)' : f.$2)], onChanged: (v) => setState(() => _folder = v)),
      Wrap(spacing: 8, children: [
        SizedBox(width: 120, child: Field('Iterations', _iter, number: true)),
        SizedBox(width: 120, child: Field('Delay (ms)', _delay, number: true)),
      ]),
      Check('Stop at the first failure', _stopFail, (v) => setState(() => _stopFail = v)),
      Check('Keep variable changes', _keep, (v) => setState(() => _keep = v)),
      Buttons([
        OutlinedButton.icon(
          onPressed: () async {
            final f = await pickFile(context, maxBytes: 50 << 20);
            setState(() => _data = f);
          },
          icon: const Icon(Icons.attach_file, size: 18),
          label: Text(_data == null ? 'Data file...' : '${_data!.name} (iterations: its rows)'),
        ),
        if (_data != null) IconButton(onPressed: () => setState(() => _data = null), icon: const Icon(Icons.close)),
      ]),
      Buttons([
        FilledButton.icon(onPressed: _job != null || _col.isEmpty ? null : _run, icon: const Icon(Icons.play_arrow, size: 18), label: const Text('Run')),
        if (_job != null) OutlinedButton(onPressed: () => _job?.stop(), child: const Text('Stop')),
        TextButton(onPressed: _rows.isEmpty ? null : () => saveText(context, 'run.json', prettyJson(_rows), mime: 'application/json'), child: const Text('Export JSON')),
        TextButton(onPressed: _csv.isEmpty ? null : () => saveText(context, 'run.csv', _csv, mime: 'text/csv'), child: const Text('Export CSV')),
      ]),
      if (_rows.isEmpty && _job == null) const Note('Choose a collection (or a folder) and Run: its requests are sent in order, with their scripts and tests.'),
      if (_rows.isNotEmpty)
        Padding(
          padding: const EdgeInsets.symmetric(vertical: 6),
          child: Text(
            '${_state.isNotEmpty ? '$_state · ' : 'Running... · '}${plural(_rows.length, 'request')}${_planned != null ? ' of about $_planned' : ''} · tests: $passed passed, $failed failed · average ${avg.round()} ms${errors > 0 ? ' · $errors not answered' : ''}',
            style: TextStyle(fontWeight: FontWeight.w600, color: passed + failed > 0 || errors > 0 ? (failed == 0 && errors == 0 ? nx.good : nx.bad) : nx.text),
          ),
        ),
      for (final r in _rows)
        ListTile(
          dense: true,
          contentPadding: EdgeInsets.zero,
          leading: Text('${r['iteration']}', style: TextStyle(color: nx.muted)),
          title: Text('${methodTag('${r['method']}')} ${r['name']}', overflow: TextOverflow.ellipsis),
          subtitle: Text(
            '${r['status'] ?? (r['skipped'] == true ? 'skip' : '–')} · ${((r['ms'] as num?) ?? 0).round()} ms${((r['passed'] as num? ?? 0) + (r['failed'] as num? ?? 0)) > 0 ? ' · tests ${r['passed']}/${(r['passed'] as num) + (r['failed'] as num)}' : ''}${'${r['error'] ?? ''}'.isNotEmpty ? ' · ${r['error']}' : ''}',
            style: TextStyle(color: ((r['status'] as num?) ?? 0) >= 400 || ((r['failed'] as num?) ?? 0) > 0 || '${r['error'] ?? ''}'.isNotEmpty ? nx.bad : nx.muted),
          ),
          onTap: () => _detail(r),
        ),
    ]);
  }
}

// ---------------------------------------------------------------- WebSocket / SSE

class RealtimePage extends StatefulWidget {
  const RealtimePage({super.key, required this.model});
  final ApiModel model;
  @override
  State<RealtimePage> createState() => _RealtimePageState();
}

class _RealtimePageState extends State<RealtimePage> {
  String _mode = 'ws';
  final _url = TextEditingController();
  final _headers = TextEditingController();
  final _msg = TextEditingController();
  DevJob? _job;
  String? _id;
  String _state = 'Not connected';
  bool _on = false;
  List<Map<String, dynamic>> _log = [];
  ApiModel get m => widget.model;

  @override
  void dispose() {
    _job?.detach();
    super.dispose();
  }

  Future<void> _connect() async {
    if (_job != null) return;
    var buf = '';
    try {
      final r = asMap(await m.api.post('/api/apiclient/rt/connect', {'mode': _mode, 'url': _url.text, 'headers': _headers.text}));
      _id = '${r['job']}';
      setState(() {
        _state = 'Connecting...';
        _on = true;
      });
      final job = _job = DevJob(m.api, _id!, every: const Duration(milliseconds: 300), onOut: (text) {
        buf += text;
        int nl;
        while ((nl = buf.indexOf('\n')) >= 0) {
          final line = buf.substring(0, nl);
          buf = buf.substring(nl + 1);
          try {
            _log.add(asMap(jsonDecode(line)));
          } catch (_) {}
        }
        if (_log.length > 5000) _log = _log.sublist(_log.length - 4000);
        if (mounted) setState(() {});
      }, onProgress: (p) {
        if (asMap(p)['state'] != null && mounted) setState(() => _state = '${asMap(p)['state']}');
      });
      final end = await job.done;
      if (end.error != null) _log.add({'dir': '✗', 'text': end.error, 'time': DateTime.now().millisecondsSinceEpoch});
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    _job = null;
    _id = null;
    if (mounted) {
      setState(() {
        _state = 'Closed';
        _on = false;
      });
    }
  }

  Future<void> _send(String kind) async {
    if (_id == null) {
      toast(context, 'Not connected.', error: true);
      return;
    }
    try {
      final r = asMap(await m.api.post('/api/apiclient/rt/${Uri.encodeComponent(_id!)}/send', {'kind': kind, 'text': _msg.text}));
      setState(() => _log.add({'dir': '↑', 'text': '${r['sent']}', 'time': DateTime.now().millisecondsSinceEpoch}));
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  String _time(Object? ms) {
    final d = DateTime.fromMillisecondsSinceEpoch(((ms as num?) ?? 0).toInt());
    String p(int n) => n.toString().padLeft(2, '0');
    return '${p(d.hour)}:${p(d.minute)}:${p(d.second)}';
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final shown = _log.length > 2000 ? _log.sublist(_log.length - 2000) : _log;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(16, 10, 16, 0),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Segments<String>(value: _mode, items: const [('ws', 'WebSocket'), ('sse', 'Server-Sent Events')], onChanged: _on ? (_) {} : (v) => setState(() => _mode = v)),
          const Gap(8),
          Field('Address', _url, hint: 'wss://echo.example.com or https://example.com/events', mono: true, enabled: !_on),
          ExpansionTile(
            tilePadding: EdgeInsets.zero,
            title: const Text('Headers', style: TextStyle(fontSize: 14)),
            children: [MonoField(controller: _headers, hint: 'Authorization: Bearer {{token}}', minLines: 2, maxLines: 6, label: 'Name: value, one per line; {{variables}} work'), const Gap(8)],
          ),
          Row(children: [
            if (!_on) FilledButton(onPressed: _connect, child: const Text('Connect')) else OutlinedButton(onPressed: () => _job?.stop(), child: const Text('Disconnect')),
            const Gap.h(10),
            Expanded(child: Text(_state, style: TextStyle(color: _on ? nx.good : nx.muted), overflow: TextOverflow.ellipsis)),
            TextButton(onPressed: () => setState(() => _log = []), child: const Text('Clear')),
            IconButton(tooltip: 'Copy', onPressed: () => copyText(context, _log.map((x) => '${_time(x['time'])} ${x['dir']} ${x['text']}').join('\n')), icon: const Icon(Icons.copy, size: 18)),
          ]),
        ]),
      ),
      Expanded(
        child: shown.isEmpty
            ? Center(child: Text('Messages show up here.', style: TextStyle(color: nx.muted)))
            : ListView.builder(
                reverse: true,
                itemCount: shown.length,
                itemBuilder: (context, i) {
                  final x = shown[shown.length - 1 - i];
                  final dir = '${x['dir']}';
                  final color = dir == '↑' ? nx.accent2 : dir == '↓' ? nx.good : dir == '✗' ? nx.bad : nx.muted;
                  final text = '${x['text']}';
                  return ListTile(
                    dense: true,
                    leading: Text(dir, style: TextStyle(color: color, fontSize: 16, fontWeight: FontWeight.w700)),
                    title: Text(text.length > 300 ? '${text.substring(0, 300)}...' : text, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12), maxLines: 4, overflow: TextOverflow.ellipsis),
                    subtitle: Text(_time(x['time']), style: TextStyle(fontSize: 11, color: nx.muted)),
                    onTap: () => showTextSheet(context, 'Message', prettyIfJson(text)),
                  );
                },
              ),
      ),
      Padding(
        padding: EdgeInsets.fromLTRB(16, 4, 16, 8 + MediaQuery.viewInsetsOf(context).bottom * 0),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          MonoField(controller: _msg, hint: 'A message ({{variables}} work)', minLines: 1, maxLines: 5),
          Buttons([
            FilledButton(onPressed: _on && _mode == 'ws' ? () => _send('text') : null, child: const Text('Send text')),
            OutlinedButton(onPressed: _on && _mode == 'ws' ? () => _send('json') : null, child: const Text('Send JSON')),
            OutlinedButton(onPressed: _on && _mode == 'ws' ? () => _send('ping') : null, child: const Text('Ping')),
          ]),
        ]),
      ),
    ]);
  }
}

// ---------------------------------------------------------------- mock server

class MockPage extends StatefulWidget {
  const MockPage({super.key, required this.model, required this.active});
  final ApiModel model;
  final bool active;
  @override
  State<MockPage> createState() => _MockPageState();
}

class _MockPageState extends State<MockPage> {
  String _bind = '127.0.0.1';
  final _port = TextEditingController(text: '8089');
  final _replay = TextEditingController();
  bool _running = false;
  String _state = 'Stopped';
  List<Map<String, dynamic>> _routes = [];
  List<Map<String, dynamic>> _received = [];
  String _replayState = '';
  Timer? _timer;
  ApiModel get m => widget.model;

  @override
  void initState() {
    super.initState();
    _sync();
  }

  @override
  void didUpdateWidget(MockPage old) {
    super.didUpdateWidget(old);
    if (old.active != widget.active) _sync();
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  void _sync() {
    _timer?.cancel();
    _timer = null;
    if (!widget.active) return;
    _poll();
    _timer = Timer.periodic(const Duration(milliseconds: 1500), (_) {
      if (mounted && widget.active && TickerMode.valuesOf(context).enabled) _poll();
    });
  }

  Future<void> _poll({bool loud = false}) async {
    try {
      final last = _received.isEmpty ? 0 : (_received.last['n'] as num? ?? 0);
      final r = asMap(await m.api.get('/api/apiclient/mock', query: {'after': last}));
      final first = r['first'] as num?;
      if ((r['count'] as num? ?? 0) == 0 || (first != null && _received.isNotEmpty && first > ((_received.last['n'] as num?) ?? 0))) _received = [];
      _received.addAll(asList(r['received']).map(asMap));
      if (_received.length > 2000) _received = _received.sublist(_received.length - 2000);
      _running = r['running'] == true;
      if (!_running || _port.text.isEmpty) _port.text = '${r['port']}';
      _state = _running ? 'Listening on http://${r['bind']}:${r['port']}' : 'Stopped';
      _routes = asList(r['routes']).map(asMap).toList();
      if (mounted) setState(() {});
    } catch (e) {
      if (loud && mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _saveRoutes(List<Map<String, dynamic>> list) async {
    try {
      await m.api.post('/api/apiclient/mock/routes', {'routes': list});
      setState(() => _routes = list);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<Map<String, dynamic>?> _routeDialog(Map<String, dynamic> r) {
    const methods = ['*', 'GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'];
    var method = '${r['method'] ?? 'GET'}'.toUpperCase();
    final name = TextEditingController(text: '${r['name'] ?? ''}');
    final path = TextEditingController(text: '${r['path'] ?? ''}');
    final status = TextEditingController(text: '${r['status'] ?? 200}');
    final delay = TextEditingController(text: '${r['delayMs'] ?? 0}');
    final headers = TextEditingController(text: asList(r['headers']).map(asMap).map((h) => '${h['key']}: ${h['value']}').join('\n'));
    final body = HighlightController(text: '${r['body'] ?? ''}', language: '${r['body'] ?? ''}'.trimLeft().startsWith('<') ? 'xml' : 'json');
    return formSheet<Map<String, dynamic>>(
      context,
      title: 'Mock route',
      fields: (ctx, set) => [
        Field('Name', name, hint: 'optional'),
        Pick<String>(label: 'Method', value: method, items: [for (final x in methods) (x, x)], onChanged: (v) => set(() => method = v)),
        Field('Path', path, hint: '/users/:id', mono: true),
        Field('Status', status, number: true),
        Field('Delay (ms)', delay, number: true),
        MonoField(controller: headers, label: 'Headers (Name: value)', minLines: 2, maxLines: 6),
        const Gap(10),
        MonoField(controller: body, label: 'Body · {{id}} for a :id of the path, {{\$guid}}, {{\$timestamp}}...', minLines: 5, maxLines: 20),
      ],
      submit: (ctx) async {
        final p = path.text.trim();
        return {
          ...r,
          'name': name.text.trim(),
          'method': method,
          'path': p.startsWith('/') ? p : '/$p',
          'status': (int.tryParse(status.text) ?? 200).clamp(100, 599),
          'delayMs': (int.tryParse(delay.text) ?? 0).clamp(0, 120000),
          'headers': [
            for (final l in headers.text.split('\n'))
              if (l.contains(':') && l.split(':').first.trim().isNotEmpty) {'key': l.split(':').first.trim(), 'value': l.substring(l.indexOf(':') + 1).trim()},
          ],
          'body': body.text,
        };
      },
    );
  }

  Map<String, dynamic> _newRoute(String method, String path, String body) => {'id': newId(), 'enabled': true, 'name': '', 'method': method, 'path': path, 'status': 200, 'headers': [{'key': 'Content-Type', 'value': 'application/json'}], 'body': body, 'delayMs': 0};

  void _showReceived(Map<String, dynamic> c) {
    final body = prettyIfJson('${c['body'] ?? ''}');
    final text = '${c['method']} ${c['target']} HTTP/1.1\n${asList(c['headers']).map(asMap).map((h) => '${h['key']}: ${h['value']}').join('\n')}\n\n$body\n\n— from ${c['remote']} at ${when(c['time'] as num?)} · answered ${c['status']} ${'${c['route'] ?? ''}'.isNotEmpty ? 'by ${c['route']}' : '(default receipt)'}';
    showForm<void>(context, title: '#${c['n']} ${c['method']} ${c['target']}', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          MonoBlock(text, maxHeight: MediaQuery.sizeOf(ctx).height * 0.4),
          const Gap(8),
          Field('Replay to', _replay, hint: 'http://localhost:3000', mono: true),
          if (_replayState.isNotEmpty) Note(_replayState),
          Buttons([
            OutlinedButton(
              onPressed: () async {
                set(() => _replayState = 'Sending...');
                try {
                  final r = asMap(await m.api.post('/api/apiclient/mock/replay', {'n': c['n'], 'base': _replay.text}));
                  _replayState = '→ ${r['status']} in ${((r['ms'] as num?) ?? 0).round()} ms · ${r['size']} bytes (${r['url']})';
                } catch (e) {
                  _replayState = '✗ $e';
                }
                if (ctx.mounted) set(() {});
              },
              child: const Text('Replay'),
            ),
            OutlinedButton(
              onPressed: () {
                final req = blankReq('${c['method']} ${'${c['target']}'.split('?').first}');
                req['method'] = c['method'];
                req['url'] = 'http://127.0.0.1:${_port.text}${c['target']}';
                req['params'] = paramsFromUrl('${req['url']}', []);
                const skip = ['host', 'content-length', 'connection', 'transfer-encoding', 'accept-encoding'];
                req['headers'] = [for (final h in asList(c['headers']).map(asMap)) if (!skip.contains('${h['key']}'.toLowerCase())) {'key': h['key'], 'value': h['value'], 'enabled': true, 'desc': '', 'file': false}];
                if ('${c['body'] ?? ''}'.isNotEmpty) req['body'] = {...asMap(req['body']), 'mode': 'raw', 'raw': c['body'], 'lang': RegExp(r'^\s*[\[{]').hasMatch('${c['body']}') ? 'json' : 'text'};
                Navigator.pop(ctx);
                m.openTab(req, null);
              },
              child: const Text('Open as request'),
            ),
            OutlinedButton(
              onPressed: () async {
                Navigator.pop(ctx);
                final r = await _routeDialog(_newRoute('${c['method']}', '${c['target']}'.split('?').first, '{}'));
                if (r != null) _saveRoutes([..._routes, r]);
              },
              child: const Text('Mock this path'),
            ),
          ]),
        ]);
      });
    });
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return RefreshIndicator(
      onRefresh: () => _poll(loud: true),
      child: ListView(padding: const EdgeInsets.fromLTRB(16, 10, 16, 30), children: [
        Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
          SizedBox(width: 230, child: Pick<String>(label: 'Listen on', dense: true, value: _bind, items: const [('127.0.0.1', '127.0.0.1 (this machine)'), ('0.0.0.0', '0.0.0.0 (the network)')], onChanged: _running ? null : (v) => setState(() => _bind = v))),
          SizedBox(width: 100, child: TextField(controller: _port, enabled: !_running, keyboardType: TextInputType.number, decoration: const InputDecoration(labelText: 'Port'))),
          if (!_running)
            FilledButton(
              onPressed: () async {
                await run(context, () => m.api.post('/api/apiclient/mock/start', {'bind': _bind, 'port': int.tryParse(_port.text) ?? 8089}));
                _poll(loud: true);
              },
              child: const Text('Start'),
            )
          else
            OutlinedButton(
              onPressed: () async {
                await run(context, () => m.api.post('/api/apiclient/mock/stop'));
                _poll(loud: true);
              },
              child: const Text('Stop'),
            ),
          Text(_state, style: TextStyle(color: _running ? nx.good : nx.muted)),
          TextButton(
            onPressed: () {
              final host = Uri.tryParse(m.api.baseUrl)?.host ?? 'localhost';
              copyQuiet('http://$host:${_port.text}');
              toast(context, "Copied (the server's address, the mock's port)");
            },
            child: const Text('Copy URL'),
          ),
        ]),
        const Note('It listens on the server running Neximus: a webhook catcher (every request is kept and answered) and a mock of an API (the routes below answer first).'),
        Heading('Received (${_received.length})', trailing: Row(mainAxisSize: MainAxisSize.min, children: [
          TextButton(onPressed: _received.isEmpty ? null : () => saveText(context, 'received.json', prettyJson(_received), mime: 'application/json'), child: const Text('Export')),
          TextButton(
            onPressed: () async {
              await run(context, () => m.api.post('/api/apiclient/mock/clear'));
              setState(() => _received = []);
            },
            child: const Text('Clear'),
          ),
        ])),
        if (_received.isEmpty) const Note('Nothing received yet. Send a request to the mock (Copy URL).'),
        for (final c in _received.reversed.take(500))
          ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            leading: SizedBox(width: 40, child: Text(methodTag('${c['method']}'), style: TextStyle(fontSize: 11, fontWeight: FontWeight.w700, color: methodColor(context, '${c['method']}')))),
            title: Text('${c['target']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5), maxLines: 2, overflow: TextOverflow.ellipsis),
            subtitle: Text('#${c['n']} · ${when(c['time'] as num?)} · ${c['status']} ${'${c['route'] ?? ''}'.isEmpty ? 'receipt' : c['route']}', style: TextStyle(fontSize: 11.5, color: nx.muted)),
            onTap: () => _showReceived(c),
          ),
        Heading('Mock routes', trailing: Row(mainAxisSize: MainAxisSize.min, children: [
          IconButton(
            tooltip: 'Add a route',
            icon: const Icon(Icons.add),
            onPressed: () async {
              final r = await _routeDialog(_newRoute('GET', '/hello', '{ "hello": "world" }'));
              if (r != null) _saveRoutes([..._routes, r]);
            },
          ),
          TextButton(
            onPressed: () async {
              if (m.collections.isEmpty) {
                toast(context, 'No collection in this workspace.', error: true);
                return;
              }
              var col = '${m.collections.first['id']}';
              final picked = await formSheet<String>(
                context,
                title: 'Routes from examples',
                ok: 'Add routes',
                fields: (ctx, set) => [
                  const Note("Each saved example answers its request's method and path (the {{variables}} of the path match any segment)."),
                  Pick<String>(label: 'Collection', value: col, items: [for (final c in m.collections) ('${c['id']}', '${c['name']}')], onChanged: (v) => set(() => col = v)),
                ],
                submit: (ctx) async => col,
              );
              if (picked == null || !context.mounted) return;
              final r = await run(context, () => m.api.post('/api/apiclient/mock/from-collection', {'col': picked}));
              if (r != null && context.mounted) toast(context, '${plural(((asMap(r)['added'] as num?) ?? 0).toInt(), 'route')} added.');
              _poll();
            },
            child: const Text('From examples...'),
          ),
        ])),
        const Note('first match answers · /users/:id, *, /files/** · {{id}} in the answer'),
        if (_routes.isEmpty) const Note('No route: every request gets the default receipt.'),
        for (var i = 0; i < _routes.length; i++)
          Card(
            margin: const EdgeInsets.symmetric(vertical: 4),
            child: ListTile(
              leading: Switch(
                value: _routes[i]['enabled'] == true,
                onChanged: (v) {
                  final l = [for (final r in _routes) {...r}];
                  l[i]['enabled'] = v;
                  _saveRoutes(l);
                },
              ),
              title: Text('${_routes[i]['method']} ${_routes[i]['path']}', style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, color: _routes[i]['enabled'] == true ? null : nx.muted)),
              subtitle: Text('${_routes[i]['status']}${((_routes[i]['delayMs'] as num?) ?? 0) > 0 ? ' · ${_routes[i]['delayMs']} ms' : ''}${'${_routes[i]['name'] ?? ''}'.isNotEmpty ? ' · ${_routes[i]['name']}' : ''}'),
              onTap: () async {
                final r = await _routeDialog(_routes[i]);
                if (r == null) return;
                final l = [..._routes];
                l[i] = r;
                _saveRoutes(l);
              },
              trailing: PopupMenuButton<int>(
                onSelected: (a) {
                  final l = [..._routes];
                  if (a == 0 && i > 0) {
                    final x = l[i - 1];
                    l[i - 1] = l[i];
                    l[i] = x;
                  }
                  if (a == 1) l.removeAt(i);
                  _saveRoutes(l);
                },
                itemBuilder: (_) => [if (i > 0) const PopupMenuItem(value: 0, child: Text('Up')), const PopupMenuItem(value: 1, child: Text('Delete'))],
              ),
            ),
          ),
      ]),
    );
  }
}

// ---------------------------------------------------------------- load test

class LoadPage extends StatefulWidget {
  const LoadPage({super.key, required this.model, required this.active});
  final ApiModel model;
  final bool active;
  @override
  State<LoadPage> createState() => _LoadPageState();
}

class _LoadPageState extends State<LoadPage> {
  String _method = 'GET';
  final _url = TextEditingController();
  final _users = TextEditingController(text: '10');
  final _amount = TextEditingController(text: '10');
  final _ramp = TextEditingController(text: '0');
  final _think = TextEditingController(text: '0');
  String _mode = 'duration';
  Map<String, dynamic>? _picked;
  DevJob? _job;
  Map<String, dynamic>? _summary;
  List<dynamic> _series = [];
  bool _finished = false;
  String _state = '';
  Map<String, dynamic>? _runs;
  int? _with;
  ApiModel get m => widget.model;

  @override
  void initState() {
    super.initState();
    m.addListener(_takePick);
    _takePick();
    _loadRuns();
  }

  @override
  void didUpdateWidget(LoadPage old) {
    super.didUpdateWidget(old);
    if (widget.active && !old.active) _loadRuns();
  }

  @override
  void dispose() {
    m.removeListener(_takePick);
    _job?.detach();
    super.dispose();
  }

  void _takePick() {
    final p = m.loadPick;
    if (p == null) return;
    m.loadPick = null;
    _use(p.req, p.col);
  }

  Future<void> _use(Map<String, dynamic> req, String? col) async {
    try {
      final r = asMap(await m.api.post('/api/apiclient/load/request', {'req': req, 'col': col}));
      final h = asMap(r['http']);
      setState(() {
        _picked = r;
        _method = '${h['method'] ?? 'GET'}';
        _url.text = '${h['url'] ?? ''}';
      });
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _pickRequest() async {
    final options = <(String, String, String)>[];
    for (final c in m.collections) {
      void walk(List<dynamic> items, String prefix) {
        for (final n in items.map(asMap)) {
          if (n['folder'] == true) {
            walk(asList(n['item']), '$prefix${n['name']} / ');
          } else {
            options.add(('${c['id']}', '${n['id']}', '${c['name']} / $prefix${n['method']} ${n['name']}'));
          }
        }
      }

      walk(asList(c['item']), '');
    }
    if (options.isEmpty) {
      toast(context, 'No saved request in this workspace.', error: true);
      return;
    }
    var i = 0;
    final pick = await formSheet<(String, String, String)>(
      context,
      title: 'Load-test a request',
      ok: 'Use it',
      fields: (ctx, set) => [
        const Note('Its URL, headers, auth and body, with the variables of the active environment. Scripts do not run during a load test.'),
        Pick<int>(label: 'Request', value: i, items: [for (var n = 0; n < options.length; n++) (n, options[n].$3)], onChanged: (v) => set(() => i = v)),
      ],
      submit: (ctx) async => options[i],
    );
    if (pick == null) return;
    final r = asMap(await m.api.get('/api/apiclient/request', query: {'col': pick.$1, 'id': pick.$2}));
    _use(asMap(r['req']), '${r['col']}');
  }

  Future<void> _start() async {
    if (_job != null) return;
    try {
      final r = asMap(await m.api.post('/api/apiclient/load/start', {
        'method': _method,
        'url': _url.text,
        'http': _picked?['http'],
        'name': _picked?['label'] ?? '',
        'users': int.tryParse(_users.text) ?? 10,
        'mode': _mode,
        'amount': num.tryParse(_amount.text) ?? 10,
        'ramp': num.tryParse(_ramp.text) ?? 0,
        'think': int.tryParse(_think.text) ?? 0,
      }));
      setState(() => _state = 'Running...');
      final job = _job = DevJob(m.api, '${r['job']}', every: const Duration(milliseconds: 500), onProgress: (p) {
        final x = asMap(p);
        if (!mounted) return;
        setState(() {
          _summary = asMap(x['summary']);
          _series = asList(x['series']);
          _finished = x['finished'] == true;
          _state = '${_finished ? 'Done in' : 'Running for'} ${((x['elapsed'] as num?) ?? 0).round()} s';
        });
      });
      final end = await job.done;
      _job = null;
      if (end.error != null && mounted) toast(context, end.error!, error: true);
      _loadRuns();
    } catch (e) {
      _job = null;
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() {});
  }

  Future<void> _loadRuns([int? withIndex]) async {
    try {
      final r = asMap(await m.api.get('/api/apiclient/load/runs', query: {'with': ?withIndex}));
      if (mounted) {
        setState(() {
          _runs = r;
          _with = withIndex;
        });
      }
    } catch (_) {}
  }

  String _ms(num v) => v >= 1000 ? '${(v / 1000).toStringAsFixed(2)} s' : '${v.round()} ms';

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final s = _summary;
    Widget tile(String l, String v) => Tile(l, v);
    final reqs = (s?['requests'] as num?) ?? 0;
    final errs = (s?['errors'] as num?) ?? 0;
    final pts = _finished ? _series : (_series.isEmpty ? [] : _series.sublist(0, _series.length - 1));
    final runs = asList(_runs?['runs']).map(asMap).toList();
    final compare = _runs?['compare'] == null ? null : asList(_runs!['compare']).map(asMap).toList();
    Widget kv(Object? o) {
      final e = asMap(o).entries.toList();
      return e.isEmpty ? const Note('–') : TextTable(columns: const ['', ''], rows: [for (final x in e) [x.key, '${x.value}']]);
    }

    return ListView(padding: const EdgeInsets.fromLTRB(16, 10, 16, 30), children: [
      Row(children: [
        SizedBox(width: 110, child: Pick<String>(label: '', dense: true, value: _method, items: [for (final x in const ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS']) (x, x)], onChanged: (v) => setState(() => _method = v))),
        const Gap.h(6),
        Expanded(
          child: TextField(
            controller: _url,
            keyboardType: TextInputType.url,
            autocorrect: false,
            style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13),
            decoration: const InputDecoration(hintText: 'https://staging.example.com/health'),
            onChanged: (_) => setState(() => _picked = null),
          ),
        ),
      ]),
      Buttons([OutlinedButton(onPressed: _pickRequest, child: const Text('From a request...'))]),
      if (_picked != null) Note('${_picked!['label']}'),
      Wrap(spacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
        SizedBox(width: 100, child: Field('Users', _users, number: true)),
        SizedBox(width: 230, child: Pick<String>(label: 'Run', value: _mode, items: const [('duration', 'For a duration (s)'), ('count', 'For a number of requests')], onChanged: (v) => setState(() => _mode = v))),
        SizedBox(width: 110, child: Field(_mode == 'count' ? 'Requests' : 'Seconds', _amount, number: true)),
        SizedBox(width: 110, child: Field('Ramp-up (s)', _ramp, number: true)),
        SizedBox(width: 110, child: Field('Pause (ms)', _think, number: true)),
      ]),
      Buttons([
        FilledButton(onPressed: _job != null ? null : _start, child: const Text('Start')),
        if (_job != null) OutlinedButton(onPressed: () => _job?.stop(), child: const Text('Stop')),
        if (_state.isNotEmpty) Text(_state, style: TextStyle(color: nx.muted)),
      ]),
      const Note('Only load-test servers you own or may test. Each user opens a new connection for each request.', warn: true),
      const Gap(6),
      Wrap(spacing: 8, runSpacing: 8, children: [
        tile('Requests/s', s == null ? '–' : ((s['rps'] as num?) ?? 0).toStringAsFixed(1)),
        tile('Requests', s == null ? '–' : '$reqs'),
        tile('p50', s == null ? '–' : _ms((s['p50'] as num?) ?? 0)),
        tile('p90', s == null ? '–' : _ms((s['p90'] as num?) ?? 0)),
        tile('p95', s == null ? '–' : _ms((s['p95'] as num?) ?? 0)),
        tile('p99', s == null ? '–' : _ms((s['p99'] as num?) ?? 0)),
        tile('Errors', s == null ? '–' : '$errs (${reqs > 0 ? (errs * 100 / reqs).toStringAsFixed(1) : '0.0'}%)'),
        tile('Users', s == null ? '–' : '${s['active']}'),
      ]),
      const Heading('Per second'),
      Wrap(spacing: 12, children: [
        Text('— requests/s', style: TextStyle(color: nx.accent, fontSize: 12)),
        Text('— mean ms', style: TextStyle(color: nx.good, fontSize: 12)),
        Text('— p95 ms', style: TextStyle(color: nx.warn, fontSize: 12)),
      ]),
      const Gap(6),
      pts.length < 2 ? const Note('The numbers per second show here while it runs.') : SizedBox(height: 180, child: CustomPaint(painter: _LoadPainter(pts.map(asList).toList(), nx))),
      const Heading('Status codes'),
      kv(s?['statuses']),
      const Heading('Errors by kind'),
      kv(s?['errorsByKind']),
      Heading('Earlier runs', trailing: TextButton(
        onPressed: () async {
          await run(context, () => m.api.delete('/api/apiclient/load/runs'));
          _loadRuns();
        },
        child: const Text('Forget'),
      )),
      const Note('Tap one to compare the newest run with it.'),
      if (runs.isEmpty) const Note('No run yet.'),
      for (var i = 0; i < runs.length; i++)
        ListTile(
          dense: true,
          contentPadding: EdgeInsets.zero,
          selected: i == _with,
          title: Text('${runs[i]['url']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12), maxLines: 2, overflow: TextOverflow.ellipsis),
          subtitle: Text('${'${runs[i]['at'] ?? ''}'.replaceAll('T', ' ').padRight(16).substring(0, 16)} · ${runs[i]['users']} users · ${((runs[i]['rps'] as num?) ?? 0).toStringAsFixed(1)} req/s · p95 ${_ms((runs[i]['p95'] as num?) ?? 0)} · ${runs[i]['errors']} errors'),
          onTap: () => _loadRuns(i),
        ),
      const Heading('Compared with the selected earlier run'),
      if (compare == null)
        const Note('Run again to compare.')
      else
        TextTable(columns: const ['', 'This run', 'Other', 'Change'], rows: [
          for (final c in compare)
            [
              '${c['label']}',
              ((c['this'] as num?) ?? 0).toStringAsFixed(1),
              ((c['other'] as num?) ?? 0).toStringAsFixed(1),
              '${c['better'] == true ? '✓' : '✗'} ${((c['change'] as num?) ?? 0) >= 0 ? '+' : ''}${((c['change'] as num?) ?? 0).toStringAsFixed(1)}${'${c['label']}'.contains('Errors') ? ' pts' : ' %'} ${c['better'] == true ? 'better' : 'worse'}',
            ],
        ]),
    ]);
  }
}

class _LoadPainter extends CustomPainter {
  _LoadPainter(this.pts, this.nx);
  final List<List<dynamic>> pts;
  final Nx nx;
  @override
  void paint(Canvas canvas, Size size) {
    double v(List<dynamic> p, int k) => (k < p.length ? (p[k] as num?) ?? 0 : 0).toDouble();
    final maxR = pts.fold<double>(1, (a, p) => v(p, 0) > a ? v(p, 0) : a);
    final maxL = pts.fold<double>(1, (a, p) => [v(p, 1), v(p, 2), a].reduce((x, y) => x > y ? x : y));
    final w = size.width, h = size.height;
    double x(int i) => 30 + i * (w - 36) / (pts.length - 1);
    canvas.drawLine(Offset(30, h - 14), Offset(w - 4, h - 14), Paint()..color = nx.line);
    void line(int k, double max, Color c) {
      final path = Path();
      for (var i = 0; i < pts.length; i++) {
        final y = h - 14 - (v(pts[i], k) / max) * (h - 26);
        i == 0 ? path.moveTo(x(i), y) : path.lineTo(x(i), y);
      }
      canvas.drawPath(path, Paint()
        ..color = c
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.8);
    }

    line(0, maxR, nx.accent);
    line(1, maxL, nx.good);
    line(2, maxL, nx.warn);
    final tp = TextPainter(text: TextSpan(text: '${maxR.toStringAsFixed(0)}/s · ${maxL.round()} ms · ${pts.length} s', style: TextStyle(color: nx.muted, fontSize: 10)), textDirection: TextDirection.ltr)..layout();
    tp.paint(canvas, const Offset(30, 0));
  }

  @override
  bool shouldRepaint(_LoadPainter old) => true;
}
