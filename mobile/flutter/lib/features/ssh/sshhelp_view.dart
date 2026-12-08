// SSH Help (the web's sshhelp.js): ready commands and scripts for maintaining servers (bilingual catalogue, your own
// snippets, favourites, recently sent), runbooks with per-server ticks, a visual health report, one command on
// several servers, and an agent CLI that writes a command. A command is typed into the server's open SSH terminal
// WITHOUT Enter (so it is checked before it runs); its {{marks}} are asked first (pre-filled from the server's
// variables); a dangerous command asks once more; a program the server lacks is said before. API: /api/sshhelp/...
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';

import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'ssh_common.dart';

const _page = 30;
const _tabs = [
  ('cmd', 'Commands', 'Perintah'),
  ('rb', 'Runbooks', 'Runbook'),
  ('health', 'Health', 'Kesehatan'),
  ('multi', 'Several servers', 'Banyak server'),
  ('ai', 'AI', 'AI'),
];

// the choices remembered (Prefs; the web keeps them in localStorage)
String get _lastLang => Prefs.str('ssh.helpLang') ?? 'en';
set _lastLang(String v) => Prefs.setStr('ssh.helpLang', v);
String get _lastTab => Prefs.str('ssh.helpTab') ?? 'cmd';
set _lastTab(String v) => Prefs.setStr('ssh.helpTab', v);
String get _lastServer => Prefs.str('ssh.helpServer') ?? '';
set _lastServer(String v) => Prefs.setStr('ssh.helpServer', v);

class SshHelpView extends StatefulWidget {
  const SshHelpView({super.key});
  @override
  State<SshHelpView> createState() => _SshHelpViewState();
}

class _SshHelpViewState extends State<SshHelpView> with AutomaticKeepAliveClientMixin {
  String lang = _lastLang, tab = _lastTab, cat = 'all', query = '', server = _lastServer;
  int limit = _page;
  J? catalog;
  Object? loadError;
  List<J> servers = [];
  final Map<String, J> probes = {};
  final Map<String, String> probeErr = {};
  bool probing = false;
  List<J> history = [];
  String? runbook;
  List<int> ticks = [];
  final Map<String, J> health = {};
  bool healthBusy = false;
  String healthErr = '';
  final Set<String> multiSel = {};
  final TextEditingController multiCmd = TextEditingController();
  bool multiRoot = false;
  String? multiJob;
  J? multiRes;
  // AI
  List<String>? aiAgents;
  int aiAgent = 0;
  final TextEditingController aiReq = TextEditingController();
  String? aiJob;
  J? aiAnswer;
  String aiErr = '';
  String aiAsked = '';

  Timer? _serversTimer, _multiTimer, _aiTimer;

  @override
  bool get wantKeepAlive => true;

  String tr(String en, String id) => lang == 'id' ? id : en;
  String T(dynamic t) {
    final m = asMap(t);
    if (m.isEmpty) return t is String ? t : '';
    final idt = str(m['id']).trim();
    return lang == 'id' && idt.isNotEmpty ? idt : (str(m['en']).isNotEmpty ? str(m['en']) : idt);
  }

  J? get srv => servers.where((s) => s['id'] == server).firstOrNull;
  J? get probe => probes[server] ?? (srv?['probe'] is Map ? asMap(srv!['probe']) : null);
  String get family => str(probe?['family']).isEmpty ? 'unknown' : str(probe!['family']);
  List<J> get snippets => asList(catalog?['snippets']);

  @override
  void initState() {
    super.initState();
    _loadAll();
    _serversTimer = Timer.periodic(const Duration(seconds: 5), (_) {
      if (mounted && AppState.instance.foreground && TickerMode.valuesOf(context).enabled && ModalRoute.of(context)?.isCurrent == true) {
        _loadServers();
      }
    });
  }

  @override
  void dispose() {
    _serversTimer?.cancel();
    _multiTimer?.cancel();
    _aiTimer?.cancel();
    multiCmd.dispose();
    aiReq.dispose();
    super.dispose();
  }

  Future<void> _loadAll() async {
    final api = apiOf(context);
    try {
      final r = await Future.wait([api.get('/api/sshhelp/catalog'), api.get('/api/sshhelp/servers')]);
      catalog = asMap(r[0]);
      servers = asList(asMap(r[1])['servers']);
      for (final s in servers) {
        if (s['probe'] is Map && !probes.containsKey(s['id'])) probes[str(s['id'])] = asMap(s['probe']);
      }
      if (!servers.any((s) => s['id'] == server)) {
        server = str((servers.where((s) => s['live'] == true).firstOrNull ?? servers.firstOrNull)?['id']);
      }
      loadError = null;
      if (mounted) setState(() {});
      if (server.isNotEmpty && !probes.containsKey(server)) _probe(false);
      if (tab == 'cmd' && cat == 'recent') _loadHistory();
      if (tab == 'ai' && aiAgents == null) _loadAgents();
    } catch (e) {
      if (mounted) setState(() => loadError = e);
    }
  }

  Future<void> _loadServers() async {
    try {
      final r = asMap(await apiOf(context).get('/api/sshhelp/servers'));
      if (mounted) setState(() => servers = asList(r['servers']));
    } catch (_) {}
  }

  Future<void> _reloadCatalog() async {
    final c = asMap(await apiOf(context).get('/api/sshhelp/catalog'));
    if (mounted) setState(() => catalog = c);
  }

  Future<void> _probe(bool force) async {
    final id = server;
    if (id.isEmpty || probing) return;
    setState(() => probing = true);
    try {
      probes[id] = asMap(await apiOf(context).post('/api/sshhelp/probe/${Uri.encodeComponent(id)}', {'force': force}));
      probeErr.remove(id);
    } catch (e) {
      final m = '$e'.split('\n').first;
      probeErr[id] = m.length > 140 ? m.substring(0, 140) : m;
    }
    if (mounted) setState(() => probing = false);
  }

  Future<void> _loadHistory() async {
    try {
      final r = asMap(await apiOf(context).get('/api/sshhelp/history'));
      if (mounted) setState(() => history = asList(r['history']));
    } catch (_) {}
  }

  void _setServer(String id) {
    setState(() => server = _lastServer = id);
    if (id.isNotEmpty && !probes.containsKey(id)) _probe(false);
    if (tab == 'rb' && runbook != null) _openRunbook(runbook);
  }

  void _setTab(String t) {
    setState(() => tab = _lastTab = t);
    if (t == 'cmd' && cat == 'recent') _loadHistory();
    if (t == 'ai' && aiAgents == null) _loadAgents();
  }

  // ---------------------------------------------------------------- sending

  List<J> _variants(J s) {
    final v = asMap(s['variants']);
    final f = v[family];
    return asList(f ?? v['unknown']);
  }

  /// Asks the {{marks}} of a command line (pre-filled from the server's variables); null when cancelled.
  Future<String?> _askParams(J s, J v, String action) async {
    final marks = asStrings(v['marks']);
    final cmd = str(v['cmd']);
    if (marks.isEmpty) return cmd;
    var vars = <String, dynamic>{};
    if (server.isNotEmpty) {
      try {
        vars = asMap(asMap(await apiOf(context).get('/api/sshhelp/vars/${Uri.encodeComponent(server)}'))['vars']);
      } catch (_) {}
    }
    if (!mounted) return null;
    final params = asList(s['params']);
    final ctrls = {
      for (final m in marks) m: TextEditingController(text: str(vars[m] ?? params.where((p) => p['name'] == m).firstOrNull?['default'] ?? '')),
    };
    var remember = false;
    final ok = await showForm<bool>(context, title: T(s['title']).isEmpty ? tr('Parameters', 'Parameter') : T(s['title']), builder: (ctx) {
      return StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          MonoBlock(cmd, maxHeight: 160),
          const Gap(10),
          for (final m in marks)
            Padding(
              padding: const EdgeInsets.only(bottom: 10),
              child: TextField(
                controller: ctrls[m],
                autocorrect: false,
                decoration: InputDecoration(
                  labelText: () {
                    final p = params.where((x) => x['name'] == m).firstOrNull;
                    final l = p == null ? '' : T(p['label']);
                    return '${l.isEmpty ? m.replaceAll('_', ' ') : l}  {{$m}}';
                  }(),
                ),
              ),
            ),
          if (server.isNotEmpty)
            CheckboxListTile(
              value: remember,
              contentPadding: EdgeInsets.zero,
              controlAffinity: ListTileControlAffinity.leading,
              title: Text(tr('Remember these values for this server', 'Ingat nilai ini untuk server ini')),
              onChanged: (x) => set(() => remember = x ?? false),
            ),
          OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
            TextButton(onPressed: () => Navigator.pop(ctx), child: Text(tr('Cancel', 'Batal'))),
            FilledButton(onPressed: () => Navigator.pop(ctx, true), child: Text(action)),
          ]),
        ]);
      });
    });
    if (ok != true) return null;
    var out = cmd;
    final values = <String, String>{};
    for (final m in marks) {
      values[m] = ctrls[m]!.text;
      if (values[m]!.isNotEmpty) out = out.split('{{$m}}').join(values[m]!);
    }
    if (remember && server.isNotEmpty && mounted) {
      final next = {...vars};
      values.forEach((k, x) {
        if (x.isNotEmpty) next[k] = x;
      });
      run(context, () => apiOf(context).put('/api/sshhelp/vars/${Uri.encodeComponent(server)}', {'vars': next}));
    }
    return out;
  }

  Future<void> _send(J s, J v) async {
    if (server.isEmpty) {
      toast(context, tr('Pick a server first.', 'Pilih server dulu.'), error: true);
      return;
    }
    final cmd = await _askParams(s, v, tr('Send', 'Kirim'));
    if (cmd == null || !mounted) return;
    final api = apiOf(context);
    try {
      final c = asMap(await api.post('/api/sshhelp/check', {'server': server, 'cmd': cmd, 'needs': asStrings(s['needs']), 'sudo': s['sudo'] == true, 'danger': s['danger'] == true}));
      final problems = asStrings(c['problems']);
      if (!mounted) return;
      if (problems.isNotEmpty &&
          !await confirm(context, tr('Send anyway?', 'Tetap kirim?'),
              message: '${tr('This server seems to lack what the command needs:', 'Server ini sepertinya tidak punya yang dibutuhkan perintah ini:')}\n\n${problems.join(', ')}', ok: tr('Send', 'Kirim'))) {
        return;
      }
      if (!mounted) return;
      if (c['dangerous'] == true &&
          !await confirm(context, tr('A dangerous command', 'Perintah berbahaya'),
              message:
                  '${tr('It can change or remove things on the server.', 'Perintah ini bisa mengubah atau menghapus sesuatu di server.')}\n\n$cmd\n\n${tr('It is typed into the terminal without Enter: you still press Enter yourself.', 'Perintah diketik ke terminal tanpa Enter: Anda tetap menekan Enter sendiri.')}',
              ok: tr('Type it', 'Ketik'),
              danger: true)) {
        return;
      }
      await api.post('/api/sshhelp/send', {'server': server, 'cmd': cmd, 'title': T(s['title'])});
      if (mounted) {
        toast(context, tr('Typed into the terminal of the SSH page: check it, then press Enter there.', 'Sudah diketik ke terminal di halaman SSH: periksa, lalu tekan Enter di sana.'));
      }
      _loadHistory();
    } catch (e) {
      if (!mounted) return;
      copyText(context, cmd);
      final go = await confirm(context, tr('Not sent', 'Tidak terkirim'),
          message:
              '$e\n\n${tr('The command was copied: paste it in a terminal yourself, or open the server in the SSH menu and send it again.', 'Perintah sudah disalin: tempel sendiri di terminal, atau buka server di menu SSH lalu kirim lagi.')}',
          ok: tr('Open the servers', 'Buka server'));
      if (go && mounted) DefaultTabController.maybeOf(context)?.animateTo(0);
    }
  }

  Future<void> _copy(J s, J v) async {
    final cmd = await _askParams(s, v, tr('Copy', 'Salin'));
    if (cmd != null && mounted) copyText(context, cmd);
  }

  Future<void> _toMulti(J s, J v) async {
    final cmd = await _askParams(s, v, tr('Next', 'Lanjut'));
    if (cmd == null || !mounted) return;
    setState(() {
      multiCmd.text = cmd;
      if (server.isNotEmpty) multiSel.add(server);
    });
    _setTab('multi');
  }

  Future<void> _toggleFav(String id) async {
    final r = await run(context, () => apiOf(context).post('/api/sshhelp/favorites', {'id': id}));
    if (r != null && mounted) setState(() => catalog!['favorites'] = asStrings(asMap(r)['favorites']));
  }

  // ---------------------------------------------------------------- snippets

  Future<void> _editSnippet(J? existing) async {
    final s = existing ?? <String, dynamic>{'title': {'en': '', 'id': ''}, 'desc': {'en': '', 'id': ''}, 'cat': 'mine', 'cmd': ''};
    final cats = [('mine', tr('My snippets', 'Perintah saya')), for (final c in asList(catalog?['categories'])) (str(c['key']), T(c['title']))];
    final c = {
      'ten': TextEditingController(text: str(asMap(s['title'])['en'])),
      'tid': TextEditingController(text: str(asMap(s['title'])['id'])),
      'den': TextEditingController(text: str(asMap(s['desc'])['en'])),
      'did': TextEditingController(text: str(asMap(s['desc'])['id'])),
      'needs': TextEditingController(text: asStrings(s['needs']).join(' ')),
      'cmd': TextEditingController(text: str(s['cmd'])),
      'debian': TextEditingController(text: str(s['debian'])),
      'rhel': TextEditingController(text: str(s['rhel'])),
      'tags': TextEditingController(text: asStrings(s['tags']).join(' ')),
    };
    var catV = cats.any((x) => x.$1 == s['cat']) ? str(s['cat']) : 'mine';
    var danger = s['danger'] == true, sudo = s['sudo'] == true;
    final isCustom = existing?['custom'] == true;
    final ok = await showForm<bool>(context, title: isCustom ? tr('Edit snippet', 'Ubah perintah') : tr('New snippet', 'Perintah baru'), builder: (ctx) {
      Widget f(String k, String label, {int lines = 1, bool code = false, String? hint}) => Padding(
            padding: const EdgeInsets.only(bottom: 10),
            child: TextField(
              controller: c[k],
              minLines: lines,
              maxLines: lines == 1 ? 1 : lines + 4,
              autocorrect: !code,
              style: code ? const TextStyle(fontFamily: mono, fontSize: 13) : null,
              decoration: InputDecoration(labelText: label, hintText: hint),
            ),
          );
      return StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          f('ten', tr('Title (English)', 'Judul (Inggris)')),
          f('tid', tr('Title (Indonesian)', 'Judul (Indonesia)')),
          f('den', tr('Description (English)', 'Keterangan (Inggris)')),
          f('did', tr('Description (Indonesian)', 'Keterangan (Indonesia)')),
          Padding(
            padding: const EdgeInsets.only(bottom: 10),
            child: DropdownButtonFormField<String>(
              initialValue: catV,
              isExpanded: true,
              decoration: InputDecoration(labelText: tr('Category', 'Kategori')),
              items: [for (final x in cats) DropdownMenuItem(value: x.$1, child: Text(x.$2, overflow: TextOverflow.ellipsis))],
              onChanged: (v) => set(() => catV = v ?? 'mine'),
            ),
          ),
          f('needs', tr('Programs it needs', 'Program yang dibutuhkan'), hint: 'docker jq', code: true),
          f('cmd', '${tr('Command (all distros)', 'Perintah (semua distro)')}  {{name}} = ${tr('a parameter', 'parameter')}', lines: 4, code: true),
          f('debian', tr('Debian / Ubuntu only', 'Khusus Debian / Ubuntu'), lines: 2, code: true),
          f('rhel', tr('RHEL / Rocky / Alma only', 'Khusus RHEL / Rocky / Alma'), lines: 2, code: true),
          f('tags', tr('Tags', 'Tag')),
          CheckboxListTile(
            value: danger,
            contentPadding: EdgeInsets.zero,
            controlAffinity: ListTileControlAffinity.leading,
            title: Text(tr('Dangerous (ask before sending)', 'Berbahaya (tanya sebelum kirim)')),
            onChanged: (v) => set(() => danger = v ?? false),
          ),
          CheckboxListTile(
            value: sudo,
            contentPadding: EdgeInsets.zero,
            controlAffinity: ListTileControlAffinity.leading,
            title: Text(tr('Needs root', 'Perlu root')),
            onChanged: (v) => set(() => sudo = v ?? false),
          ),
          OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
            TextButton(onPressed: () => Navigator.pop(ctx), child: Text(tr('Cancel', 'Batal'))),
            FilledButton(onPressed: () => Navigator.pop(ctx, true), child: Text(tr('Save', 'Simpan'))),
          ]),
        ]);
      });
    });
    if (ok != true || !mounted) return;
    List<String> words(String t) => t.split(RegExp(r'[\s,]+')).where((x) => x.isNotEmpty).toList();
    final body = <String, dynamic>{
      if (isCustom) 'id': existing!['id'],
      if (isCustom) 'params': existing!['params'] ?? [],
      'title': {'en': c['ten']!.text, 'id': c['tid']!.text},
      'desc': {'en': c['den']!.text, 'id': c['did']!.text},
      'cat': catV,
      'cmd': c['cmd']!.text,
      'debian': c['debian']!.text,
      'rhel': c['rhel']!.text,
      'danger': danger,
      'sudo': sudo,
      'needs': words(c['needs']!.text),
      'tags': words(c['tags']!.text),
    };
    final r = await run(context, () async {
      await apiOf(context).post('/api/sshhelp/snippets', body);
      await _reloadCatalog();
      return true;
    }, done: tr('Saved', 'Tersimpan'));
    if (r == true && mounted) setState(() {});
  }

  void _dupSnippet(J s) {
    final title = asMap(s['title']);
    _editSnippet({
      ...s,
      'id': '',
      'custom': false,
      'title': {'en': '${title['en']} (copy)', 'id': str(title['id']).isEmpty ? '' : '${title['id']} (salinan)'},
      'cat': s['custom'] == true ? s['cat'] : 'mine',
    });
  }

  Future<void> _deleteSnippet(J s) async {
    if (!await confirm(context, tr('Delete the snippet', 'Hapus perintah'), message: T(s['title']), ok: tr('Delete', 'Hapus'), danger: true)) return;
    if (!mounted) return;
    await run(context, () async {
      await apiOf(context).delete('/api/sshhelp/snippets/${Uri.encodeComponent(str(s['id']))}');
      await _reloadCatalog();
    });
  }

  Future<void> _export() async {
    final r = await run(context, () => apiOf(context).bytes('/api/sshhelp/export'));
    if (r != null && mounted) await saveBytesFile(context, 'neximus-ssh-snippets.json', r, mime: 'application/json');
  }

  Future<void> _import() async {
    final text = await pickTextFile();
    if (text == null || !mounted) return;
    final r = await run(context, () => apiOf(context).post('/api/sshhelp/import', {'text': text}));
    if (r == null || !mounted) return;
    toast(context, '${asMap(r)['imported']} ${tr('snippet(s) imported', 'perintah diimpor')}');
    await _reloadCatalog();
  }

  Future<void> _varsDialog() async {
    if (server.isEmpty) {
      toast(context, tr('Pick a server first.', 'Pilih server dulu.'), error: true);
      return;
    }
    final r = await run(context, () => apiOf(context).get('/api/sshhelp/vars/${Uri.encodeComponent(server)}'));
    if (r == null || !mounted) return;
    final vars = asMap(asMap(r)['vars']);
    final text = await prompt(context, '${tr('Variables of', 'Variabel')} ${srv?['name'] ?? ''}',
        initial: vars.entries.map((e) => '${e.key}=${e.value}').join('\n'),
        hint: tr('One per line: name=value. They fill the {{name}} marks of the commands for this server.', 'Satu per baris: nama=nilai. Mengisi tanda {{nama}} pada perintah untuk server ini.'),
        multiline: true,
        ok: tr('Save', 'Simpan'));
    if (text == null || !mounted) return;
    final next = <String, String>{};
    for (final line in text.split('\n')) {
      final i = line.indexOf('=');
      if (i > 0) next[line.substring(0, i).trim()] = line.substring(i + 1);
    }
    await run(context, () => apiOf(context).put('/api/sshhelp/vars/${Uri.encodeComponent(server)}', {'vars': next}), done: tr('Saved', 'Tersimpan'));
  }

  // ---------------------------------------------------------------- runbooks

  Future<void> _openRunbook(String? id) async {
    setState(() {
      runbook = id;
      ticks = [];
    });
    if (id != null && server.isNotEmpty) {
      try {
        final r = asMap(await apiOf(context).get('/api/sshhelp/runbooks/${Uri.encodeComponent(server)}/${Uri.encodeComponent(id)}'));
        if (mounted) setState(() => ticks = (r['done'] as List? ?? []).map((e) => (e as num).toInt()).toList());
      } catch (_) {}
    }
  }

  void _tick(int i, bool on) {
    final set = {...ticks};
    on ? set.add(i) : set.remove(i);
    setState(() => ticks = set.toList()..sort());
    if (server.isNotEmpty && runbook != null) {
      run(context, () => apiOf(context).put('/api/sshhelp/runbooks/${Uri.encodeComponent(server)}/${Uri.encodeComponent(runbook!)}', {'done': ticks}));
    }
  }

  Future<void> _resetRunbook() async {
    setState(() => ticks = []);
    if (server.isNotEmpty && runbook != null) {
      await run(context, () => apiOf(context).delete('/api/sshhelp/runbooks/${Uri.encodeComponent(server)}/${Uri.encodeComponent(runbook!)}'));
    }
  }

  // ---------------------------------------------------------------- health / multi / ai

  Future<void> _runHealth() async {
    final id = server;
    if (id.isEmpty) return;
    setState(() {
      healthBusy = true;
      healthErr = '';
    });
    try {
      health[id] = asMap(await apiOf(context).post('/api/sshhelp/health/${Uri.encodeComponent(id)}', null, {'lang': lang}));
    } catch (e) {
      healthErr = '$e';
    }
    if (mounted) setState(() => healthBusy = false);
  }

  Future<void> _runMulti() async {
    final cmd = multiCmd.text.trim();
    if (cmd.isEmpty) {
      toast(context, tr('Write the command first.', 'Tulis perintahnya dulu.'), error: true);
      return;
    }
    if (multiSel.isEmpty) {
      toast(context, tr('Tick at least one server.', 'Centang minimal satu server.'), error: true);
      return;
    }
    final api = apiOf(context);
    try {
      final c = asMap(await api.post('/api/sshhelp/check', {'server': '', 'cmd': cmd, 'needs': [], 'sudo': false, 'danger': false}));
      final names = servers.where((s) => multiSel.contains(s['id'])).map((s) => s['name']).join(', ');
      if (!mounted) return;
      if (c['dangerous'] == true &&
          !await confirm(context, tr('Run a dangerous command?', 'Jalankan perintah berbahaya?'),
              message: '${tr('This command can change or remove things:', 'Perintah ini bisa mengubah atau menghapus sesuatu:')}\n\n$cmd\n\n${tr('On', 'Di')}: $names',
              ok: tr('Run', 'Jalankan'),
              danger: true)) {
        return;
      }
      final r = asMap(await api.post('/api/sshhelp/multi', {'servers': multiSel.toList(), 'cmd': cmd, 'root': multiRoot}));
      setState(() {
        multiJob = str(r['job']);
        multiRes = {'cmd': cmd, 'rows': []};
      });
      _pollMulti();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _pollMulti() async {
    _multiTimer?.cancel();
    final job = multiJob;
    if (job == null || !mounted) return;
    try {
      final r = asMap(await apiOf(context).get('/api/sshhelp/multi/$job'));
      multiRes = r;
      if (r['done'] == true) multiJob = null;
    } catch (e) {
      multiJob = null;
      if (mounted) toast(context, '$e', error: true);
    }
    if (!mounted) return;
    setState(() {});
    if (multiJob != null) _multiTimer = Timer(const Duration(milliseconds: 1200), _pollMulti);
  }

  String _multiText() {
    final r = multiRes!;
    return '\$ ${r['cmd']}\n${asList(r['rows']).map((x) => '\n## ${x['name']}\n${x['running'] == true ? '(running)' : x['error'] != null ? '(${x['error']})' : '(exit ${x['code']})\n${str(x['output']).trimRight()}'}').join('\n')}';
  }

  Future<void> _loadAgents() async {
    try {
      final r = asMap(await apiOf(context).get('/api/sshhelp/ai'));
      if (mounted) setState(() => aiAgents = asStrings(r['agents']));
    } catch (e) {
      if (mounted) setState(() => (aiAgents = [], aiErr = '$e'));
    }
  }

  Future<void> _runAi() async {
    final req = aiReq.text.trim();
    if (req.isEmpty) {
      setState(() => aiErr = tr('Describe what the command should do first.', 'Tulis dulu apa yang harus dilakukan perintahnya.'));
      return;
    }
    setState(() {
      aiErr = '';
      aiAnswer = null;
      aiAsked = req;
    });
    try {
      final r = asMap(await apiOf(context).post('/api/sshhelp/ai', {'agent': aiAgents![aiAgent], 'request': req, 'server': server, 'lang': lang}));
      setState(() => aiJob = str(r['job']));
      _pollAi();
    } catch (e) {
      if (mounted) setState(() => aiErr = '$e');
    }
  }

  Future<void> _pollAi() async {
    _aiTimer?.cancel();
    final job = aiJob;
    if (job == null || !mounted) return;
    try {
      final r = asMap(await apiOf(context).get('/api/sshhelp/ai/$job'));
      if (r['running'] != true) {
        aiJob = null;
        if (r['answer'] != null) {
          aiAnswer = asMap(r['answer']);
        } else {
          aiErr = str(r['error']);
        }
      }
    } catch (e) {
      aiJob = null;
      aiErr = '$e';
    }
    if (!mounted) return;
    setState(() {});
    if (aiJob != null) _aiTimer = Timer(const Duration(milliseconds: 1500), _pollAi);
  }

  Future<void> _stopAi() async {
    final job = aiJob;
    if (job == null) return;
    _aiTimer?.cancel();
    await run(context, () => apiOf(context).delete('/api/sshhelp/ai/$job'));
    if (mounted) setState(() => aiJob = null);
  }

  // ---------------------------------------------------------------- views

  Widget _bar() {
    final nx = Nx.of(context);
    final p = probe;
    final s = srv;
    final chips = <Widget>[];
    if (probing) {
      chips.add(Text(tr('probing…', 'memeriksa…'), style: TextStyle(color: nx.muted)));
    } else if (probeErr[server] != null) {
      chips.add(StatusChip('✗ ${probeErr[server]!.length > 60 ? probeErr[server]!.substring(0, 60) : probeErr[server]!}', color: nx.bad));
      chips.add(TextButton(onPressed: () => _probe(true), child: Text(tr('Retry', 'Ulangi'))));
    } else if (p != null) {
      final fam = str(p['familyLabel']).isNotEmpty ? str(p['familyLabel']) : (str(p['pretty']).isNotEmpty ? str(p['pretty']) : 'Linux');
      chips.add(StatusChip(fam, color: nx.good));
      final who = p['root'] == true
          ? ' · root'
          : p['sudoNoPass'] == true
              ? ' · sudo'
              : p['sudo'] == true
                  ? ' · sudo (password)'
                  : ' · no sudo';
      chips.add(Chip2('${p['user']}$who'));
      chips.add(IconButton(visualDensity: VisualDensity.compact, tooltip: tr('Probe again', 'Periksa lagi'), icon: const Icon(Icons.refresh, size: 18), onPressed: () => _probe(true)));
    }
    if (s != null && s['live'] != true) chips.add(StatusChip(tr('terminal not open', 'terminal belum dibuka'), color: nx.warn));
    return Material(
      color: nx.surface,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 8, 4),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            Expanded(
              child: DropdownButtonFormField<String>(
                initialValue: servers.any((x) => x['id'] == server) ? server : null,
                isExpanded: true,
                decoration: InputDecoration(labelText: tr('Server (commands go to its SSH terminal)', 'Server (perintah ke terminal SSH-nya)')),
                hint: Text(servers.isEmpty ? tr('No SSH server: add one in Servers', 'Belum ada server SSH: tambahkan di Servers') : tr('Pick a server', 'Pilih server')),
                items: [
                  for (final x in servers)
                    DropdownMenuItem(value: str(x['id']), child: Text('${x['live'] == true ? '● ' : ''}${x['name']} (${x['target']})', overflow: TextOverflow.ellipsis)),
                ],
                onChanged: (v) => v == null ? null : _setServer(v),
              ),
            ),
            IconButton(tooltip: tr('Variables of this server', 'Variabel server ini'), icon: const Icon(Icons.data_object), onPressed: _varsDialog),
            TextButton(
              onPressed: () => setState(() => lang = _lastLang = lang == 'en' ? 'id' : 'en'),
              child: Text(lang == 'id' ? 'ID' : 'EN'),
            ),
          ]),
          if (chips.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 6), child: Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: chips)),
          const Gap(6),
          SizedBox(
            height: 40,
            child: ListView(scrollDirection: Axis.horizontal, children: [
              for (final t in _tabs)
                Padding(
                  padding: const EdgeInsets.only(right: 6),
                  child: ChoiceChip(label: Text(tr(t.$2, t.$3)), selected: tab == t.$1, onSelected: (_) => _setTab(t.$1)),
                ),
            ]),
          ),
        ]),
      ),
    );
  }

  /// A command card (a snippet, a runbook step's command, the history, the AI's answer).
  Widget _card(J s, {bool listed = false, bool fav = false}) {
    final nx = Nx.of(context);
    final vars = _variants(s);
    final p = probe;
    final needs = asStrings(s['needs']);
    final missing = p == null ? <String>[] : needs.where((n) => asStrings(p['asked']).contains(n) && !asStrings(p['has']).contains(n)).toList();
    final explain = asList(s['explain']);
    final desc = T(s['desc']);
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 10, 8, 10),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Expanded(
              child: Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                Text(T(s['title']), style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 14.5)),
                if (s['danger'] == true) StatusChip(tr('dangerous', 'berbahaya'), color: nx.bad),
                if (s['sudo'] == true) const Chip2('root'),
                if (s['custom'] == true) Chip2(tr('mine', 'saya')),
                if (missing.isNotEmpty) StatusChip('${tr('missing', 'kurang')}: ${missing.join(', ')}', color: nx.warn),
              ]),
            ),
            if (listed)
              IconButton(
                tooltip: tr('Favourite', 'Favorit'),
                icon: Icon(fav ? Icons.star : Icons.star_border, color: fav ? nx.warn : null),
                onPressed: () => _toggleFav(str(s['id'])),
              ),
          ]),
          if (desc.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 2), child: Text(desc, style: TextStyle(color: nx.text2, fontSize: 13))),
          for (final v in vars)
            CmdBox(str(v['cmd']), label: str(v['label']), actions: [
              FilledButton.tonal(onPressed: () => _send(s, v), child: Text(tr('Send to terminal', 'Kirim ke terminal'))),
              OutlinedButton(onPressed: () => _copy(s, v), child: Text(tr('Copy', 'Salin'))),
              if (listed) TextButton(onPressed: () => _toMulti(s, v), child: Text(tr('Several servers', 'Banyak server'))),
            ]),
          if (explain.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                for (final x in explain)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 2),
                    child: Text.rich(TextSpan(children: [
                      TextSpan(text: str(x['part']), style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.accent2)),
                      TextSpan(text: '  ${lang == 'id' && str(x['id']).isNotEmpty ? x['id'] : (str(x['en']).isNotEmpty ? x['en'] : x['id'])}', style: TextStyle(fontSize: 12.5, color: nx.text2)),
                    ])),
                  ),
              ]),
            ),
          if (listed)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Wrap(spacing: 4, children: [
                if (s['custom'] == true) ...[
                  TextButton(onPressed: () => _editSnippet(s), child: Text(tr('Edit', 'Ubah'))),
                  TextButton(onPressed: () => _dupSnippet(s), child: Text(tr('Duplicate', 'Duplikat'))),
                  TextButton(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: () => _deleteSnippet(s), child: Text(tr('Delete', 'Hapus'))),
                ] else
                  TextButton(onPressed: () => _dupSnippet(s), child: Text(tr('Copy to my snippets', 'Salin ke perintah saya'))),
              ]),
            ),
        ]),
      ),
    );
  }

  Widget _commands() {
    final nx = Nx.of(context);
    final c = catalog!;
    final fav = asStrings(c['favorites']).toSet();
    final all = snippets;
    final categories = asList(c['categories']);
    final counts = <String, int>{
      'all': all.length,
      'fav': all.where((s) => fav.contains(s['id'])).length,
      'mine': all.where((s) => s['custom'] == true).length,
      for (final k in categories) str(k['key']): all.where((s) => s['cat'] == k['key']).length,
    };
    final cats = [
      ('all', tr('All', 'Semua')),
      ('fav', '★ ${tr('Favourites', 'Favorit')}'),
      ('recent', tr('Recently sent', 'Terakhir dikirim')),
      ('mine', tr('My snippets', 'Perintah saya')),
      for (final k in categories) (str(k['key']), T(k['title'])),
    ];
    List<J>? list;
    if (cat != 'recent') {
      list = all.where((s) => cat == 'all' ? true : cat == 'fav' ? fav.contains(s['id']) : cat == 'mine' ? s['custom'] == true : s['cat'] == cat).toList();
      final q = query.toLowerCase().split(RegExp(r'\s+')).where((w) => w.isNotEmpty).toList();
      if (q.isNotEmpty) {
        list = list.where((s) {
          final t = asMap(s['title']), d = asMap(s['desc']);
          final hay = '${t['en']} ${t['id']} ${d['en']} ${d['id']} ${s['cmd']} ${s['debian'] ?? ''} ${s['rhel'] ?? ''} ${asStrings(s['tags']).join(' ')} ${s['cat']}'.toLowerCase();
          return q.every(hay.contains);
        }).toList();
      }
    }
    void pickCat(String k) {
      setState(() {
        cat = k;
        limit = _page;
      });
      if (k == 'recent') _loadHistory();
    }

    final head = <Widget>[
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
        child: DropdownButtonFormField<String>(
          initialValue: cat,
          isExpanded: true,
          decoration: InputDecoration(labelText: tr('Category', 'Kategori')),
          items: [for (final x in cats) DropdownMenuItem(value: x.$1, child: Text('${x.$2}${counts[x.$1] != null ? ' (${counts[x.$1]})' : ''}', overflow: TextOverflow.ellipsis))],
          onChanged: (v) => pickCat(v ?? 'all'),
        ),
      ),
      if (cat != 'recent')
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
          child: SearchField(hint: tr('Search commands…', 'Cari perintah…'), onChanged: (v) => setState(() => (query = v, limit = _page))),
        ),
      Padding(
        padding: const EdgeInsets.fromLTRB(8, 4, 8, 0),
        child: Wrap(spacing: 4, children: [
          TextButton.icon(onPressed: () => _editSnippet(null), icon: const Icon(Icons.add, size: 18), label: Text(cat == 'mine' ? tr('New snippet', 'Perintah baru') : tr('My snippet', 'Perintah saya'))),
          if (cat == 'mine') ...[
            TextButton.icon(onPressed: _import, icon: const Icon(Icons.file_open_outlined, size: 18), label: Text(tr('Import…', 'Impor…'))),
            TextButton.icon(onPressed: _export, icon: const Icon(Icons.download_outlined, size: 18), label: Text(tr('Export', 'Ekspor'))),
          ],
        ]),
      ),
    ];
    final List<Widget Function()> rows;
    if (list == null) {
      rows = history.isEmpty
          ? [() => Padding(padding: const EdgeInsets.all(24), child: Text(tr('Nothing sent yet.', 'Belum ada yang dikirim.'), textAlign: TextAlign.center, style: TextStyle(color: nx.muted)))]
          : [
              for (final h in history)
                () => _card({
                      'title': {'en': str(h['title']).isEmpty ? str(h['cmd']).split('\n').first : h['title'], 'id': h['title']},
                      'desc': {'en': '${h['serverName']} · ${ago(h['at'])}', 'id': '${h['serverName']} · ${ago(h['at'])}'},
                      'variants': {
                        'unknown': [
                          {'label': '', 'cmd': h['cmd'], 'marks': []},
                        ],
                      },
                    }),
            ];
    } else if (list.isEmpty) {
      rows = [() => Padding(padding: const EdgeInsets.all(24), child: Text(tr('Nothing matches.', 'Tidak ada yang cocok.'), textAlign: TextAlign.center, style: TextStyle(color: nx.muted)))];
    } else {
      final shown = list.take(limit).toList();
      rows = [
        for (final s in shown) () => _card(s, listed: true, fav: fav.contains(s['id'])),
        if (list.length > limit)
          () => Padding(
                padding: const EdgeInsets.all(12),
                child: OutlinedButton(onPressed: () => setState(() => limit += _page), child: Text('${tr('Show more', 'Tampilkan lagi')} (${list!.length - limit})')),
              ),
      ];
    }
    return ListView.builder(
      padding: const EdgeInsets.only(bottom: 24),
      itemCount: head.length + rows.length,
      itemBuilder: (_, i) => i < head.length ? head[i] : MaxWidth(child: rows[i - head.length]()),
    );
  }

  Widget _runbooks() {
    final nx = Nx.of(context);
    final rbs = asList(catalog!['runbooks']);
    final rb = rbs.where((r) => r['id'] == runbook).firstOrNull;
    if (rb == null) {
      return ListView(padding: const EdgeInsets.only(bottom: 24), children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
          child: Text(tr('Step-by-step guides for common jobs: tick the steps as you go (kept per server).', 'Panduan langkah demi langkah untuk pekerjaan umum: centang langkah yang sudah dikerjakan (disimpan per server).'),
              style: TextStyle(color: nx.text2)),
        ),
        AdaptiveGrid(minItemWidth: 300, children: [
          for (final r in rbs)
            Card(
              margin: EdgeInsets.zero,
              child: InkWell(
                borderRadius: BorderRadius.circular(12),
                onTap: () => _openRunbook(str(r['id'])),
                child: Padding(
                  padding: const EdgeInsets.all(12),
                  child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                    Text(T(r['title']), style: const TextStyle(fontWeight: FontWeight.w600)),
                    const Gap(4),
                    Text(T(r['desc']), style: TextStyle(color: nx.text2, fontSize: 13)),
                    const Gap(4),
                    Text('${asList(r['steps']).length} ${tr('steps', 'langkah')}', style: TextStyle(color: nx.muted, fontSize: 12)),
                  ]),
                ),
              ),
            ),
        ]),
      ]);
    }
    final steps = asList(rb['steps']);
    final done = ticks.toSet();
    return ListView.builder(
      padding: const EdgeInsets.only(bottom: 24),
      itemCount: steps.length + 1,
      itemBuilder: (_, i) {
        if (i == 0) {
          return Padding(
            padding: const EdgeInsets.fromLTRB(8, 8, 8, 4),
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 6, children: [
                TextButton.icon(onPressed: () => _openRunbook(null), icon: const Icon(Icons.arrow_back, size: 18), label: Text(tr('All runbooks', 'Semua runbook'))),
                Text('${done.length}/${steps.length}', style: TextStyle(color: nx.muted)),
                TextButton(onPressed: _resetRunbook, child: Text(tr('Start over', 'Mulai lagi'))),
              ]),
              Padding(padding: const EdgeInsets.symmetric(horizontal: 8), child: Text(T(rb['title']), style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600))),
              Padding(padding: const EdgeInsets.fromLTRB(8, 4, 8, 0), child: Text(T(rb['desc']), style: TextStyle(color: nx.text2))),
            ]),
          );
        }
        final idx = i - 1;
        final step = steps[idx];
        final s = {...step, 'id': 'rb:${rb['id']}:$idx', 'desc': step['text']};
        final text = T(step['text']);
        final read = T(step['read']);
        return MaxWidth(
          child: Card(
            child: Padding(
              padding: const EdgeInsets.fromLTRB(4, 4, 10, 10),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                CheckboxListTile(
                  value: done.contains(idx),
                  contentPadding: EdgeInsets.zero,
                  controlAffinity: ListTileControlAffinity.leading,
                  title: Text('${idx + 1}. ${T(step['title'])}',
                      style: TextStyle(fontWeight: FontWeight.w600, decoration: done.contains(idx) ? TextDecoration.lineThrough : null, color: done.contains(idx) ? nx.muted : nx.text)),
                  onChanged: (v) => _tick(idx, v ?? false),
                ),
                Padding(
                  padding: const EdgeInsets.only(left: 12),
                  child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                    if (text.isNotEmpty) MarkdownBody(data: text, selectable: true),
                    if (step['hasCommand'] == true)
                      for (final v in _variants(s))
                        CmdBox(str(v['cmd']), label: str(v['label']), actions: [
                          FilledButton.tonal(onPressed: () => _send(s, v), child: Text(tr('Send to terminal', 'Kirim ke terminal'))),
                          OutlinedButton(onPressed: () => _copy(s, v), child: Text(tr('Copy', 'Salin'))),
                        ]),
                    if (read.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 6), child: Text(read, style: TextStyle(color: nx.muted, fontSize: 12.5))),
                  ]),
                ),
              ]),
            ),
          ),
        );
      },
    );
  }

  Widget _health() {
    final nx = Nx.of(context);
    final h = health[server];
    Color lv(String l) => l == 'good' ? nx.good : l == 'bad' ? nx.bad : l == 'warn' ? nx.warn : nx.muted;
    return ListView(padding: const EdgeInsets.only(bottom: 24), children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 4),
        child: Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
          FilledButton.icon(
            onPressed: healthBusy || server.isEmpty ? null : _runHealth,
            icon: healthBusy ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.monitor_heart_outlined, size: 18),
            label: Text(healthBusy ? tr('Reading…', 'Membaca…') : tr('Check the health', 'Periksa kesehatan')),
          ),
          if (h != null) ...[
            OutlinedButton(onPressed: () => copyText(context, str(h['markdown'])), child: Text(tr('Copy as Markdown', 'Salin sebagai Markdown'))),
            OutlinedButton(onPressed: () => saveTextFile(context, 'health-${srv?['name'] ?? 'server'}.md', str(h['markdown']), mime: 'text/markdown'), child: Text(tr('Download', 'Unduh'))),
          ],
        ]),
      ),
      if (h != null)
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 4),
          child: Text('${h['host']} · ${h['os']} · ${tr('up', 'menyala')} ${h['uptime']} · ${h['at']}', style: TextStyle(color: nx.muted, fontSize: 12.5)),
        ),
      if (healthErr.isNotEmpty) Padding(padding: const EdgeInsets.all(16), child: Text(healthErr, style: TextStyle(color: nx.bad))),
      if (h == null)
        Padding(
          padding: const EdgeInsets.all(24),
          child: Text(tr('One read-only command reads the load, memory, disks, failed services, updates and the reboot flag.', 'Satu perintah baca-saja membaca beban, memori, disk, layanan gagal, pembaruan dan tanda reboot.'),
              textAlign: TextAlign.center, style: TextStyle(color: nx.muted)),
        )
      else ...[
        Card(
          child: Padding(
            padding: const EdgeInsets.all(12),
            child: Text(
              h['overall'] == 'good'
                  ? tr('✓ Healthy', '✓ Sehat')
                  : h['overall'] == 'bad'
                      ? tr('✗ Needs attention now', '✗ Perlu ditangani sekarang')
                      : tr('! Worth a look', '! Perlu dilihat'),
              style: TextStyle(fontWeight: FontWeight.w600, color: lv(str(h['overall']))),
            ),
          ),
        ),
        AdaptiveGrid(minItemWidth: 170, children: [
          for (final c in asList(h['cards']))
            Container(
              padding: const EdgeInsets.all(12),
              decoration: BoxDecoration(
                color: nx.panel,
                borderRadius: BorderRadius.circular(12),
                border: Border.all(color: lv(str(c['level'])).withValues(alpha: 0.6)),
              ),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(str(c['title']), style: TextStyle(color: nx.muted, fontSize: 12)),
                const Gap(4),
                Text(str(c['value']), style: TextStyle(fontSize: 20, fontWeight: FontWeight.w600, color: lv(str(c['level'])))),
                const Gap(2),
                Text(str(c['detail']), style: TextStyle(color: nx.text2, fontSize: 12)),
              ]),
            ),
        ]),
      ],
    ]);
  }

  Widget _multi() {
    final nx = Nx.of(context);
    final res = multiRes;
    return ListView(padding: const EdgeInsets.fromLTRB(12, 10, 12, 24), children: [
      Text(
          tr('One command on several servers at once (in the background, not in a terminal: no questions can be answered). The output of each comes back here.',
              'Satu perintah di banyak server sekaligus (di latar, bukan di terminal: tidak bisa menjawab pertanyaan). Hasil tiap server kembali ke sini.'),
          style: TextStyle(color: nx.text2)),
      const Gap(8),
      if (servers.isEmpty)
        Text(tr('No SSH server.', 'Tidak ada server SSH.'), style: TextStyle(color: nx.muted))
      else
        Wrap(spacing: 6, runSpacing: 4, children: [
          for (final s in servers)
            FilterChip(
              label: Text(str(s['name'])),
              selected: multiSel.contains(s['id']),
              onSelected: (v) => setState(() => v ? multiSel.add(str(s['id'])) : multiSel.remove(s['id'])),
            ),
        ]),
      const Gap(8),
      TextField(
        controller: multiCmd,
        minLines: 3,
        maxLines: 8,
        autocorrect: false,
        style: const TextStyle(fontFamily: mono, fontSize: 13),
        decoration: const InputDecoration(hintText: 'uptime; df -h /'),
      ),
      CheckboxListTile(
        value: multiRoot,
        contentPadding: EdgeInsets.zero,
        controlAffinity: ListTileControlAffinity.leading,
        title: Text(tr('As root (sudo)', 'Sebagai root (sudo)')),
        onChanged: (v) => setState(() => multiRoot = v ?? false),
      ),
      Wrap(spacing: 8, runSpacing: 6, children: [
        FilledButton(
          onPressed: multiJob != null ? null : _runMulti,
          child: Text(multiJob != null ? tr('Running…', 'Berjalan…') : tr('Run on the ticked servers', 'Jalankan di server yang dicentang')),
        ),
        if (res != null) OutlinedButton(onPressed: () => copyText(context, _multiText()), child: Text(tr('Copy all', 'Salin semua'))),
      ]),
      const Gap(8),
      if (res != null)
        for (final r in asList(res['rows']))
          Card(
            margin: const EdgeInsets.symmetric(vertical: 5),
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Row(children: [
                  Expanded(child: Text(str(r['name']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
                  if (r['running'] == true)
                    Text(tr('running…', 'berjalan…'), style: TextStyle(color: nx.muted))
                  else
                    StatusChip(r['error'] != null ? '✗' : 'exit ${r['code']}', color: r['error'] != null || (r['code'] ?? 0) != 0 ? nx.bad : nx.good),
                ]),
                if (r['error'] != null) Padding(padding: const EdgeInsets.only(top: 6), child: Text(str(r['error']), style: TextStyle(color: nx.bad))),
                if (r['error'] == null && r['running'] != true)
                  Padding(padding: const EdgeInsets.only(top: 6), child: MonoBlock(str(r['output']).isEmpty ? '(no output)' : str(r['output']), maxHeight: 320)),
              ]),
            ),
          ),
    ]);
  }

  Widget _ai() {
    final nx = Nx.of(context);
    final agents = aiAgents;
    if (agents == null) return const LoadingView();
    final a = aiAnswer;
    final answer = a == null
        ? null
        : <String, dynamic>{
            'id': 'ai',
            'title': {'en': aiAsked, 'id': aiAsked},
            'cmd': a['command'],
            'danger': a['danger'],
            'sudo': a['sudo'],
            'variants': a['variants'],
          };
    return ListView(padding: const EdgeInsets.fromLTRB(12, 10, 12, 24), children: [
      Text(
          tr('Describe what you need; an agent CLI installed on the server Neximus runs on (claude, codex or gemini) writes the command for this server\'s distro. Nothing runs by itself: check it, then send it.',
              'Tulis apa yang dibutuhkan; agen CLI di server tempat Neximus berjalan (claude, codex atau gemini) menuliskan perintahnya sesuai distro server. Tidak ada yang dijalankan otomatis: periksa dulu, lalu kirim.'),
          style: TextStyle(color: nx.text2)),
      const Gap(10),
      if (agents.isEmpty)
        Text(aiErr.isNotEmpty ? aiErr : tr('No agent CLI found on the server: install claude, codex or gemini there to use this.', 'Tidak ada agen CLI di server: pasang claude, codex atau gemini di sana untuk memakai ini.'),
            style: TextStyle(color: nx.bad))
      else ...[
        DropdownButtonFormField<int>(
          initialValue: aiAgent.clamp(0, agents.length - 1),
          isExpanded: true,
          decoration: InputDecoration(labelText: tr('Agent', 'Agen')),
          items: [for (var i = 0; i < agents.length; i++) DropdownMenuItem(value: i, child: Text(agents[i]))],
          onChanged: (v) => setState(() => aiAgent = v ?? 0),
        ),
        const Gap(10),
        TextField(
          controller: aiReq,
          minLines: 2,
          maxLines: 6,
          decoration: InputDecoration(hintText: tr('e.g. find log files bigger than 1 GB and show which app writes them', 'mis. cari file log lebih dari 1 GB dan tunjukkan aplikasi mana yang menulisnya')),
        ),
        const Gap(8),
        Wrap(spacing: 8, children: [
          FilledButton(onPressed: aiJob != null ? null : _runAi, child: Text(aiJob != null ? tr('Writing…', 'Menulis…') : tr('Write the command', 'Tulis perintahnya'))),
          if (aiJob != null) OutlinedButton(onPressed: _stopAi, child: const Text('Stop')),
        ]),
        if (aiErr.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 8), child: Text(aiErr, style: TextStyle(color: nx.bad))),
        if (answer != null) ...[
          if (a!['danger'] == true)
            Padding(
              padding: const EdgeInsets.only(top: 8),
              child: Text(tr('This command can change or remove things: read it carefully.', 'Perintah ini bisa mengubah atau menghapus sesuatu: baca dengan teliti.'), style: TextStyle(color: nx.warn)),
            ),
          _card(answer),
          if (str(a['explanation']).isNotEmpty) Padding(padding: const EdgeInsets.symmetric(horizontal: 4), child: Text(str(a['explanation']), style: TextStyle(color: nx.text2))),
          Align(
            alignment: Alignment.centerLeft,
            child: TextButton(
              onPressed: () => _editSnippet({
                'title': {'en': aiAsked.length > 80 ? aiAsked.substring(0, 80) : aiAsked, 'id': ''},
                'desc': {'en': str(a['explanation']), 'id': ''},
                'cat': 'mine',
                'cmd': a['command'],
                'danger': a['danger'],
                'sudo': a['sudo'],
                'needs': <String>[],
                'tags': ['ai'],
              }),
              child: Text(tr('Save to my snippets', 'Simpan ke perintah saya')),
            ),
          ),
        ],
      ],
    ]);
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    if (catalog == null) {
      return loadError != null ? ErrorView(error: loadError!, onRetry: _loadAll) : const LoadingView();
    }
    final body = switch (tab) {
      'rb' => _runbooks(),
      'health' => _health(),
      'multi' => _multi(),
      'ai' => _ai(),
      _ => _commands(),
    };
    return Column(children: [
      _bar(),
      const Divider(height: 1),
      Expanded(child: RefreshIndicator(onRefresh: _loadAll, child: body)),
    ]);
  }
}
