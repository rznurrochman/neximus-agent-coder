// The tabs of the SSH Keys menu that edit a file of ~/.ssh: authorized_keys (switch a key on/off, add, remove),
// known_hosts (search, also hashed entries; remove one; forget a host) and config (Host blocks as cards, or the
// whole file as text). Every change sends the file's `version`; a 409 means it changed meanwhile (reloaded).
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../ssh/remote_call.dart';
import 'keys_dialogs.dart';
import 'keys_model.dart';
import 'keys_page.dart';

Widget _note(BuildContext context, String text, {String? file}) {
  final nx = Nx.of(context);
  return Padding(
    padding: EdgeInsets.fromLTRB(pagePadding(context), 12, pagePadding(context), 4),
    child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
      Text(text, style: TextStyle(color: nx.text2)),
      if (file != null) Text(file, style: TextStyle(color: nx.muted, fontFamily: mono, fontSize: 12), overflow: TextOverflow.ellipsis),
    ]),
  );
}

// ---------------------------------------------------------------- authorized_keys

class AuthorizedTab extends StatelessWidget {
  const AuthorizedTab({super.key, required this.model});
  final KeysModel model;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      backgroundColor: Colors.transparent,
      floatingActionButton: FloatingActionButton.extended(onPressed: () => addAuthorizedDialog(context, model), icon: const Icon(Icons.add), label: const Text('Add key')),
      body: ListenableBuilder(
        listenable: model,
        builder: (context, _) => tabBody(context, model, 'authorized', model.authorized, () {
          final a = model.authorized!;
          final entries = asList(a['entries']);
          final meta = model.meta;
          return RefreshIndicator(
            onRefresh: () => model.load('authorized'),
            child: ListView(padding: const EdgeInsets.only(bottom: 96), children: [
              _note(context, 'Keys that may log in to ${meta['user'] ?? 'you'}@${str(meta['hostname']).isEmpty ? 'this machine' : meta['hostname']} over SSH.', file: str(a['file'])),
              if (entries.isEmpty)
                const Padding(
                  padding: EdgeInsets.only(top: 40),
                  child: EmptyState(icon: Icons.no_accounts_outlined, title: 'Nobody can log in here with a key', message: 'Add a public key to let its owner log in to this machine.'),
                )
              else
                for (final e in entries) _row(context, a, e),
            ]),
          );
        }),
      ),
    );
  }

  Widget _row(BuildContext context, M a, M e) {
    final nx = Nx.of(context);
    final index = e['index'];
    Future<void> remove() async {
      if (!await confirm(context, 'Remove this key?', message: 'Its owner can no longer log in here with it.', ok: 'Remove', danger: true) || !context.mounted) return;
      await model.act(context, 'authorized', () async {
        model.set('authorized', asMap(await rawCall('DELETE', '/api/ssh-authorized/$index', query: {'version': str(a['version'])})));
      }, done: 'Removed from authorized_keys');
    }

    if (e['invalid'] == true) {
      return Card(
        child: ListTile(
          leading: Icon(Icons.error_outline, color: nx.bad),
          title: Text('not a key', style: TextStyle(color: nx.bad)),
          subtitle: Text(str(e['raw']), maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontFamily: mono, fontSize: 12)),
          trailing: IconButton(tooltip: 'Remove', icon: Icon(Icons.delete_outline, color: nx.bad), onPressed: remove),
        ),
      );
    }
    final enabled = e['enabled'] == true;
    final label = str(e['label']);
    return Card(
      child: Opacity(
        opacity: enabled ? 1 : 0.6,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 4, 10),
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Row(children: [
              Switch(
                value: enabled,
                onChanged: (v) => model.act(context, 'authorized', () async {
                  model.set('authorized', asMap(await rawCall('PUT', '/api/ssh-authorized/$index', body: {'enabled': v, 'version': a['version']})));
                }, done: v ? 'Key switched on' : 'Key switched off'),
              ),
              const Gap.h(8),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(str(e['comment']).isEmpty ? '(no comment)' : str(e['comment']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
                  const Gap(3),
                  Tag('$label${e['bits'] != null ? ' · ${e['bits']}' : ''}', color: typeColor(context, label)),
                ]),
              ),
              IconButton(tooltip: 'Remove', icon: Icon(Icons.delete_outline, color: nx.bad), onPressed: remove),
            ]),
            Padding(
              padding: const EdgeInsets.only(right: 8, top: 6),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                SelectableText(str(e['fingerprint']), style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.text2)),
                if (str(e['options']).isNotEmpty) ...[
                  const Gap(4),
                  Text('Options: ${e['options']}', style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.warn)),
                ],
                if (!enabled) Text('Switched off (the line is commented out, not deleted)', style: TextStyle(color: nx.muted, fontSize: 12)),
              ]),
            ),
          ]),
        ),
      ),
    );
  }
}

Future<void> addAuthorizedDialog(BuildContext context, KeysModel model) {
  final mine = (model.keys ?? const <M>[]).where((k) => k['publicKey'] != null).toList();
  final line = TextEditingController();
  final f = FormBox();
  return showForm(context, title: 'Allow a key to log in here', builder: (ctx) => StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          if (mine.isNotEmpty) ...[
            DropdownButtonFormField<String>(
              isExpanded: true,
              decoration: deco('One of my keys'),
              items: [
                for (final k in mine) DropdownMenuItem(value: str(k['publicKey']), child: Text('${k['name']} · ${k['comment']}', overflow: TextOverflow.ellipsis)),
              ],
              onChanged: (v) => set(() => line.text = v ?? ''),
            ),
            const Gap(10),
          ],
          TextField(
            controller: line,
            minLines: 3,
            maxLines: 6,
            autocorrect: false,
            style: const TextStyle(fontFamily: mono, fontSize: 12.5),
            decoration: deco('Public key line(s)', hint: 'ssh-ed25519 AAAAC3Nza... someone@laptop'),
          ),
          const Gap(8),
          Align(
            alignment: Alignment.centerLeft,
            child: OutlinedButton.icon(
              onPressed: () async {
                final files = await pickFiles();
                if (files == null) return;
                final lines = <String>[];
                for (final x in files) {
                  if (x.bytes == null || x.size > 64 * 1024) continue;
                  lines.addAll(utf8.decode(x.bytes!, allowMalformed: true).split(RegExp(r'\r?\n')).map((l) => l.trim()).where((l) => l.isNotEmpty && !l.startsWith('#')));
                }
                set(() => line.text = lines.join('\n'));
              },
              icon: const Icon(Icons.attach_file),
              label: const Text('From .pub file(s) of this phone'),
            ),
          ),
          const Gap(8),
          hint(ctx, 'Only paste public keys (they start with ssh-ed25519, ssh-rsa or ecdsa-...). Options such as from="10.0.0.*" may go in front. One key per line.'),
          formFooter(ctx, f, 'Add key', () {
            submitForm(ctx, set, f, () async {
              final lines = line.text.split(RegExp(r'\r?\n')).map((l) => l.trim()).where((l) => l.isNotEmpty && !l.startsWith('#')).toList();
              if (lines.isEmpty) throw 'Paste a public key line first.';
              var added = 0;
              for (final l in lines) {
                model.set('authorized', asMap(await rawCall('POST', '/api/ssh-authorized', body: {'line': l, 'version': model.authorized?['version']})));
                added++;
              }
              if (context.mounted) toast(context, added == 1 ? 'Key added to authorized_keys' : '$added keys added to authorized_keys');
              await model.load('authorized');
              return true;
            });
          }),
        ]);
      }));
}

// ---------------------------------------------------------------- known_hosts

class KnownTab extends StatefulWidget {
  const KnownTab({super.key, required this.model});
  final KeysModel model;
  @override
  State<KnownTab> createState() => _KnownTabState();
}

class _KnownTabState extends State<KnownTab> {
  KeysModel get model => widget.model;
  late final _search = TextEditingController(text: model.knownQuery);
  Timer? _debounce;

  @override
  void dispose() {
    _debounce?.cancel();
    _search.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    return Scaffold(
      backgroundColor: Colors.transparent,
      floatingActionButton: FloatingActionButton.extended(
        onPressed: () => forgetDialog(context, model, model.knownQuery),
        icon: const Icon(Icons.delete_sweep_outlined),
        label: const Text('Forget host…'),
      ),
      body: Column(children: [
        Padding(
          padding: EdgeInsets.fromLTRB(pad, 10, pad, 4),
          child: SearchField(
            controller: _search,
            hint: 'Find a host (finds hashed entries too)',
            onChanged: (v) {
              _debounce?.cancel();
              _debounce = Timer(const Duration(milliseconds: 250), () {
                model.knownQuery = v.trim();
                model.load('known');
              });
            },
          ),
        ),
        Expanded(
          child: ListenableBuilder(
            listenable: model,
            builder: (context, _) => tabBody(context, model, 'known', model.known, () {
              final k = model.known!;
              final q = model.knownQuery;
              final all = asList(k['entries']);
              final list = q.isEmpty ? all : all.where((e) => e['match'] == true).toList();
              return RefreshIndicator(
                onRefresh: () => model.load('known'),
                child: ListView.builder(
                  padding: const EdgeInsets.only(bottom: 96),
                  itemCount: list.length + 1,
                  itemBuilder: (context, i) {
                    if (i == 0) {
                      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                        Padding(
                          padding: EdgeInsets.symmetric(horizontal: pad),
                          child: Text(str(k['file']), style: TextStyle(color: nx.muted, fontFamily: mono, fontSize: 12), overflow: TextOverflow.ellipsis),
                        ),
                        if (all.isEmpty)
                          const Padding(
                            padding: EdgeInsets.only(top: 40),
                            child: EmptyState(icon: Icons.verified_user_outlined, title: 'No trusted servers yet', message: 'ssh adds a server here the first time you connect and accept its host key.'),
                          )
                        else if (q.isNotEmpty && list.isEmpty)
                          Padding(padding: EdgeInsets.all(pad), child: Text('No entry for $q.', style: TextStyle(color: nx.muted)))
                        else if (q.isNotEmpty)
                          Padding(
                            padding: EdgeInsets.fromLTRB(pad, 8, pad, 4),
                            child: Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
                              Text('${list.length} entr${list.length == 1 ? 'y' : 'ies'} for $q.'),
                              OutlinedButton.icon(
                                style: OutlinedButton.styleFrom(foregroundColor: nx.bad),
                                onPressed: () => forgetDialog(context, model, q),
                                icon: const Icon(Icons.delete_sweep_outlined, size: 18),
                                label: Text('Forget $q', overflow: TextOverflow.ellipsis),
                              ),
                            ]),
                          ),
                      ]);
                    }
                    return _row(context, k, list[i - 1], q);
                  },
                ),
              );
            }),
          ),
        ),
      ]),
    );
  }

  Widget _row(BuildContext context, M k, M e, String q) {
    final nx = Nx.of(context);
    final label = str(e['label']);
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 4, 10),
        child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                if (e['hashed'] == true) ...[
                  Tag('hashed', color: nx.muted),
                  if (e['match'] == true && q.isNotEmpty) Text(q, style: const TextStyle(fontWeight: FontWeight.w600)),
                ] else
                  for (final h in strList(e['hosts'])) Text(h, style: const TextStyle(fontFamily: mono, fontSize: 13, fontWeight: FontWeight.w600)),
                if (str(e['marker']).isNotEmpty) Tag(str(e['marker']), color: nx.warn),
                Tag(label, color: typeColor(context, label)),
              ]),
              const Gap(6),
              SelectableText(str(e['fingerprint']), style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.text2)),
            ]),
          ),
          IconButton(
            tooltip: 'Remove',
            icon: Icon(Icons.delete_outline, color: nx.bad),
            onPressed: () async {
              if (!await confirm(context, 'Remove this entry?', message: 'The next connection to this host asks to trust its key again.', ok: 'Remove', danger: true) || !context.mounted) return;
              await model.act(context, 'known', () => rawCall('DELETE', '/api/ssh-known-hosts/${e['index']}', query: {'version': str(k['version'])}), done: 'Removed from known_hosts');
            },
          ),
        ]),
      ),
    );
  }
}

Future<void> forgetDialog(BuildContext context, KeysModel model, String host) {
  final c = TextEditingController(text: host);
  final f = FormBox();
  return showForm(context, title: 'Forget a host', builder: (ctx) => StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          hint(ctx, 'Removes every known_hosts entry of the host, hashed ones too (like ssh-keygen -R). Do this after a server was reinstalled; the next connection asks to trust its new key. The old file is kept as known_hosts.old.'),
          TextField(controller: c, autofocus: true, autocorrect: false, keyboardType: TextInputType.url, decoration: deco('Host', hint: 'example.com or [example.com]:2222')),
          formFooter(ctx, f, 'Forget', danger: true, () {
            submitForm(ctx, set, f, () async {
              final r = asMap(await rawCall('POST', '/api/ssh-known-hosts/forget', body: {'host': c.text, 'version': model.known?['version']}));
              final n = (r['removed'] as num?)?.toInt() ?? 0;
              if (context.mounted) toast(context, 'Forgot ${c.text} ($n entr${n == 1 ? 'y' : 'ies'})');
              model.knownQuery = '';
              await model.load('known');
              return true;
            });
          }),
        ]);
      }));
}

// ---------------------------------------------------------------- config

class ConfigTab extends StatefulWidget {
  const ConfigTab({super.key, required this.model});
  final KeysModel model;
  @override
  State<ConfigTab> createState() => _ConfigTabState();
}

class _ConfigTabState extends State<ConfigTab> {
  KeysModel get model => widget.model;
  bool _raw = false;
  final _text = TextEditingController();
  bool _saving = false;

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  Future<void> _saveRaw() async {
    setState(() => _saving = true);
    final ok = await model.act(context, 'config', () async {
      model.set('config', asMap(await rawCall('PUT', '/api/ssh-config-file', body: {'text': _text.text, 'version': model.config?['version']})));
    }, done: '~/.ssh/config saved');
    if (!mounted) return;
    setState(() {
      _saving = false;
      if (ok) _raw = false;
    });
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    return Scaffold(
      backgroundColor: Colors.transparent,
      floatingActionButton: _raw ? null : FloatingActionButton.extended(onPressed: () => hostDialog(context, model, null), icon: const Icon(Icons.add), label: const Text('Add host')),
      body: ListenableBuilder(
        listenable: model,
        builder: (context, _) => tabBody(context, model, 'config', model.config, () {
          final c = model.config!;
          final blocks = asList(c['blocks']);
          final hosts = blocks.where((b) => b['kind'] == 'host').toList();
          final others = blocks.where((b) => b['kind'] != 'host').toList();
          final bar = Padding(
            padding: EdgeInsets.fromLTRB(pad, 10, pad, 4),
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              SegmentedButton<bool>(
                segments: const [
                  ButtonSegment(value: false, label: Text('Hosts'), icon: Icon(Icons.dns_outlined)),
                  ButtonSegment(value: true, label: Text('Edit as text'), icon: Icon(Icons.edit_note)),
                ],
                selected: {_raw},
                onSelectionChanged: (s) => setState(() {
                  _raw = s.first;
                  if (_raw) _text.text = str(c['text']);
                }),
              ),
              const Gap(6),
              Text('${c['file']} · the previous version is kept as config.neximus.bak', style: TextStyle(color: nx.muted, fontSize: 12)),
            ]),
          );
          if (_raw) {
            return Column(children: [
              bar,
              Expanded(
                child: Padding(
                  padding: EdgeInsets.fromLTRB(pad, 6, pad, 0),
                  child: TextField(
                    controller: _text,
                    expands: true,
                    maxLines: null,
                    autocorrect: false,
                    enableSuggestions: false,
                    keyboardType: TextInputType.multiline,
                    textAlignVertical: TextAlignVertical.top,
                    style: const TextStyle(fontFamily: mono, fontSize: 12.5),
                    decoration: const InputDecoration(),
                  ),
                ),
              ),
              Padding(
                padding: EdgeInsets.fromLTRB(pad, 8, pad, 8),
                child: OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
                  TextButton(onPressed: () => setState(() => _raw = false), child: const Text('Cancel')),
                  FilledButton(onPressed: _saving ? null : _saveRaw, child: const Text('Save config')),
                ]),
              ),
            ]);
          }
          return RefreshIndicator(
            onRefresh: () => model.load('config'),
            child: ListView(padding: const EdgeInsets.only(bottom: 96), children: [
              bar,
              if (hosts.isEmpty)
                const Padding(
                  padding: EdgeInsets.only(top: 30),
                  child: EmptyState(
                    icon: Icons.dns_outlined,
                    title: 'No Host aliases yet',
                    message: 'A Host block gives a server a short name: ssh myserver instead of ssh -p 2222 me@203.0.113.5.',
                  ),
                )
              else
                AdaptiveGrid(minItemWidth: 330, children: [for (final b in hosts) _hostCard(context, c, b)]),
              if (others.isNotEmpty) ...[
                Padding(
                  padding: EdgeInsets.fromLTRB(pad, 12, pad, 6),
                  child: Text('Other blocks (edit them as text)', style: TextStyle(color: nx.text2, fontWeight: FontWeight.w600)),
                ),
                for (final b in others) Padding(padding: EdgeInsets.fromLTRB(pad, 0, pad, 8), child: MonoBlock(strList(b['lines']).join('\n'))),
              ],
            ]),
          );
        }),
      ),
    );
  }

  Widget _hostCard(BuildContext context, M c, M b) {
    final nx = Nx.of(context);
    final f = asMap(b['fields']);
    final patterns = strList(b['patterns']);
    final rows = [for (final k in ['HostName', 'User', 'Port', 'IdentityFile', 'ProxyJump']) if (str(f[k]).isNotEmpty) (k, str(f[k]))];
    final extra = strList(b['other']).where((l) => l.isNotEmpty && !l.startsWith('#')).length;
    return Card(
      margin: EdgeInsets.zero,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: () => hostDialog(context, model, b),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 4, 8),
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Row(children: [
              Container(
                width: 36,
                height: 36,
                decoration: BoxDecoration(color: nx.accentSoft, borderRadius: BorderRadius.circular(10)),
                child: Icon(Icons.terminal, color: nx.accent2, size: 20),
              ),
              const Gap.h(10),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(patterns.join(' '), style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15), overflow: TextOverflow.ellipsis),
                  Text(
                    '${str(f['User']).isEmpty ? '' : '${f['User']}@'}${str(f['HostName']).isEmpty ? (patterns.isEmpty ? '' : patterns.first) : f['HostName']}${str(f['Port']).isEmpty ? '' : ':${f['Port']}'}',
                    style: TextStyle(color: nx.muted, fontSize: 12.5),
                    overflow: TextOverflow.ellipsis,
                  ),
                ]),
              ),
              IconButton(tooltip: 'Edit', icon: const Icon(Icons.edit_outlined), onPressed: () => hostDialog(context, model, b)),
              IconButton(
                tooltip: 'Delete',
                icon: Icon(Icons.delete_outline, color: nx.bad),
                onPressed: () async {
                  if (!await confirm(context, 'Delete Host ${patterns.join(' ')}?', ok: 'Delete', danger: true) || !context.mounted) return;
                  await model.act(context, 'config', () async {
                    model.set('config', asMap(await rawCall('DELETE', '/api/ssh-config-file/hosts/${b['index']}', query: {'version': str(c['version'])})));
                  }, done: 'Host removed');
                },
              ),
            ]),
            const Gap(6),
            for (final (k, v) in rows) Padding(padding: const EdgeInsets.only(right: 8), child: KV(k, v, mono: true)),
            if (extra > 0) Text('+ $extra other option${extra == 1 ? '' : 's'}', style: TextStyle(color: nx.muted, fontSize: 12)),
          ]),
        ),
      ),
    );
  }
}

/// Adds (b == null) or edits a Host block.
Future<void> hostDialog(BuildContext context, KeysModel model, M? b) {
  final fields = asMap(b?['fields']);
  final patterns = TextEditingController(text: strList(b?['patterns']).join(' '));
  final ctl = {for (final k in ['HostName', 'Port', 'User', 'ProxyJump', 'IdentityFile']) k: TextEditingController(text: str(fields[k]))};
  final other = TextEditingController(text: strList(b?['other']).join('\n'));
  final keyFiles = (model.keys ?? const <M>[]).where((k) => k['hasPrivate'] == true).map((k) => '~/.ssh/${k['name']}').toList();
  final f = FormBox();
  return showForm(context, title: b == null ? 'Add a Host' : 'Edit Host ${strList(b['patterns']).join(' ')}', builder: (ctx) => StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          TextField(controller: patterns, autocorrect: false, decoration: deco('Host', hint: 'myserver', helper: 'The short name; several names separated by spaces')),
          const Gap(10),
          TextField(controller: ctl['HostName'], autocorrect: false, keyboardType: TextInputType.url, decoration: deco('HostName', hint: '203.0.113.5 or server.example.com')),
          const Gap(10),
          TextField(controller: ctl['Port'], keyboardType: TextInputType.number, decoration: deco('Port', hint: '22')),
          const Gap(10),
          TextField(controller: ctl['User'], autocorrect: false, decoration: deco('User')),
          const Gap(10),
          TextField(controller: ctl['ProxyJump'], autocorrect: false, decoration: deco('ProxyJump (optional)', hint: 'bastion')),
          const Gap(10),
          TextField(
            controller: ctl['IdentityFile'],
            autocorrect: false,
            decoration: deco('IdentityFile', hint: '~/.ssh/id_ed25519', helper: 'The key to log in with',
                suffix: keyFiles.isEmpty
                    ? null
                    : PopupMenuButton<String>(
                        tooltip: 'My keys',
                        icon: const Icon(Icons.key_outlined),
                        onSelected: (v) => set(() => ctl['IdentityFile']!.text = v),
                        itemBuilder: (_) => [for (final k in keyFiles) PopupMenuItem(value: k, child: Text(k))],
                      )),
          ),
          const Gap(10),
          TextField(
            controller: other,
            minLines: 3,
            maxLines: 8,
            autocorrect: false,
            style: const TextStyle(fontFamily: mono, fontSize: 12.5),
            decoration: deco('Other options', helper: 'One per line, e.g. ServerAliveInterval 30'),
          ),
          formFooter(ctx, f, 'Save', () {
            submitForm(ctx, set, f, () async {
              final body = {
                'block': {
                  'patterns': patterns.text,
                  'fields': {for (final e in ctl.entries) e.key: e.value.text},
                  'other': other.text,
                },
                'version': model.config?['version'],
              };
              final r = b == null
                  ? await rawCall('POST', '/api/ssh-config-file/hosts', body: body)
                  : await rawCall('PUT', '/api/ssh-config-file/hosts/${b['index']}', body: body);
              model.set('config', asMap(r));
              if (context.mounted) toast(context, b == null ? 'Host added' : 'Host saved');
              return true;
            });
          }),
        ]);
      }));
}
