// What the user chose and the app should remember after it closes: filters, sort, tabs, the picked machine, open
// documents. Not secrets (they go to flutter_secure_storage, the server or the Vault).
//
// Loaded once before the first frame (main.dart), then read synchronously:
//   Prefs.str('docker.host')            Prefs.setStr('docker.host', id)
//   Prefs.json('sql.tabs')              Prefs.setJson('sql.tabs', list)
// Keys: '<menu>.<what>' (one namespace per menu). Values are per server (prefixed with the paired server's host), so
// another server starts with its own choices.
import 'dart:convert';

import 'package:shared_preferences/shared_preferences.dart';

import 'app_state.dart';

class Prefs {
  static SharedPreferences? _p;

  static Future<void> load() async {
    try {
      _p = await SharedPreferences.getInstance();
    } catch (_) {}
  }

  static String _k(String key) => '${AppState.instance.server?.host ?? '-'}|$key';

  static String? str(String key) => _p?.getString(_k(key));
  static Future<void> setStr(String key, String? value) async {
    if (value == null) {
      await _p?.remove(_k(key));
    } else {
      await _p?.setString(_k(key), value);
    }
  }

  static bool? flag(String key) => _p?.getBool(_k(key));
  static Future<void> setFlag(String key, bool value) async => _p?.setBool(_k(key), value);

  static int? number(String key) => _p?.getInt(_k(key));
  static Future<void> setNumber(String key, int value) async => _p?.setInt(_k(key), value);

  static dynamic json(String key) {
    final s = str(key);
    if (s == null) return null;
    try {
      return jsonDecode(s);
    } catch (_) {
      return null;
    }
  }

  static Future<void> setJson(String key, Object? value) => setStr(key, value == null ? null : jsonEncode(value));
}
