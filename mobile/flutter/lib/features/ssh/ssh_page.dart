// The SSH menu: the saved servers (live from /ws/events "servers"), their terminal sessions (/ws/ssh), and the two
// pages the web shows next to it: SSH Help (ready commands, runbooks, health, several servers, AI) and VPS Setup
// (templates run live over SSH or exported). Sources: web/js/ssh.js, sshhelp.js, vps.js; src/server/api_remote.rs,
// pages_access/sshhelp.rs, pages_access/vps.rs.
import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../access/tab_memory.dart';
import '../files/files_link.dart';
import 'remote_call.dart';
import 'ssh_common.dart';
import 'ssh_form.dart';
import 'ssh_terminal.dart';
import 'sshhelp_view.dart';
import 'vps_view.dart';

class SshPage extends StatefulWidget {
  const SshPage({super.key});
  @override
  State<SshPage> createState() => _SshPageState();
}

class _SshPageState extends State<SshPage> {
  final ValueNotifier<List<J>> _servers = ValueNotifier(<J>[]);
  final ValueNotifier<Set<String>> _pending = ValueNotifier(<String>{});
  ValueNotifier<dynamic>? _live;
  bool _loaded = false;
  Object? _error;
  bool _sshClient = true;
  String _query = '';
  final Set<String> _selected = {};
  bool _maximized = false;

  late final SshActions _actions = SshActions(connect: _connect, disconnect: _disconnect);

  @override
  void initState() {
    super.initState();
    _live = AppState.instance.events.watch('servers');
    _live!.addListener(_fromEvents);
    if (_live!.value is List) {
      _fromEvents();
    } else {
      _load();
    }
    _meta();
  }

  @override
  void dispose() {
    _live?.removeListener(_fromEvents);
    _servers.dispose();
    _pending.dispose();
    super.dispose();
  }

  void _fromEvents() {
    final v = _live?.value;
    if (v is! List) return;
    _set(asList(v));
  }

  void _set(List<J> list) {
    _servers.value = list;
    SshTabs.instance.prune(list);
    _selected.removeWhere((id) => !list.any((s) => s['id'] == id));
    if (mounted) {
      setState(() {
        _loaded = true;
        _error = null;
      });
    }
  }

  Future<void> _load() async {
    try {
      _set(asList(await apiOf(context).get('/api/servers')));
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  Future<void> _meta() async {
    try {
      final m = asMap(await apiOf(context).get('/api/meta'));
      if (mounted && m['ssh'] == false) setState(() => _sshClient = false);
    } catch (_) {}
  }

  J? _find(String id) => _servers.value.where((s) => s['id'] == id).firstOrNull;
  String _enc(String id) => Uri.encodeComponent(id);

  void _busy(String key, bool on) {
    final s = {..._pending.value};
    on ? s.add(key) : s.remove(key);
    _pending.value = s;
    if (mounted) setState(() {});
  }

  /// Replaces one server in the list (the live list may lag behind a call's answer).
  void _put(J s) {
    final list = [..._servers.value];
    final i = list.indexWhere((x) => x['id'] == s['id']);
    i < 0 ? list.add(s) : list[i] = s;
    _set(list);
  }

  // ---------------------------------------------------------------- actions

  bool _wide(BuildContext context) => MediaQuery.sizeOf(context).width >= 900;

  void _showTerminal(String id) {
    SshTabs.instance.open(id);
    if (_wide(context)) return;
    // on a phone: the terminal page (pushed once; it follows the active tab)
    if (ModalRoute.of(context)?.isCurrent != true) return;
    Navigator.of(context).push(MaterialPageRoute(
      builder: (_) => SshTerminalScreen(servers: _servers, pending: _pending, actions: _actions),
    ));
  }

  Future<void> _connect(String id) async {
    if (!_sshClient) {
      toast(context, 'No SSH client was found on the server: install OpenSSH there to connect.', error: true);
      return;
    }
    _busy(id, true);
    try {
      final r = asMap(await apiOf(context).post('/api/servers/${_enc(id)}/connect'));
      if (r['id'] != null) _put(r);
      SshTabs.instance.reattach(id);
      if (mounted) {
        _showTerminal(id);
        final w = str(r['warning']);
        if (w.isNotEmpty) toast(context, w, error: true);
      }
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      _busy(id, false);
    }
  }

  Future<void> _disconnect(String id) async {
    _busy(id, true);
    try {
      final r = asMap(await apiOf(context).post('/api/servers/${_enc(id)}/disconnect'));
      if (r['id'] != null) _put(r);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      _busy(id, false);
    }
  }

  Future<void> _copyPassword(String id) async {
    _busy('pw:$id', true);
    try {
      final r = asMap(await apiOf(context).post('/api/servers/${_enc(id)}/password'));
      if (!mounted) return;
      copyText(context, str(r['password']));
      toast(context, 'Password of ${_find(id)?['name'] ?? 'server'} copied');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      _busy('pw:$id', false);
    }
  }

  Future<void> _test(String id) async {
    _busy('test:$id', true);
    final r = await runRemote(context, () => callTrusting(context, 'POST', '/api/servers/${_enc(id)}/test'));
    _busy('test:$id', false);
    if (r != null && mounted) toast(context, str(asMap(r)['message']));
  }

  Future<void> _duplicate(String id) async {
    final r = await run(context, () => apiOf(context).post('/api/servers/${_enc(id)}/duplicate'));
    if (r == null || !mounted) return;
    final copy = asMap(r);
    _put(copy);
    toast(context, '${copy['name']} added');
    await _edit(copy);
  }

  Future<void> _rename(J s) async {
    final name = await prompt(context, 'Rename server', initial: str(s['name']), ok: 'Rename');
    if (name == null || name.trim().isEmpty || name.trim() == s['name'] || !mounted) return;
    final r = await run(context, () => apiOf(context).put('/api/servers/${_enc(str(s['id']))}', {'name': name.trim()}));
    if (r != null && mounted) {
      _put(asMap(r));
      toast(context, 'Renamed to ${asMap(r)['name']}');
    }
  }

  Future<void> _delete(J s) async {
    final connected = isLive(s) || asMap(s['files'])['connected'] == true;
    if (!await confirm(context, 'Delete ${s['name']}?',
        message: 'The saved server is removed. Its key files stay.${connected ? '\nIt is connected: its session ends.' : ''}', ok: 'Delete', danger: true)) {
      return;
    }
    if (!mounted) return;
    final ok = await run(context, () async {
      await apiOf(context).delete('/api/servers/${_enc(str(s['id']))}');
      return true;
    }, done: 'Server removed');
    if (ok == true) _set(_servers.value.where((x) => x['id'] != s['id']).toList());
  }

  Future<void> _bulkDelete() async {
    final ids = _selected.toList();
    final conn = ids.map(_find).whereType<J>().where((s) => isLive(s) || asMap(s['files'])['connected'] == true).map((s) => s['name']).toList();
    if (!await confirm(context, 'Delete ${ids.length} server${ids.length > 1 ? 's' : ''}?',
        message: 'The saved servers are removed. Their key files stay.${conn.isNotEmpty ? '\nConnected (their sessions end): ${conn.join(', ')}' : ''}',
        ok: 'Delete', danger: true)) {
      return;
    }
    if (!mounted) return;
    final api = apiOf(context);
    final gone = <String>{};
    final failed = <String>[];
    for (final id in ids) {
      try {
        await api.delete('/api/servers/${_enc(id)}');
        gone.add(id);
      } catch (e) {
        failed.add('${_find(id)?['name'] ?? id}: $e');
      }
    }
    final done = gone.length;
    _selected.clear();
    _set(_servers.value.where((x) => !gone.contains(x['id'])).toList());
    if (mounted) toast(context, failed.isEmpty ? 'Deleted $done server${done == 1 ? '' : 's'}' : 'Deleted $done; failed: ${failed.join('; ')}', error: failed.isNotEmpty);
  }

  Future<void> _edit([J? s]) async {
    final r = await openServerForm(context, server: s, sshClient: _sshClient);
    if (r == null || !mounted) return;
    final saved = r.server;
    _put(saved);
    toast(context, s == null ? '${saved['name']} added' : 'Saved ${saved['name']}');
    final live = isLive(saved);
    if (r.connect && !isSsh(saved)) {
      openServerFiles(context, str(saved['id']));
    } else if (r.connect) {
      live ? _showTerminal(str(saved['id'])) : await _connect(str(saved['id']));
    }
    if (s != null && live && mounted) toast(context, '${saved['name']} is still connected with the old settings. Reconnect to use the new ones.');
  }

  void _primary(J s) {
    final id = str(s['id']);
    if (_selected.isNotEmpty) {
      setState(() => _selected.contains(id) ? _selected.remove(id) : _selected.add(id));
      return;
    }
    if (!isSsh(s)) {
      openServerFiles(context, id);
    } else if (isLive(s)) {
      _showTerminal(id);
    } else {
      _more(s);
    }
  }

  void _more(J s) {
    final id = str(s['id']);
    final ssh = isSsh(s);
    final live = isLive(s);
    showActions(context, title: str(s['name']), actions: [
      if (ssh && live) PageAction(Icons.terminal, 'Open terminal', () => _showTerminal(id)),
      if (ssh && live) PageAction(Icons.link_off, 'Disconnect', () => _disconnect(id)),
      if (ssh && !live) PageAction(Icons.link, 'Connect', _sshClient ? () => _connect(id) : null),
      PageAction(Icons.folder_open, ssh ? 'Files (SFTP)' : 'Open files', () => openServerFiles(context, id)),
      if (s['hasPassword'] == true) PageAction(Icons.password, 'Copy password', () => _copyPassword(id)),
      PageAction(Icons.verified_outlined, 'Test (log in once)', () => _test(id)),
      PageAction(Icons.edit_outlined, 'Edit', () => _edit(s)),
      PageAction(Icons.drive_file_rename_outline, 'Rename', () => _rename(s)),
      PageAction(Icons.copy_all_outlined, 'Duplicate', () => _duplicate(id)),
      PageAction(Icons.check_box_outlined, 'Select', () => setState(() => _selected.add(id))),
      PageAction(Icons.delete_outline, 'Delete', () => _delete(s), primary: true),
    ]);
  }

  // ---------------------------------------------------------------- list

  bool _matches(J s) {
    final terms = _query.toLowerCase().split(RegExp(r'\s+')).where((t) => t.isNotEmpty);
    final hay = [s['name'], targetOf(s), s['remoteCommand'], statusInfo(context, s).label].map(str).join(' ').toLowerCase();
    return terms.every(hay.contains);
  }

  Widget _card(J s) {
    final nx = Nx.of(context);
    final id = str(s['id']);
    final ssh = isSsh(s);
    final live = isLive(s);
    final info = statusInfo(context, s);
    final pend = _pending.value;
    final busy = pend.contains(id) || statusOf(s)['state'] == 'stopping';
    final cmd = live ? str(statusOf(s)['command']) : str(s['resolvedCommand']);
    final color = parseHex(str(s['color']), nx.accent);
    final selected = _selected.contains(id);
    final active = SshTabs.instance.active == id && _wide(context);
    return Card(
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(12),
        side: BorderSide(color: selected || active ? nx.accent : nx.line, width: selected || active ? 1.5 : 1),
      ),
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: () => _primary(s),
        onLongPress: () => setState(() => selected ? _selected.remove(id) : _selected.add(id)),
        child: Container(
          decoration: BoxDecoration(border: Border(left: BorderSide(color: color, width: 4))),
          padding: const EdgeInsets.fromLTRB(12, 10, 4, 8),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              if (_selected.isNotEmpty)
                Checkbox(value: selected, onChanged: (v) => setState(() => v == true ? _selected.add(id) : _selected.remove(id))),
              Dot(live ? nx.good : color),
              const SizedBox(width: 8),
              Expanded(child: Text(str(s['name']), overflow: TextOverflow.ellipsis, style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600))),
              if (!ssh) ...[Chip2(ftpLabels[s['protocol']] ?? 'FTP'), const SizedBox(width: 6)],
              Flexible(child: StatusChip(info.label, color: info.color)),
              IconButton(tooltip: 'More', icon: const Icon(Icons.more_vert), onPressed: () => _more(s)),
            ]),
            Text(targetOf(s), overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.text2)),
            if (cmd.isNotEmpty)
              Padding(
                padding: const EdgeInsets.only(top: 2),
                child: Text(cmd, maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted)),
              ),
            const Gap(6),
            Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
              if (ssh && live) ...[
                FilledButton.tonal(onPressed: () => _showTerminal(id), child: const Text('Open')),
                OutlinedButton(onPressed: busy ? null : () => _disconnect(id), child: const Text('Disconnect')),
              ],
              if (ssh && !live)
                FilledButton(
                  onPressed: busy || !_sshClient ? null : () => _connect(id),
                  child: busy ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Text('Connect'),
                ),
              if (ssh)
                OutlinedButton(onPressed: () => openServerFiles(context, id), child: const Text('Files'))
              else
                FilledButton(onPressed: () => openServerFiles(context, id), child: const Text('Open files')),
              if (s['hasPassword'] == true)
                TextButton(onPressed: pend.contains('pw:$id') ? null : () => _copyPassword(id), child: const Text('Copy password')),
              TextButton(onPressed: pend.contains('test:$id') ? null : () => _test(id), child: Text(pend.contains('test:$id') ? 'Testing…' : 'Test')),
            ]),
          ]),
        ),
      ),
    );
  }

  Widget _list() {
    final nx = Nx.of(context);
    final all = _servers.value;
    final shown = all.where(_matches).toList();
    final liveCount = all.where(isLive).length;
    return Column(children: [
      if (!_sshClient)
        Material(
          color: nx.warn.withValues(alpha: 0.12),
          child: ListTile(
            leading: Icon(Icons.warning_amber_rounded, color: nx.warn),
            title: const Text('No SSH client on the server'),
            subtitle: const Text('Install OpenSSH (ssh) on the server to connect. Servers can still be saved, and FTP/SFTP files work.'),
          ),
        ),
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 4),
        child: Row(children: [
          Expanded(child: SearchField(hint: 'Search servers', onChanged: (v) => setState(() => _query = v.trim()))),
          const SizedBox(width: 8),
          Text(_query.isEmpty ? '${all.length}${liveCount > 0 ? ' · $liveCount live' : ''}' : '${shown.length}/${all.length}', style: TextStyle(color: nx.muted)),
        ]),
      ),
      if (_selected.isNotEmpty)
        Material(
          color: nx.accentSoft,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
            child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 4, children: [
              Padding(padding: const EdgeInsets.symmetric(horizontal: 8), child: Text('${_selected.length} selected')),
              TextButton(onPressed: () => setState(() => _selected.addAll(shown.map((s) => str(s['id'])))), child: const Text('Select all')),
              TextButton(onPressed: () => setState(_selected.clear), child: const Text('Clear')),
              TextButton.icon(
                style: TextButton.styleFrom(foregroundColor: nx.bad),
                onPressed: _bulkDelete,
                icon: const Icon(Icons.delete_outline, size: 18),
                label: const Text('Delete'),
              ),
            ]),
          ),
        ),
      Expanded(
        child: RefreshIndicator(
          onRefresh: _load,
          child: all.isEmpty
              ? ListView(children: [
                  const Gap(60),
                  EmptyState(
                    icon: Icons.dns_outlined,
                    title: 'No servers yet',
                    message: 'Save one to open its terminal and files from here.',
                    action: FilledButton.icon(onPressed: () => _edit(), icon: const Icon(Icons.add), label: const Text('Add server')),
                  ),
                ])
              : shown.isEmpty
                  ? ListView(children: [const Gap(60), EmptyState(icon: Icons.search_off, title: 'No servers match "$_query"')])
                  : ListView.builder(
                      padding: const EdgeInsets.only(top: 4, bottom: 88),
                      itemCount: shown.length,
                      itemBuilder: (_, i) => _card(shown[i]),
                    ),
        ),
      ),
    ]);
  }

  Widget _serversTab() {
    if (!_loaded) {
      return _error != null ? ErrorView(error: _error!, onRetry: _load) : const LoadingView();
    }
    return LayoutBuilder(builder: (context, c) {
      final wide = c.maxWidth >= 900;
      return ListenableBuilder(
        listenable: Listenable.merge([SshTabs.instance, _pending]),
        builder: (context, _) {
          final hasTabs = SshTabs.instance.tabs.isNotEmpty;
          if (!wide || !hasTabs) return _list();
          final pane = SshTerminalPane(
            servers: _servers,
            pending: _pending,
            actions: _actions,
            maximized: _maximized,
            onMaximize: () => setState(() => _maximized = !_maximized),
          );
          if (_maximized) return pane;
          return Row(children: [
            SizedBox(width: c.maxWidth >= 1200 ? 420 : 360, child: _list()),
            const VerticalDivider(width: 1),
            Expanded(child: pane),
          ]);
        },
      );
    });
  }

  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: 'SSH',
      tabs: const [Tab(text: 'Servers'), Tab(text: 'SSH Help'), Tab(text: 'VPS Setup')],
      actions: [
        PageAction(Icons.add, 'Add server', () => _edit(), primary: true),
        PageAction(Icons.terminal, 'Open terminals', SshTabs.instance.tabs.isEmpty ? null : () => _showTerminal(SshTabs.instance.active ?? SshTabs.instance.tabs.last)),
      ],
      body: TabMemory(
        prefKey: 'ssh.tab',
        child: TabBarView(
          physics: const NeverScrollableScrollPhysics(),
          children: [
            _serversTab(),
            const SshHelpView(),
            const VpsView(),
          ],
        ),
      ),
    );
  }
}
