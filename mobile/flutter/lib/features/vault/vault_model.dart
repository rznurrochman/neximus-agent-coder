// Shared pieces of the Vault menu (web/js/vault.js): JSON helpers, the device unlock before a value is shown or
// copied (the phone's "lock before Vault values" setting), copies that leave the clipboard after 30 s, dates.
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:local_auth/local_auth.dart';

import '../../core/app_state.dart';
import '../../core/lock.dart';
import '../../core/native.dart';
import '../../core/phone_files.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';

typedef M = Map<String, dynamic>;

M asMap(dynamic v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
List<M> asList(dynamic v) => v is List ? [for (final e in v) if (e is Map) e.cast<String, dynamic>()] : <M>[];
List<String> strList(dynamic v) => v is List ? [for (final e in v) '$e'] : <String>[];
String str(dynamic v) => v == null ? '' : '$v';
String enc(String s) => Uri.encodeComponent(s);

/// A shown secret is hidden again after this.
const showFor = Duration(seconds: 20);
/// A copied secret leaves the clipboard after this.
const clearAfter = Duration(seconds: 30);
const dots = '••••••••••';

const kindTag = {'login': 'LOGIN', 'note': 'NOTE', 'ssh': 'SSH', 'card': 'CARD', 'bank': 'BANK'};

Color kindColor(BuildContext context, String kind) {
  final nx = Nx.of(context);
  return switch (kind) {
    'login' => nx.accent2,
    'note' => nx.warn,
    'ssh' => nx.good,
    'card' => nx.bad,
    'bank' => nx.text2,
    _ => nx.muted,
  };
}

/// The kind's tag (LOGIN, NOTE, SSH, CARD, BANK).
class KindTag extends StatelessWidget {
  const KindTag(this.kind, {super.key});
  final String kind;
  @override
  Widget build(BuildContext context) {
    final c = kindColor(context, kind);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      decoration: BoxDecoration(color: c.withValues(alpha: 0.13), borderRadius: BorderRadius.circular(5), border: Border.all(color: c.withValues(alpha: 0.4))),
      child: Text(kindTag[kind] ?? 'ITEM', style: TextStyle(fontSize: 10, fontWeight: FontWeight.w700, color: c, letterSpacing: 0.5)),
    );
  }
}

/// {{vault:NAME}} or {{vault:NAME.FIELD}}: how the API client, Publish, Tools and .env files use an item.
String refOf(String name, [String field = '']) => '{{vault:$name${field.isEmpty ? '' : '.$field'}}}';

/// "2026-12-01 14:05" from an ISO time.
String when(Object? iso) {
  final d = DateTime.tryParse(str(iso))?.toLocal();
  if (d == null) return str(iso);
  String two(int n) => n.toString().padLeft(2, '0');
  return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
}

// ---------------------------------------------------------------- the device unlock

/// With the phone's "lock before Vault values" on, showing or copying a value asks for the fingerprint / face /
/// screen lock first; an unlock holds for a short while (not across the background).
class VaultGuard {
  static DateTime? _until;
  static final _auth = LocalAuthentication();
  static bool _listening = false;

  static Future<bool> enabled() async {
    final p = await Native.call<Map>('lockPrefs');
    return p?['vault'] == true || p?['vaultBiometric'] == true;
  }

  static Future<bool> unlock(BuildContext context, String what) async {
    if (!_listening) {
      _listening = true;
      AppState.instance.addListener(() {
        if (!AppState.instance.foreground) _until = null;
      });
    }
    if (!await enabled()) return true;
    if (_until != null && DateTime.now().isBefore(_until!)) return true;
    try {
      final ok = await _auth.authenticate(localizedReason: what, persistAcrossBackgrounding: true);
      if (ok) {
        _until = DateTime.now().add(const Duration(seconds: 30));
      } else if (context.mounted) {
        toast(context, 'Not unlocked.');
      }
      return ok;
    } on LocalAuthException catch (e) {
      final why = AppLock.failure(e);
      if (context.mounted) toast(context, why == null ? 'Not unlocked.' : 'Not unlocked: $why', error: why != null);
      return false;
    } on PlatformException catch (e) {
      if (context.mounted) toast(context, 'Not unlocked: ${e.message ?? e.code}', error: true);
      return false;
    }
  }
}

// ---------------------------------------------------------------- copy

Timer? _clipTimer;

/// A secret to the clipboard (after the unlock), cleared after 30 s when the clipboard still holds it.
Future<void> copySecret(BuildContext context, String value, String what) async {
  if (!await VaultGuard.unlock(context, 'Copy $what (Vault)')) return;
  await Clipboard.setData(ClipboardData(text: value));
  _clipTimer?.cancel();
  _clipTimer = Timer(clearAfter, () async {
    try {
      final cur = await Clipboard.getData(Clipboard.kTextPlain);
      if (cur?.text == value) await Clipboard.setData(const ClipboardData(text: ''));
    } catch (_) {}
  });
  if (context.mounted) toast(context, '$what copied: the clipboard is cleared in 30 s.');
}

void copyPlain(BuildContext context, String value, String what) {
  Clipboard.setData(ClipboardData(text: value));
  toast(context, '$what copied.');
}

/// Saves bytes as a file the user picks. Returns true when saved.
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

/// The data of the Vault page: the items' summaries, folders, tags, kinds (with their fields).
class VaultData {
  VaultData(M j)
      : items = asList(j['items']),
        folders = strList(j['folders']),
        tags = strList(j['tags']),
        kinds = asList(j['kinds']);
  final List<M> items;
  final List<String> folders, tags;
  final List<M> kinds;

  M kindOf(String key) => kinds.firstWhere((k) => k['key'] == key, orElse: () => kinds.isNotEmpty ? kinds.first : {'key': 'login', 'label': 'Login', 'fields': []});
  M? item(String id) {
    for (final i in items) {
      if (i['id'] == id) return i;
    }
    return null;
  }
}
