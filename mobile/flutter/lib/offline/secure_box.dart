// Files the offline mode keeps on the phone, encrypted at rest: AES-256-GCM (package:cryptography) with a random
// key kept in Android's Keystore (flutter_secure_storage). A file is `nonce (12) | ciphertext | MAC (16)`; it is
// written next to itself and renamed, so a crash leaves the old one or the new one. A file that cannot be decrypted
// (its key was lost with the app's data) reads as missing.
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:cryptography/cryptography.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:path_provider/path_provider.dart';

class SecureBox {
  SecureBox(this.keyName);

  /// the name of the key in the secure storage (one key per kind of data: the caches, the Vault)
  final String keyName;
  static const _storage = FlutterSecureStorage();
  static final _algo = AesGcm.with256bits();
  Future<SecretKey>? _key;

  Future<SecretKey> _secret() => _key ??= () async {
        String? b64;
        try {
          b64 = await _storage.read(key: keyName);
        } catch (_) {}
        if (b64 != null && b64.isNotEmpty) {
          try {
            return SecretKey(base64.decode(b64));
          } catch (_) {}
        }
        final rnd = Random.secure();
        final bytes = List<int>.generate(32, (_) => rnd.nextInt(256));
        await _storage.write(key: keyName, value: base64.encode(bytes));
        return SecretKey(bytes);
      }();

  /// Encrypts [plain]: nonce | ciphertext | MAC.
  Future<Uint8List> seal(List<int> plain) async {
    final box = await _algo.encrypt(plain, secretKey: await _secret(), nonce: _algo.newNonce());
    return box.concatenation();
  }

  /// Decrypts what [seal] made; null when it cannot (another key, a damaged file).
  Future<List<int>?> open(List<int> data) async {
    try {
      final box = SecretBox.fromConcatenation(data, nonceLength: 12, macLength: 16, copy: false);
      return await _algo.decrypt(box, secretKey: await _secret());
    } catch (_) {
      return null;
    }
  }

  /// A JSON value to an encrypted file (atomically).
  Future<void> writeJson(File f, Object? value) async {
    final data = await seal(utf8.encode(jsonEncode(value)));
    await f.parent.create(recursive: true);
    final tmp = File('${f.path}.tmp');
    await tmp.writeAsBytes(data, flush: true);
    await tmp.rename(f.path);
  }

  /// The JSON value of an encrypted file; null when missing or unreadable.
  Future<dynamic> readJson(File f) async {
    try {
      if (!await f.exists()) return null;
      final plain = await open(await f.readAsBytes());
      if (plain == null) return null;
      return jsonDecode(utf8.decode(plain));
    } catch (_) {
      return null;
    }
  }
}

/// `<app support>/offline`: everything the offline mode keeps (one folder per paired server under it).
Future<Directory> offlineRoot() async {
  final base = await getApplicationSupportDirectory();
  return Directory('${base.path}${Platform.pathSeparator}offline');
}
