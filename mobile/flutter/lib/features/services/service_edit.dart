// New / Edit service (web/js/linux.js openDialog): a form for the common settings, or the unit file as text; the
// form is used when the file has nothing the form would lose. Saves with PUT …/services/NAME {scope, text, create,
// enable, start}.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'linux_api.dart';
import 'linux_host.dart';
import 'ui_bits.dart';

const _unitKeys = {
  'Unit': ['Description', 'After'],
  'Service': ['Type', 'User', 'WorkingDirectory', 'Environment', 'ExecStart', 'Restart', 'RestartSec'],
  'Install': ['WantedBy'],
};

/// The form's values of a unit file, or null when the file has anything the form would lose.
Map<String, dynamic>? parseUnit(String text) {
  final out = <String, dynamic>{'environment': <String>[]};
  final seen = <String>{};
  String? section;
  for (final raw in text.replaceAll('\r\n', '\n').split('\n')) {
    final line = raw.trim();
    if (line.isEmpty) continue;
    if (line.startsWith('#') || line.startsWith(';') || line.endsWith('\\')) return null;
    final head = RegExp(r'^\[(\w+)\]$').firstMatch(line);
    if (head != null) {
      if (!_unitKeys.containsKey(head.group(1))) return null;
      section = head.group(1);
      continue;
    }
    final m = RegExp(r'^([A-Za-z]+)\s*=\s*(.*)$').firstMatch(line);
    if (m == null || section == null || !_unitKeys[section]!.contains(m.group(1))) return null;
    final key = m.group(1)!, value = m.group(2)!;
    if (key == 'Environment') {
      for (final t in RegExp(r'"((?:[^"\\]|\\.)*)"|(\S+)').allMatches(value)) {
        (out['environment'] as List<String>).add(t.group(1) != null ? t.group(1)!.replaceAllMapped(RegExp(r'\\(.)'), (x) => x.group(1)!) : t.group(2)!);
      }
      continue;
    }
    if (!seen.add(key)) return null;
    out[key[0].toLowerCase() + key.substring(1)] = value;
  }
  return out;
}

class ServiceEditPage extends StatefulWidget {
  const ServiceEditPage({super.key, required this.c, required this.scope, this.unit});
  final LinuxCtx c;
  /// 'system' or 'user'
  final String scope;
  /// the unit to edit (null: a new one)
  final Map<String, dynamic>? unit;

  /// Opens the page; answers true when saved.
  static Future<bool?> open(BuildContext context, LinuxCtx c, String scope, [Map<String, dynamic>? unit]) =>
      Navigator.of(context).push<bool>(MaterialPageRoute(builder: (_) => ServiceEditPage(c: c, scope: scope, unit: unit)));

  @override
  State<ServiceEditPage> createState() => _ServiceEditPageState();
}

class _ServiceEditPageState extends State<ServiceEditPage> {
  final name = TextEditingController();
  final description = TextEditingController();
  final execStart = TextEditingController();
  final workingDirectory = TextEditingController();
  final user = TextEditingController();
  final environment = TextEditingController();
  final restartSec = TextEditingController();
  final after = TextEditingController();
  final wantedBy = TextEditingController();
  final text = TextEditingController();
  String type = 'simple', restart = 'no';
  bool enable = true, start = true;
  String mode = 'form';
  String? error, hint, note;
  Map<String, dynamic>? file;
  bool loading = false, saving = false;

  bool get isUser => widget.scope == 'user';
  bool get edit => widget.unit != null;

  @override
  void initState() {
    super.initState();
    if (edit) {
      _load();
    } else {
      _fill({'type': 'simple', 'restart': 'on-failure', 'restartSec': '5', 'after': isUser ? '' : 'network.target', 'wantedBy': isUser ? 'default.target' : 'multi-user.target', 'environment': <String>[]});
      hint = isUser ? 'Saved in ~/.config/systemd/user of ${widget.c.user}.' : 'Saved in /etc/systemd/system.';
    }
  }

  Future<void> _load() async {
    setState(() => loading = true);
    final u = widget.unit!;
    try {
      final f = asMap(await widget.c.request(context, 'GET', '${widget.c.base}/services/${Uri.encodeComponent('${u['name']}')}/file', query: {'scope': widget.scope}));
      file = f;
      name.text = '${u['name']}';
      text.text = '${f['text'] ?? ''}';
      final parsed = parseUnit(text.text);
      if (parsed != null) _fill(parsed);
      mode = parsed != null ? 'form' : 'file';
      note = parsed != null ? null : 'This unit file uses settings the form does not cover, so it opens as a file.';
      enable = u['state'] == 'enabled';
      start = false;
      hint = f['custom'] == true
          ? 'File: ${f['path']}'
          : 'This unit comes from a package (${f['path']}). Saving writes a full copy to ${f['admin']}, which takes over from it. Delete that copy later to go back to the package\'s version.';
    } catch (e) {
      error = '$e';
    }
    if (mounted) setState(() => loading = false);
  }

  void _fill(Map<String, dynamic> v) {
    description.text = '${v['description'] ?? ''}';
    execStart.text = '${v['execStart'] ?? ''}';
    workingDirectory.text = '${v['workingDirectory'] ?? ''}';
    user.text = '${v['user'] ?? ''}';
    environment.text = (v['environment'] as List? ?? []).join('\n');
    type = ['simple', 'exec', 'forking', 'oneshot', 'notify'].contains(v['type']) ? v['type'] as String : 'simple';
    restart = ['no', 'on-failure', 'always', 'on-abnormal'].contains(v['restart']) ? v['restart'] as String : 'no';
    restartSec.text = '${v['restartSec'] ?? ''}';
    after.text = '${v['after'] ?? ''}';
    wantedBy.text = '${v['wantedBy'] ?? ''}';
  }

  String _unitFromForm() {
    final n = name.text.trim();
    final env = environment.text
        .split('\n')
        .map((l) => l.trim())
        .where((l) => l.isNotEmpty && l.contains('='))
        .map((l) => RegExp(r'[\s"\\]').hasMatch(l) ? 'Environment="${l.replaceAllMapped(RegExp(r'[\\"]'), (m) => '\\${m.group(0)}')}"' : 'Environment=$l');
    final lines = <String?>[
      '[Unit]',
      'Description=${description.text.trim().isNotEmpty ? description.text.trim() : n.replaceAll(RegExp(r'\.service$'), '')}',
      after.text.trim().isNotEmpty ? 'After=${after.text.trim()}' : null,
      '',
      '[Service]',
      'Type=$type',
      !isUser && user.text.trim().isNotEmpty ? 'User=${user.text.trim()}' : null,
      workingDirectory.text.trim().isNotEmpty ? 'WorkingDirectory=${workingDirectory.text.trim()}' : null,
      ...env,
      'ExecStart=${execStart.text.trim()}',
      'Restart=$restart',
      restart != 'no' && restartSec.text.trim().isNotEmpty ? 'RestartSec=${restartSec.text.trim()}' : null,
      '',
      '[Install]',
      'WantedBy=${wantedBy.text.trim().isNotEmpty ? wantedBy.text.trim() : (isUser ? 'default.target' : 'multi-user.target')}',
    ];
    return '${lines.whereType<String>().join('\n')}\n';
  }

  void _setMode(String m) {
    if (m == mode) return;
    if (m == 'file') {
      text.text = _unitFromForm();
    } else {
      final parsed = parseUnit(text.text);
      if (parsed == null) {
        setState(() => error = 'The file uses settings the form does not cover. Keep editing it as a file.');
        return;
      }
      _fill(parsed);
    }
    setState(() {
      mode = m;
      error = null;
      note = null;
    });
  }

  Future<void> _save() async {
    final n = name.text.trim();
    if (n.isEmpty) return setState(() => error = 'Type a name.');
    if (mode == 'form' && execStart.text.trim().isEmpty) return setState(() => error = 'Type the command the service runs.');
    final body = {'scope': widget.scope, 'text': mode == 'form' ? _unitFromForm() : text.text, 'create': !edit, 'enable': enable, 'start': start};
    setState(() {
      saving = true;
      error = null;
    });
    try {
      final info = asMap(await widget.c.request(context, 'PUT', '${widget.c.base}/services/${Uri.encodeComponent(n)}', body: body));
      final short = '${info['name'] ?? n}'.replaceAll(RegExp(r'\.service$'), '');
      if (!mounted) return;
      if (info['warning'] != null && '${info['warning']}'.isNotEmpty) {
        toast(context, '${info['warning']}', error: true);
      } else if (info['active'] == 'failed') {
        toast(context, '$short was saved but failed to start. Open "Status & logs" to see why.', error: true);
      } else {
        toast(context, '$short saved${start ? ' (${info['active']})' : ''}');
      }
      // disabling at boot is the one switch the save itself doesn't do
      if (edit && !enable && info['state'] == 'enabled') {
        try {
          if (mounted) await widget.c.request(context, 'POST', '${widget.c.base}/services/${Uri.encodeComponent('${info['name']}')}/action/disable', body: {'scope': widget.scope});
        } catch (e) {
          if (mounted) toast(context, '$e', error: true);
        }
      }
      if (mounted) Navigator.pop(context, true);
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  Widget _field(TextEditingController c, String label, {String? hint, bool monoFont = false, int lines = 1, String? helper}) => Padding(
        padding: const EdgeInsets.only(bottom: 10),
        child: TextField(
          controller: c,
          minLines: lines,
          maxLines: lines == 1 ? 1 : lines + 4,
          autocorrect: false,
          enableSuggestions: false,
          style: monoFont ? const TextStyle(fontFamily: mono, fontSize: 13) : null,
          decoration: InputDecoration(labelText: label, hintText: hint, helperText: helper, helperMaxLines: 3),
        ),
      );

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final short = '${widget.unit?['name'] ?? ''}'.replaceAll(RegExp(r'\.service$'), '');
    final title = edit ? 'Edit $short' : (isUser ? 'New user service' : 'New service');
    final running = widget.unit?['active'] == 'active';
    return NxPage(
      title: title,
      actions: [PageAction(Icons.save_outlined, 'Save', saving || loading ? null : _save, primary: true)],
      body: loading
          ? const LoadingView()
          : ListView(
              padding: EdgeInsets.fromLTRB(pagePadding(context), 12, pagePadding(context), 32 + MediaQuery.viewInsetsOf(context).bottom),
              children: [
                MaxWidth(
                  max: 760,
                  child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                    TextField(
                      controller: name,
                      readOnly: edit,
                      autocorrect: false,
                      decoration: InputDecoration(labelText: 'Name', hintText: 'myapp (.service is added)', helperText: edit ? null : 'Letters, digits and - _ . @'),
                    ),
                    const Gap(10),
                    SegmentedButton<String>(
                      segments: const [ButtonSegment(value: 'form', label: Text('Form'), icon: Icon(Icons.tune)), ButtonSegment(value: 'file', label: Text('Unit file'), icon: Icon(Icons.description_outlined))],
                      selected: {mode},
                      onSelectionChanged: (s) => _setMode(s.first),
                    ),
                    if (note != null) ...[const Gap(8), Text(note!, style: TextStyle(color: nx.warn))],
                    const Gap(12),
                    if (mode == 'form') ...[
                      _field(description, 'Description'),
                      _field(execStart, 'Command (ExecStart)', hint: '/usr/bin/node /srv/app/server.js', monoFont: true, helper: 'The full path of the program and its arguments'),
                      _field(workingDirectory, 'Working directory', hint: '/srv/app', monoFont: true),
                      if (!isUser) _field(user, 'Run as user', hint: 'empty: root', monoFont: true),
                      _field(environment, 'Environment (one NAME=value per line)', monoFont: true, lines: 3),
                      Wrap(spacing: 10, runSpacing: 10, children: [
                        SizedBox(width: 200, child: Pick<String>(label: 'Type', value: type, items: const [('simple', 'simple'), ('exec', 'exec'), ('forking', 'forking'), ('oneshot', 'oneshot'), ('notify', 'notify')], onChanged: (v) => setState(() => type = v))),
                        SizedBox(width: 200, child: Pick<String>(label: 'Restart', value: restart, items: const [('no', 'no'), ('on-failure', 'on-failure'), ('always', 'always'), ('on-abnormal', 'on-abnormal')], onChanged: (v) => setState(() => restart = v))),
                        if (restart != 'no') SizedBox(width: 160, child: TextField(controller: restartSec, keyboardType: TextInputType.number, decoration: const InputDecoration(labelText: 'Restart after (s)'))),
                      ]),
                      const Gap(10),
                      _field(after, 'Start after', hint: 'network.target', monoFont: true),
                      _field(wantedBy, 'Wanted by (at boot)', hint: isUser ? 'default.target' : 'multi-user.target', monoFont: true),
                    ] else
                      TextField(
                        controller: text,
                        minLines: 14,
                        maxLines: null,
                        autocorrect: false,
                        enableSuggestions: false,
                        keyboardType: TextInputType.multiline,
                        style: const TextStyle(fontFamily: mono, fontSize: 13),
                        decoration: InputDecoration(labelText: file == null ? 'Unit file' : 'Unit file (${file!['custom'] == true ? file!['path'] : file!['admin']})', alignLabelWithHint: true),
                      ),
                    const Gap(6),
                    SwitchListTile(contentPadding: EdgeInsets.zero, title: const Text('Start at boot (enable)'), value: enable, onChanged: (v) => setState(() => enable = v)),
                    SwitchListTile(
                      contentPadding: EdgeInsets.zero,
                      title: Text(edit && running ? 'Restart it now, so the changes take effect' : 'Start it now'),
                      value: start,
                      onChanged: (v) => setState(() => start = v),
                    ),
                    if (hint != null) Text(hint!, style: TextStyle(color: nx.muted, fontSize: 12.5)),
                    if (error != null) ...[const Gap(10), Text(error!, style: TextStyle(color: nx.bad))],
                    const Gap(16),
                    FilledButton.icon(onPressed: saving ? null : _save, icon: saving ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.save_outlined), label: const Text('Save')),
                  ]),
                ),
              ],
            ),
    );
  }
}
