// The data of the SSH Keys menu (this server user's ~/.ssh): the key pairs, authorized_keys, known_hosts and the
// ssh config, each loaded by its tab (web/js/keys.js). Calls go through rawCall: their errors keep hostKey /
// needsPassword / needsPassphrase, and a stale `version` answers 409 (the tab reloads).
import 'dart:typed_data';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/phone_files.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../ssh/remote_call.dart';

typedef M = Map<String, dynamic>;

M asMap(dynamic v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
List<M> asList(dynamic v) => v is List ? [for (final e in v) if (e is Map) e.cast<String, dynamic>()] : <M>[];
List<String> strList(dynamic v) => v is List ? [for (final e in v) '$e'] : <String>[];
String str(dynamic v) => v == null ? '' : '$v';
String enc(String s) => Uri.encodeComponent(s);

const keyTabs = ['keys', 'authorized', 'known', 'config'];

class KeysModel extends ChangeNotifier {
  List<M>? keys;
  String dir = '';
  M? authorized, known, config;
  String knownQuery = '';
  M meta = {};
  final Map<String, Object?> errors = {};
  bool _disposed = false;

  Future<void> load(String tab) async {
    try {
      switch (tab) {
        case 'keys':
          final r = asMap(await rawCall('GET', '/api/ssh-keys'));
          keys = asList(r['keys']);
          dir = str(r['dir']);
        case 'authorized':
          authorized = asMap(await rawCall('GET', '/api/ssh-authorized'));
        case 'known':
          known = asMap(await rawCall('GET', '/api/ssh-known-hosts', query: {'q': knownQuery}));
        case 'config':
          config = asMap(await rawCall('GET', '/api/ssh-config-file'));
      }
      errors[tab] = null;
    } catch (e) {
      errors[tab] = e;
    }
    _changed();
  }

  Future<void> loadAll() => Future.wait([for (final t in keyTabs) load(t), loadMeta()]);

  Future<void> loadMeta() async {
    try {
      meta = asMap(await rawCall('GET', '/api/meta'));
    } catch (_) {}
  }

  void set(String tab, M v) {
    if (tab == 'authorized') authorized = v;
    if (tab == 'known') known = v;
    if (tab == 'config') config = v;
    _changed();
  }

  void _changed() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }

  M? keyByName(String name) {
    for (final k in keys ?? const <M>[]) {
      if (k['name'] == name) return k;
    }
    return null;
  }

  int? count(String tab) => switch (tab) {
        'keys' => keys?.length,
        'authorized' => asList(authorized?['entries']).where((e) => e['invalid'] != true).length,
        'known' => asList(known?['entries']).length,
        'config' => asList(config?['blocks']).where((b) => b['kind'] == 'host').length,
        _ => null,
      };

  /// Runs a change, shows its error (a 409: the file changed, reloaded), then reloads [tab].
  Future<bool> act(BuildContext context, String tab, Future<void> Function() fn, {String? done}) async {
    var ok = true;
    try {
      await fn();
      if (done != null && context.mounted) toast(context, done);
    } on RemoteCancelled {
      ok = false;
    } catch (e) {
      ok = false;
      if (context.mounted) toast(context, '$e', error: true);
    }
    await load(tab);
    return ok;
  }
}

/// The saved SSH servers (from /ws/events "servers", else asked).
Future<List<M>> sshServers(BuildContext context) async {
  dynamic list = AppState.read(context).events['servers'];
  if (list is! List) {
    try {
      list = await rawCall('GET', '/api/servers');
    } catch (_) {
      list = const [];
    }
  }
  return asList(list).where((s) => (str(s['protocol']).isEmpty ? 'ssh' : str(s['protocol'])) == 'ssh').toList();
}

/// The colour of a key type (ED25519, RSA, ECDSA, DSA, Security key).
Color typeColor(BuildContext context, String label) {
  final nx = Nx.of(context);
  return switch (label) {
    'ED25519' => nx.accent2,
    'RSA' => nx.warn,
    'ECDSA' => nx.good,
    'DSA' => nx.bad,
    _ => nx.muted,
  };
}

/// A small tag (type, "passphrase", "hashed"...).
class Tag extends StatelessWidget {
  const Tag(this.text, {super.key, this.color, this.icon});
  final String text;
  final Color? color;
  final IconData? icon;
  @override
  Widget build(BuildContext context) {
    final c = color ?? Nx.of(context).text2;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
      decoration: BoxDecoration(color: c.withValues(alpha: 0.12), borderRadius: BorderRadius.circular(6), border: Border.all(color: c.withValues(alpha: 0.35))),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        if (icon != null) ...[Icon(icon, size: 12, color: c), const SizedBox(width: 3)],
        Flexible(child: Text(text, style: TextStyle(fontSize: 11.5, color: c, fontWeight: FontWeight.w500), overflow: TextOverflow.ellipsis)),
      ]),
    );
  }
}

/// Saves bytes as a file the user picks (Android's "save as"). Returns true when saved.
Future<bool> saveBytes(BuildContext context, String name, Uint8List bytes) async {
  try {
    if (!await savePhoneFile(name, bytes, dialogTitle: 'Save $name')) return false;
    if (context.mounted) toast(context, 'Saved $name');
    return true;
  } catch (e) {
    if (context.mounted) toast(context, 'Could not save: $e', error: true);
    return false;
  }
}

/// Picks files of this phone with their bytes (null: cancelled).
Future<List<PhoneFile>?> pickFiles({bool multiple = true}) async {
  final files = await pickPhoneFiles(multiple: multiple, withData: true);
  return files.isEmpty ? null : files;
}
