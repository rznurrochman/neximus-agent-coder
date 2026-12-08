// The dialogs of My keys (web/js/keys.js): new key, import, install on a server, test a login, the private key,
// comment, passphrase, .pub, rename, delete, and the key's action sheet.
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';

import '../../core/phone_files.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import '../ssh/remote_call.dart';
import 'keys_model.dart';

// ---------------------------------------------------------------- form plumbing

/// The busy flag and error line of a form sheet.
class FormBox {
  String? error;
  bool busy = false;
}

/// Runs [fn] (true: close the sheet), with the error shown in the form.
Future<void> submitForm(BuildContext ctx, StateSetter set, FormBox f, Future<bool> Function() fn) async {
  set(() {
    f.busy = true;
    f.error = null;
  });
  var close = false;
  try {
    close = await fn();
  } on RemoteCancelled {
    close = false;
  } catch (e) {
    f.error = '$e';
  }
  if (!ctx.mounted) return;
  if (close) {
    Navigator.pop(ctx, true);
    return;
  }
  set(() => f.busy = false);
}

/// The error line and the Cancel / submit buttons at the bottom of a form.
Widget formFooter(BuildContext ctx, FormBox f, String label, VoidCallback? onPressed, {bool danger = false, String cancel = 'Cancel'}) {
  final nx = Nx.of(ctx);
  return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
    if (f.error != null) Padding(padding: const EdgeInsets.only(top: 10), child: Text(f.error!, style: TextStyle(color: nx.bad))),
    const Gap(14),
    OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, overflowSpacing: 6, children: [
      TextButton(onPressed: () => Navigator.pop(ctx), child: Text(cancel)),
      if (label.isNotEmpty)
        FilledButton(
          style: danger ? FilledButton.styleFrom(backgroundColor: nx.bad) : null,
          onPressed: f.busy ? null : onPressed,
          child: f.busy ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : Text(label),
        ),
    ]),
  ]);
}

InputDecoration deco(String label, {String? hint, String? helper, Widget? suffix}) =>
    InputDecoration(labelText: label, hintText: hint, helperText: helper, helperMaxLines: 3, suffixIcon: suffix);

Widget hint(BuildContext context, String text) => Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: Text(text, style: TextStyle(color: Nx.of(context).text2, fontSize: 13)),
    );

/// A saved SSH server picker (or how to add one).
Widget serverPicker(BuildContext ctx, List<M> servers, String? value, ValueChanged<String?> onChanged) {
  if (servers.isEmpty) {
    return Card(
      margin: EdgeInsets.zero,
      child: ListTile(
        leading: const Icon(Icons.dns_outlined),
        title: const Text('No saved SSH servers'),
        subtitle: const Text('Add one in the SSH menu first.'),
        trailing: TextButton(
            onPressed: () {
              Navigator.pop(ctx);
              Shell.open(ctx, 'ssh');
            },
            child: const Text('Open SSH')),
      ),
    );
  }
  return DropdownButtonFormField<String>(
    initialValue: value,
    isExpanded: true,
    decoration: deco('Server'),
    items: [
      for (final s in servers)
        DropdownMenuItem(
          value: str(s['id']),
          child: Text('${s['name']} (${str(s['username']).isEmpty ? '' : '${s['username']}@'}${s['host']})', overflow: TextOverflow.ellipsis),
        ),
    ],
    onChanged: onChanged,
  );
}

Future<void> rawDelete(String name) => rawCall('DELETE', '/api/ssh-keys/${enc(name)}');

// ---------------------------------------------------------------- the key's actions

Future<void> keyMenu(BuildContext context, KeysModel model, M k) {
  final name = str(k['name']);
  final hasPrivate = k['hasPrivate'] == true;
  return showActions(context, title: name, actions: [
    PageAction(Icons.copy, 'Copy public key', (k['publicKey'] != null || k['hasPublic'] == true) ? () => copyPublicKey(context, name) : null),
    PageAction(Icons.upload_outlined, 'Install on server', k['publicKey'] != null ? () => installDialog(context, model, name) : null),
    PageAction(Icons.login, 'Test login', hasPrivate ? () => testDialog(context, model, name) : null),
    PageAction(Icons.drive_file_rename_outline, 'Rename…', () => renameDialog(context, model, name)),
    PageAction(Icons.notes, 'Edit comment', () => commentDialog(context, model, name)),
    if (hasPrivate) PageAction(Icons.password, k['encrypted'] == true ? 'Change passphrase' : 'Add a passphrase', () => passphraseDialog(context, model, name)),
    if (hasPrivate && k['hasPublic'] != true) PageAction(Icons.note_add_outlined, 'Make .pub', () => makePublicDialog(context, model, name)),
    if (hasPrivate) PageAction(Icons.shield_outlined, 'Fix permissions (600)', () => fixPermissions(context, model, name)),
    if (hasPrivate) PageAction(Icons.visibility_outlined, 'Show private key…', () => privateDialog(context, name)),
    PageAction(Icons.delete_outline, 'Delete (to the trash)', () => deleteKey(context, model, k), primary: true),
  ]);
}

Future<void> copyPublicKey(BuildContext context, String name) async {
  try {
    final r = asMap(await rawCall('GET', '/api/ssh-keys/${enc(name)}/public'));
    if (context.mounted) {
      copyText(context, str(r['publicKey']));
      toast(context, 'Public key of $name copied');
    }
  } catch (e) {
    if (context.mounted) toast(context, '$e'.contains('passphrase') ? '$e' : 'Could not copy: $e', error: true);
  }
}

Future<void> fixPermissions(BuildContext context, KeysModel model, String name) =>
    model.act(context, 'keys', () => rawCall('POST', '/api/ssh-keys/${enc(name)}/fix-permissions', body: {}), done: 'Permissions of $name fixed');

Future<void> deleteKey(BuildContext context, KeysModel model, M k) async {
  final name = str(k['name']);
  final used = strList(k['usedBy']), cfg = strList(k['inConfig']);
  final warn = [
    if (used.isNotEmpty) 'Used by saved server${used.length > 1 ? 's' : ''} ${used.join(', ')}: ${used.length > 1 ? 'they' : 'it'} can no longer log in with it.',
    if (cfg.isNotEmpty) 'Named in ~/.ssh/config: ${cfg.join(', ')}.',
  ];
  final ok = await confirm(context, 'Delete $name?', message: ['The key files go to the trash.', ...warn].join('\n'), ok: 'Delete', danger: true);
  if (!ok || !context.mounted) return;
  await model.act(context, 'keys', () => rawDelete(name), done: '$name moved to the trash');
}

// ---------------------------------------------------------------- new key

Future<void> newKeyDialog(BuildContext context, KeysModel model) {
  final meta = model.meta;
  String suggest(String type) {
    final base = 'id_$type';
    final keys = model.keys ?? const <M>[];
    if (!keys.any((k) => k['name'] == base)) return base;
    for (var i = 2;; i++) {
      if (!keys.any((k) => k['name'] == '${base}_$i')) return '${base}_$i';
    }
  }

  const bitsOf = {'rsa': [4096, 3072, 2048], 'ecdsa': [521, 384, 256]};
  var type = 'ed25519';
  int? bits;
  final name = TextEditingController(text: suggest(type));
  final comment = TextEditingController(text: '${meta['user'] ?? 'me'}@${str(meta['hostname']).isEmpty ? 'pc' : meta['hostname']}');
  final pass = TextEditingController(), pass2 = TextEditingController();
  final f = FormBox();
  return showForm(context, title: 'New SSH key', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        DropdownButtonFormField<String>(
          initialValue: type,
          isExpanded: true,
          decoration: deco('Type'),
          items: const [
            DropdownMenuItem(value: 'ed25519', child: Text('ED25519 (recommended)')),
            DropdownMenuItem(value: 'rsa', child: Text('RSA')),
            DropdownMenuItem(value: 'ecdsa', child: Text('ECDSA')),
          ],
          onChanged: (v) => set(() {
            type = v ?? 'ed25519';
            bits = bitsOf[type]?.first;
            if (RegExp(r'^id_(ed25519|rsa|ecdsa)(_\d+)?$').hasMatch(name.text)) name.text = suggest(type);
          }),
        ),
        if (bitsOf[type] != null) ...[
          const Gap(10),
          DropdownButtonFormField<int>(
            key: ValueKey(type),
            initialValue: bits ?? bitsOf[type]!.first,
            isExpanded: true,
            decoration: deco('Size'),
            items: [for (final b in bitsOf[type]!) DropdownMenuItem(value: b, child: Text('$b bits'))],
            onChanged: (v) => set(() => bits = v),
          ),
        ],
        const Gap(10),
        TextField(controller: name, autocorrect: false, decoration: deco('File name', helper: 'In ${model.dir.isEmpty ? '~/.ssh' : model.dir}')),
        const Gap(10),
        TextField(controller: comment, autocorrect: false, decoration: deco('Comment', helper: 'Shown on servers, e.g. who and which machine')),
        const Gap(10),
        TextField(controller: pass, obscureText: true, decoration: deco('Passphrase (optional)')),
        const Gap(10),
        TextField(controller: pass2, obscureText: true, decoration: deco('Repeat passphrase')),
        const Gap(8),
        hint(ctx, 'A passphrase protects the key if the file is ever copied. Without one, anyone who gets the file can use it.'),
        formFooter(ctx, f, 'Create key', () {
          submitForm(ctx, set, f, () async {
            if (pass.text != pass2.text) throw 'The two passphrases are not the same.';
            final k = asMap(await rawCall('POST', '/api/ssh-keys', body: {
              'name': name.text.trim(),
              'type': type,
              'bits': (bitsOf[type] == null) ? '' : '${bits ?? bitsOf[type]!.first}',
              'comment': comment.text,
              'passphrase': pass.text,
            }));
            pass.clear();
            pass2.clear();
            if (context.mounted) toast(context, 'Created ${k['name']}');
            await model.load('keys');
            return true;
          });
        }),
      ]);
    });
  });
}

// ---------------------------------------------------------------- import

/// Key files of this phone: a private key brings its .pub along when both are picked.
Future<void> importKeysDialog(BuildContext context, KeysModel model) async {
  List<PhoneFile> files = [];
  final name = TextEditingController();
  final f = FormBox();
  Map<String, ({PhoneFile? key, PhoneFile? pub})> groups() {
    final g = <String, ({PhoneFile? key, PhoneFile? pub})>{};
    for (final x in files) {
      final isPub = x.name.endsWith('.pub');
      final base = isPub ? x.name.substring(0, x.name.length - 4) : x.name;
      final cur = g[base] ?? (key: null, pub: null);
      g[base] = isPub ? (key: cur.key, pub: x) : (key: x, pub: cur.pub);
    }
    return g;
  }

  String text(PhoneFile x) {
    if (x.size > 64 * 1024) throw '${x.name} is too big for an SSH key.';
    final b = x.bytes;
    if (b == null) throw 'Could not read ${x.name}.';
    return utf8.decode(b, allowMalformed: true);
  }

  await showForm(context, title: 'Import an SSH key', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      final g = groups();
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        hint(ctx, 'Copies a key file of this phone into ${model.dir.isEmpty ? '~/.ssh' : model.dir} (a private key gets the permissions 600). Pick the private key and its .pub together to keep both.'),
        OutlinedButton.icon(
          onPressed: () async {
            final picked = await pickFiles();
            if (picked == null) return;
            set(() {
              files = picked;
              final first = picked.where((x) => !x.name.endsWith('.pub')).firstOrNull ?? picked.firstOrNull;
              if (first != null && name.text.isEmpty) name.text = first.name.replaceAll(RegExp(r'\.pub$'), '');
            });
          },
          icon: const Icon(Icons.attach_file),
          label: Text(files.isEmpty ? 'Pick key file(s)' : files.map((x) => x.name).join(', '), overflow: TextOverflow.ellipsis),
        ),
        const Gap(10),
        if (g.length <= 1) TextField(controller: name, autocorrect: false, decoration: deco('Name in ~/.ssh', hint: 'from the file name')),
        formFooter(ctx, f, 'Import', () {
          submitForm(ctx, set, f, () async {
            if (files.isEmpty) throw 'Pick a key file first.';
            final done = <String>[];
            final errors = <String>[];
            for (final e in g.entries) {
              final n = g.length == 1 && name.text.trim().isNotEmpty ? name.text.trim() : e.key;
              try {
                final main = e.value.key ?? e.value.pub!;
                await rawCall('POST', '/api/ssh-keys/import', body: {
                  'name': n,
                  'text': text(main),
                  if (e.value.key != null && e.value.pub != null) 'publicText': text(e.value.pub!),
                });
                done.add(n);
              } catch (err) {
                errors.add('$err');
              }
            }
            await model.load('keys');
            if (done.isNotEmpty && context.mounted) toast(context, 'Imported ${done.join(', ')}');
            if (errors.isNotEmpty) throw errors.join('\n');
            return true;
          });
        }),
      ]);
    });
  });
}

// ---------------------------------------------------------------- install, test

Future<void> installDialog(BuildContext context, KeysModel model, String name, {String? serverId}) async {
  final servers = await sshServers(context);
  if (!context.mounted) return;
  final k = model.keyByName(name);
  var server = serverId ?? (servers.isEmpty ? null : str(servers.first['id']));
  var use = true;
  final f = FormBox();
  await showForm(context, title: 'Install $name on a server', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        hint(ctx, 'Adds the public key to ~/.ssh/authorized_keys on the server, like ssh-copy-id. It is not added twice. When the server has no saved password (and no key works), you are asked for one, used once.'),
        if (k?['publicKey'] != null) ...[MonoBlock(str(k!['publicKey']), maxHeight: 90), const Gap(10)],
        serverPicker(ctx, servers, server, (v) => set(() => server = v)),
        const Gap(6),
        CheckboxListTile(
          value: use,
          contentPadding: EdgeInsets.zero,
          controlAffinity: ListTileControlAffinity.leading,
          onChanged: (v) => set(() => use = v ?? true),
          title: const Text('Also use this key for the server (its private key file), so SSH, Files and the other menus log in with it'),
        ),
        formFooter(ctx, f, 'Install', servers.isEmpty
            ? null
            : () {
                submitForm(ctx, set, f, () async {
                  if (server == null) throw 'Pick a saved server first.';
                  final r = asMap(await callTrusting(ctx, 'POST', '/api/ssh-keys/${enc(name)}/install',
                      body: {'serverId': server, 'useForServer': use}, askPassword: true, passwordTitle: 'Password for this login (used once)'));
                  if (context.mounted) toast(context, r['added'] == true ? '$name is installed on ${r['server']}' : '${r['server']} already had $name');
                  await model.load('keys');
                  return true;
                });
              }),
      ]);
    });
  });
}

Future<void> testDialog(BuildContext context, KeysModel model, String name) async {
  final servers = await sshServers(context);
  if (!context.mounted) return;
  final k = model.keyByName(name);
  var server = servers.isEmpty ? null : str(servers.first['id']);
  final pass = TextEditingController();
  M? result;
  final f = FormBox();
  await showForm(context, title: 'Test login with $name', builder: (ctx) {
    final nx = Nx.of(ctx);
    return StatefulBuilder(builder: (ctx, set) {
      final ok = result?['ok'] == true;
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        hint(ctx, 'Logs in with only this key: no saved password, no ssh-agent, no other key.'),
        serverPicker(ctx, servers, server, (v) => set(() {
              server = v;
              result = null;
            })),
        if (k?['encrypted'] == true) ...[
          const Gap(10),
          TextField(controller: pass, obscureText: true, decoration: deco('Passphrase of the key')),
        ],
        if (result != null) ...[
          const Gap(12),
          Container(
            padding: const EdgeInsets.all(12),
            decoration: BoxDecoration(
              color: (ok ? nx.good : nx.bad).withValues(alpha: 0.1),
              borderRadius: BorderRadius.circular(10),
              border: Border.all(color: (ok ? nx.good : nx.bad).withValues(alpha: 0.4)),
            ),
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(ok ? 'It works.' : 'Not accepted.', style: TextStyle(fontWeight: FontWeight.w600, color: ok ? nx.good : nx.bad)),
              const Gap(4),
              Text(ok
                  ? '${result!['server']} accepted $name${str(result!['user']).isEmpty ? '' : ', logged in as ${result!['user']}'}.'
                  : str(result!['error'])),
              if (!ok) ...[
                const Gap(8),
                FilledButton.tonal(
                  onPressed: () {
                    Navigator.pop(ctx);
                    installDialog(context, model, name, serverId: server);
                  },
                  child: const Text('Install on this server'),
                ),
              ],
            ]),
          ),
        ],
        formFooter(ctx, f, 'Test', servers.isEmpty
            ? null
            : () {
                submitForm(ctx, set, f, () async {
                  if (server == null) throw 'Pick a saved server first.';
                  final r = asMap(await callTrusting(ctx, 'POST', '/api/ssh-keys/${enc(name)}/test',
                      body: {'serverId': server, if (pass.text.isNotEmpty) 'passphrase': pass.text}));
                  set(() => result = r);
                  return false;
                });
              }, cancel: 'Close'),
      ]);
    });
  });
}

// ---------------------------------------------------------------- private key

Future<void> privateDialog(BuildContext context, String name) async {
  final ok = await confirm(context, 'Show private key?',
      message: 'Anyone who sees this text can log in wherever $name is installed.\nOnly continue to move it to another machine you own. Never paste it into chats, tickets or websites.',
      ok: 'Show private key',
      danger: true);
  if (!ok || !context.mounted) return;
  String key;
  try {
    key = str(asMap(await rawCall('POST', '/api/ssh-keys/${enc(name)}/private', body: {'confirm': true}))['privateKey']);
  } catch (e) {
    if (context.mounted) toast(context, '$e', error: true);
    return;
  }
  if (!context.mounted) return;
  await showDialog<void>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text('Private key: $name', overflow: TextOverflow.ellipsis),
      content: SizedBox(
        width: 560,
        child: SingleChildScrollView(child: MonoBlock(key)),
      ),
      actions: [
        TextButton.icon(onPressed: () => copyText(ctx, key), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy')),
        TextButton.icon(onPressed: () => saveBytes(ctx, name, Uint8List.fromList(utf8.encode(key))), icon: const Icon(Icons.download, size: 18), label: const Text('Save')),
        FilledButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close')),
      ],
    ),
  );
  key = '';
}

// ---------------------------------------------------------------- comment, passphrase, .pub, rename

Future<void> commentDialog(BuildContext context, KeysModel model, String name) {
  final c = TextEditingController(text: str(model.keyByName(name)?['comment']));
  final f = FormBox();
  return showForm(context, title: 'Comment of $name', builder: (ctx) => StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          TextField(controller: c, autofocus: true, autocorrect: false, decoration: deco('Comment', helper: 'In $name.pub')),
          formFooter(ctx, f, 'Save', () {
            submitForm(ctx, set, f, () async {
              await rawCall('PUT', '/api/ssh-keys/${enc(name)}/comment', body: {'comment': c.text});
              await model.load('keys');
              return true;
            });
          }),
        ]);
      }));
}

Future<void> passphraseDialog(BuildContext context, KeysModel model, String name) {
  final encrypted = model.keyByName(name)?['encrypted'] == true;
  final old = TextEditingController(), next = TextEditingController(), next2 = TextEditingController();
  final f = FormBox();
  return showForm(context, title: 'Passphrase of $name', builder: (ctx) => StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          if (encrypted) ...[TextField(controller: old, obscureText: true, decoration: deco('Current passphrase')), const Gap(10)] else hint(ctx, 'This key has no passphrase yet.'),
          TextField(controller: next, obscureText: true, decoration: deco('New passphrase', helper: 'Empty: none')),
          const Gap(10),
          TextField(controller: next2, obscureText: true, decoration: deco('Repeat')),
          const Gap(8),
          hint(ctx, 'Servers keep working: only the file on the server changes.'),
          formFooter(ctx, f, 'Change passphrase', () {
            submitForm(ctx, set, f, () async {
              if (next.text != next2.text) throw 'The two new passphrases are not the same.';
              await rawCall('PUT', '/api/ssh-keys/${enc(name)}/passphrase', body: {'oldPassphrase': old.text, 'newPassphrase': next.text});
              if (context.mounted) toast(context, next.text.isNotEmpty ? '$name has a new passphrase' : '$name no longer has a passphrase');
              await model.load('keys');
              return true;
            });
          }),
        ]);
      }));
}

Future<void> makePublicDialog(BuildContext context, KeysModel model, String name) async {
  if (model.keyByName(name)?['encrypted'] != true) {
    await model.act(context, 'keys', () => rawCall('POST', '/api/ssh-keys/${enc(name)}/make-public', body: {}), done: '$name.pub written');
    return;
  }
  final pass = TextEditingController();
  final f = FormBox();
  await showForm(context, title: 'Make $name.pub', builder: (ctx) => StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          TextField(controller: pass, obscureText: true, autofocus: true, decoration: deco('Passphrase of the key')),
          formFooter(ctx, f, 'Write .pub', () {
            submitForm(ctx, set, f, () async {
              await rawCall('POST', '/api/ssh-keys/${enc(name)}/make-public', body: {'passphrase': pass.text});
              if (context.mounted) toast(context, '$name.pub written');
              await model.load('keys');
              return true;
            });
          }),
        ]);
      }));
}

/// Another name for the key pair (both files); the saved servers that log in with it follow.
Future<void> renameDialog(BuildContext context, KeysModel model, String name) {
  final c = TextEditingController(text: name)..selection = TextSelection(baseOffset: 0, extentOffset: name.length);
  final f = FormBox();
  return showForm(context, title: 'Rename $name', builder: (ctx) => StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          TextField(controller: c, autofocus: true, autocorrect: false, decoration: deco('New name', helper: 'In ${model.dir.isEmpty ? '~/.ssh' : model.dir}; the .pub follows')),
          formFooter(ctx, f, 'Rename', () {
            submitForm(ctx, set, f, () async {
              final r = asMap(await rawCall('POST', '/api/ssh-keys/${enc(name)}/rename', body: {'name': c.text.trim()}));
              final n = (r['serversUpdated'] as num?)?.toInt() ?? 0;
              final inConfig = strList(r['inConfig']);
              if (context.mounted) {
                toast(context,
                    '$name is now ${r['name']}${n > 0 ? ' ($n saved server${n > 1 ? 's' : ''} updated)' : ''}${inConfig.isEmpty ? '' : '. ~/.ssh/config still names $name (Host ${inConfig.join(', ')}): edit it in the config tab.'}');
              }
              await model.load('keys');
              return true;
            });
          }),
        ]);
      }));
}
