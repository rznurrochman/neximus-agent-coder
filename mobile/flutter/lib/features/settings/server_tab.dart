// Settings > Server: the sudo password the server keeps in memory (web/js/sudo.js: POST /api/local/sudo {password},
// /api/local/sudo/forget), Backup & restore (web/js/backup.js), the Guard's settings (Monitor > Guard), Shut down the
// server (POST /api/shutdown), the version details (/api/meta build) and About.
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';

import '../../core/download.dart';
import '../../core/native.dart';
import '../../core/phone_files.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import 'common.dart';

class ServerTab extends StatefulWidget {
  const ServerTab({super.key});
  @override
  State<ServerTab> createState() => _ServerTabState();
}

class _ServerTabState extends State<ServerTab> {
  ({String version, int code})? _app;

  Future<Map<String, dynamic>> _load() async {
    _app ??= await Native.appVersion();
    if (!mounted) return {};
    return asMap(await apiOf(context).get('/api/meta'));
  }

  List<(String, String)> _versionRows(Map<String, dynamic> meta) {
    final rows = [for (final r in asList(meta['build']).whereType<Map>()) ('${r['label']}', '${r['value']}')];
    if (rows.isEmpty && (meta['version'] ?? '') != '') rows.add(('Version', '${meta['version']}'));
    if (_app != null && _app!.code > 0) rows.add(('Android app', '${_app!.version} (${_app!.code})'));
    final a = asMap(meta['android']);
    if ((a['version'] ?? '') != '') rows.add(('APK on server', '${a['version']} (${a['versionCode']})'));
    return rows;
  }

  Future<void> _sudo(Map<String, dynamic> local, Future<void> Function() reload) async {
    final api = apiOf(context);
    if (local['sudoTyped'] == true) {
      await run(context, () => api.post('/api/local/sudo/forget'), done: 'The sudo password was forgotten.');
    } else {
      final pw = await prompt(context, 'Type the sudo password of ${local['user'] ?? 'the server\'s user'}', obscure: true, ok: 'Keep it');
      if (pw == null || pw.isEmpty || !mounted) return;
      await run(context, () => api.post('/api/local/sudo', {'password': pw}), done: 'The server keeps the sudo password in its memory.');
    }
    await reload();
  }

  Future<void> _shutdown() async {
    final ok = await confirm(context, 'Shut down the server?',
        message: 'Every agent and SSH session stops, then the server. This app cannot start it again: start it on the machine ("systemctl --user start neximus").',
        ok: 'Shut down', danger: true);
    if (!ok || !mounted) return;
    await run(context, () => apiOf(context).post('/api/shutdown'), done: 'Server stopped. All agents and SSH sessions were stopped.');
  }

  @override
  Widget build(BuildContext context) {
    return AsyncView<Map<String, dynamic>>(
      load: _load,
      builder: (context, meta, reload) {
        final nx = Nx.of(context);
        final local = asMap(meta['local']);
        final showSudo = local.isNotEmpty && local['root'] != true && local['hasSudo'] == true;
        final rows = _versionRows(meta);
        return SettingsList(children: [
          if (showSudo)
            Section(title: 'sudo', children: [
              Hint(local['sudoTyped'] == true
                  ? 'The sudo password of ${local['user']} is in the Neximus server\'s memory, for the menus that need root. It is never saved.'
                  : 'Menus that need root on the server (Services, Cron Jobs, Firewall, Files as root, Docker) ask for the sudo password of ${local['user']} when they need it.'),
              Buttons([
                OutlinedButton.icon(
                  onPressed: () => _sudo(local, reload),
                  icon: Icon(local['sudoTyped'] == true ? Icons.no_encryption_outlined : Icons.password),
                  label: Text(local['sudoTyped'] == true ? 'Forget it' : 'Type it now'),
                ),
              ]),
            ]),
          Section(title: 'Backup & restore', children: [
            const Hint('One file with your agents, servers, flows, SQL connections and settings, to keep safe or to move to another machine (Windows or Linux).'),
            Buttons([
              FilledButton.tonalIcon(onPressed: () => showForm<void>(context, title: 'Back up', builder: (_) => const _BackupForm()), icon: const Icon(Icons.download), label: const Text('Back up…')),
              OutlinedButton.icon(onPressed: () => showForm<void>(context, title: 'Restore', builder: (_) => const _RestoreForm()), icon: const Icon(Icons.upload), label: const Text('Restore…')),
            ]),
          ]),
          Section(title: 'Guard', children: [
            const Hint('The Guard\'s rules, limits and alerts are in Monitor > Guard; its alerts reach this phone as notifications (This phone > Notifications).'),
            Buttons([OutlinedButton.icon(onPressed: () => Shell.open(context, 'monitor'), icon: const Icon(Icons.shield_outlined), label: const Text('Open Monitor'))]),
          ]),
          Section(title: 'Server', children: [
            const Hint('Agents and SSH sessions keep running when you close the app. Shutting down stops all of them and the server.'),
            Buttons([
              FilledButton.icon(
                style: FilledButton.styleFrom(backgroundColor: nx.bad, foregroundColor: Theme.of(context).colorScheme.onError),
                onPressed: _shutdown,
                icon: const Icon(Icons.power_settings_new),
                label: const Text('Shut down server'),
              ),
            ]),
          ]),
          Section(
            title: 'Version',
            trailing: IconButton(
              tooltip: 'Copy the version details (for a bug report)',
              icon: const Icon(Icons.copy, size: 20),
              onPressed: () => copyText(context, 'Neximus Agent Coder\n${rows.map((r) => '${r.$1}: ${r.$2}').join('\n')}\n'),
            ),
            children: [for (final r in rows) KV(r.$1, r.$2)],
          ),
          Section(title: 'About', children: [
            Text('Neximus Agent Coder${(meta['version'] ?? '') != '' ? ' v${meta['version']}' : ''}, made by rznurrochman on GitHub.', style: TextStyle(color: nx.text2)),
            Buttons([TextButton.icon(onPressed: () => Native.openUrl('https://github.com/rznurrochman'), icon: const Icon(Icons.open_in_new, size: 18), label: const Text('GitHub profile'))]),
          ]),
        ]);
      },
    );
  }
}

// ---------------------------------------------------------------- backup & restore (web/js/backup.js)

const _labels = {
  'agents': 'agent',
  'servers': 'server',
  'flows': 'flow',
  'databases': 'SQL connection',
  'todos': 'todo',
  'notes': 'note',
  'konsole': 'Konsole tab',
  'konsoleProfiles': 'Konsole favorite',
  'accounts': 'CLI account',
};

String _counts(Object? counts) {
  final c = asMap(counts);
  return _labels.entries.map((e) => plural((c[e.key] as num?) ?? 0, e.value)).join(', ');
}

/// Back up: GET /api/backup (what is saved), POST /api/backup/create {passphrase, history} → the .nxbackup file,
/// saved where the user picks.
class _BackupForm extends StatefulWidget {
  const _BackupForm();
  @override
  State<_BackupForm> createState() => _BackupFormState();
}

class _BackupFormState extends State<_BackupForm> {
  final _pass = TextEditingController();
  final _pass2 = TextEditingController();
  bool _history = true;
  bool _busy = false;
  String? _summary;
  String? _error;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) async {
      try {
        final info = asMap(await apiOf(context).get('/api/backup'));
        final notes = (asMap(info['files'])['notes'] as num?) ?? 0;
        if (mounted) setState(() => _summary = 'Saved now: ${_counts(info['counts'])}, ${plural((info['passwords'] as num?) ?? 0, 'saved password')}${notes > 0 ? ', ${plural(notes, 'note attachment')}' : ''}.');
      } catch (e) {
        if (mounted) setState(() => _summary = '$e');
      }
    });
  }

  @override
  void dispose() {
    _pass.dispose();
    _pass2.dispose();
    super.dispose();
  }

  Future<void> _go() async {
    if (_pass.text != _pass2.text) {
      setState(() => _error = 'The two passphrases are not the same.');
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final pass = _pass.text;
      final now = DateTime.now();
      String two(int n) => n.toString().padLeft(2, '0');
      final name = 'neximus-backup-${now.year}${two(now.month)}${two(now.day)}-${two(now.hour)}${two(now.minute)}.nxbackup';
      // (streamed to a file: a backup with attachments and history can be large)
      final file = await downloadFile(context, '/api/backup/create', method: 'POST', body: {'passphrase': pass, 'history': _history}, name: name, title: 'Making the backup');
      if (file == null || !mounted) return;
      await saveOrShare(context, file, mime: 'application/octet-stream');
      if (!mounted) return;
      final messenger = ScaffoldMessenger.maybeOf(context);
      Navigator.of(context).pop();
      messenger?.showSnackBar(SnackBar(content: Text(pass.isNotEmpty ? 'Backup $name made. Keep the passphrase: it cannot be recovered.' : 'Backup $name made (without saved passwords).')));
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Text(_summary ?? 'Reading what is saved…', style: TextStyle(color: nx.text2)),
      const Gap(12),
      TextField(controller: _pass, obscureText: true, autocorrect: false, decoration: const InputDecoration(labelText: 'Passphrase (to include saved passwords and locked notes)', hintText: 'Empty = without passwords')),
      const Gap(10),
      TextField(controller: _pass2, obscureText: true, autocorrect: false, decoration: const InputDecoration(labelText: 'Repeat passphrase')),
      CheckboxListTile(
        contentPadding: EdgeInsets.zero,
        value: _history,
        onChanged: (v) => setState(() => _history = v == true),
        title: const Text('Include the run history of flows and the SQL menu\'s scripts and history'),
      ),
      Text('Saved passwords and the text of locked notes are encrypted for your account on the server. With a passphrase they are encrypted with it instead, so the backup also restores on another PC or on Linux. Without one they are left out. Notes, their attachments and their history are always included.',
          style: TextStyle(color: nx.muted, fontSize: 12.5)),
      if (_error != null) Notice(_error!),
      Buttons(end: true, [
        TextButton(onPressed: _busy ? null : () => Navigator.of(context).pop(), child: const Text('Close')),
        FilledButton(onPressed: _busy ? null : _go, child: _busy ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : const Text('Download backup')),
      ]),
    ]);
  }
}

/// Restore: a .nxbackup picked on the phone → POST /api/backup/inspect (what it holds) → POST
/// /api/backup/restore?mode=merge|replace with the passphrase in X-Neximus-Passphrase (base64 of its UTF-8).
class _RestoreForm extends StatefulWidget {
  const _RestoreForm();
  @override
  State<_RestoreForm> createState() => _RestoreFormState();
}

class _RestoreFormState extends State<_RestoreForm> {
  Uint8List? _file;
  String _fileName = '';
  Map<String, dynamic>? _info;
  final _pass = TextEditingController();
  String _mode = 'merge';
  bool _busy = false;
  String? _error;

  @override
  void dispose() {
    _pass.dispose();
    super.dispose();
  }

  Future<void> _pick() async {
    setState(() {
      _error = null;
      _info = null;
    });
    final f = await pickPhoneFile(withData: true, dialogTitle: 'Backup file (.nxbackup)');
    if (f == null || f.bytes == null || !mounted) return;
    setState(() {
      _file = f.bytes;
      _fileName = f.name;
      _busy = true;
    });
    try {
      final info = asMap(await apiOf(context).upload('/api/backup/inspect', f.bytes!));
      if (mounted) setState(() => _info = info);
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _restore() async {
    final file = _file;
    if (file == null) return;
    if (_mode == 'replace') {
      final sure = await confirm(context, 'Replace everything?',
          message: 'Agents, servers, flows, SQL connections and settings become exactly what the backup holds. Agents that are not in it are stopped and removed.',
          ok: 'Replace everything', danger: true);
      if (!sure || !mounted) return;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final data = asMap(await apiOf(context).upload('/api/backup/restore', file,
          query: {'mode': _mode}, extraHeaders: {'X-Neximus-Passphrase': base64.encode(utf8.encode(_pass.text))}));
      final notes = [
        if (((data['passwords'] as num?) ?? 0) > 0) '${plural(data['passwords'] as num, 'password')} restored',
        if (((data['passwordsSkipped'] as num?) ?? 0) > 0) '${plural(data['passwordsSkipped'] as num, 'password')} not restored (no passphrase given)',
      ].join(', ');
      if (!mounted) return;
      final messenger = ScaffoldMessenger.maybeOf(context);
      Navigator.of(context).pop();
      messenger?.showSnackBar(SnackBar(content: Text('Restored: now ${_counts(data['counts'])}.${notes.isNotEmpty ? ' $notes.' : ''}')));
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final info = _info;
    String? described;
    if (info != null) {
      final from = asMap(info['from']);
      final who = [
        if ((from['user'] ?? '') != '' && (from['host'] ?? '') != '') '${from['user']}@${from['host']}' else if ((from['host'] ?? '') != '') '${from['host']}',
        if ((from['platform'] ?? '') != '') '${from['platform']}',
      ].join(', ');
      final files = asMap(info['files']);
      final extra = [
        if (((files['runs'] as num?) ?? 0) > 0) 'run history of ${plural(files['runs'] as num, 'flow')}',
        if (((files['sql'] as num?) ?? 0) > 0) plural(files['sql'] as num, 'SQL file'),
        if (((files['notes'] as num?) ?? 0) > 0) plural(files['notes'] as num, 'note attachment'),
      ].join(', ');
      final pw = info['needsPassphrase'] == true
          ? '${plural((info['passwords'] as num?) ?? 0, 'saved password')} (and locked notes), encrypted with the backup\'s passphrase.'
          : 'No saved passwords in this backup: type them again in the server and connection dialogs afterwards.';
      described = '${_counts(info['counts'])}${extra.isNotEmpty ? ' · $extra' : ''}\n'
          'Made ${when(info['createdAt']).isEmpty ? 'at an unknown time' : when(info['createdAt'])}${who.isNotEmpty ? ' on $who' : ''}.\n$pw'
          '${info['otherSystem'] == true ? '\nIt comes from another system: folders and key files that do not exist here have to be set again; shells fall back to the default.' : ''}';
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      OutlinedButton.icon(
        onPressed: _busy ? null : _pick,
        icon: const Icon(Icons.file_open_outlined),
        label: Text(_fileName.isEmpty ? 'Pick a backup file (.nxbackup)' : _fileName, overflow: TextOverflow.ellipsis),
      ),
      if (described != null) ...[
        const Gap(10),
        Text(described, style: TextStyle(color: nx.text)),
        if (info!['needsPassphrase'] == true) ...[
          const Gap(10),
          TextField(controller: _pass, obscureText: true, autocorrect: false, decoration: const InputDecoration(labelText: 'Passphrase of the backup', hintText: 'Empty = restore without passwords')),
        ],
        const Gap(6),
        RadioGroup<String>(
          groupValue: _mode,
          onChanged: (v) => setState(() => _mode = v ?? _mode),
          child: const Column(children: [
            RadioListTile(
              contentPadding: EdgeInsets.zero,
              value: 'merge',
              title: Text('Merge'),
              subtitle: Text('Adds what is in the backup. Items that exist here with the same id are replaced by the backup\'s; everything else stays.'),
            ),
            RadioListTile(
              contentPadding: EdgeInsets.zero,
              value: 'replace',
              title: Text('Replace everything'),
              subtitle: Text('Agents, servers, flows, SQL connections and settings become exactly what the backup holds. Agents that are not in it are stopped and removed.'),
            ),
          ]),
        ),
      ],
      if (_error != null) Notice(_error!),
      Buttons(end: true, [
        TextButton(onPressed: _busy ? null : () => Navigator.of(context).pop(), child: const Text('Close')),
        FilledButton(
          style: _mode == 'replace' ? FilledButton.styleFrom(backgroundColor: nx.bad, foregroundColor: Theme.of(context).colorScheme.onError) : null,
          onPressed: _busy || info == null ? null : _restore,
          child: _busy ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : const Text('Restore'),
        ),
      ]),
    ]);
  }
}
