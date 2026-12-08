// Files over SFTP from the phone (offline mode; port of the SFTP side of src/remote/fs.rs and the Files handlers
// of src/server/api_remote.rs): remote paths, listings in the server's shape, text read / write, delete.
import 'dart:convert';
import 'dart:typed_data';

import 'package:dartssh2/dartssh2.dart';

import 'common.dart';

/// 5 MB: the most the text editor opens
const textLimit = 5 * 1024 * 1024;

/// An absolute remote path, normalized (`.` and `..` resolved). Throws 400 otherwise.
String remotePath(String p) {
  if (!p.startsWith('/') || p.contains('\u0000') || p.length > 4096) throw Fail.bad('Path must be an absolute remote path.');
  final parts = <String>[];
  for (final seg in p.split('/')) {
    if (seg.isEmpty || seg == '.') continue;
    if (seg == '..') {
      if (parts.isNotEmpty) parts.removeLast();
    } else {
      parts.add(seg);
    }
  }
  return '/${parts.join('/')}';
}

String joinRemote(String dir, String name) => dir == '/' ? '/$name' : '${dir.replaceAll(RegExp(r'/+$'), '')}/$name';

String? remoteParent(String p) {
  if (p == '/') return null;
  final t = p.replaceAll(RegExp(r'/+$'), '');
  final i = t.lastIndexOf('/');
  return i <= 0 ? '/' : t.substring(0, i);
}

String remoteName(String p) => p.replaceAll(RegExp(r'/+$'), '').split('/').last;

/// A file name typed in a page (src/remote/local.rs `valid_name`).
String validName(String name) {
  final n = name.trim();
  if (n.isEmpty || n == '.' || n == '..' || n.contains('/') || n.contains(r'\') || n.contains('\u0000') || n.length > 255) throw Fail.bad('Invalid file name.');
  return n;
}

/// A name from a listing that a page may join to its folder: never one that climbs out of it.
bool listable(String name) => name.isNotEmpty && name != '.' && name != '..' && !name.contains('/') && !name.contains('\u0000');

/// "drwxr-xr-x"
String permString(int? mode, bool dir, bool link) {
  if (mode == null) return '';
  const c = 'rwxrwxrwx';
  final bits = [for (var i = 0; i < 9; i++) mode & (1 << (8 - i)) != 0 ? c[i] : '-'].join();
  return '${link ? 'l' : dir ? 'd' : '-'}$bits';
}

/// An SFTP failure in the words the server uses.
String sftpReason(Object e) {
  if (e is SftpStatusError) {
    if (e.code == 2) return 'No such file or folder.';
    if (e.code == 3) return 'Permission denied.';
    if (e.code == 4 && e.message.isEmpty) return 'The server refused (failure).';
    return e.message.isEmpty ? 'SFTP error' : e.message;
  }
  return '$e';
}

/// Runs an SFTP call, its failure as a 400 with the server's words.
Future<T> sftpCall<T>(Future<T> Function() f) async {
  try {
    return await f();
  } on Fail {
    rethrow;
  } catch (e) {
    throw Fail.bad(sftpReason(e));
  }
}

int _type(int? mode) => (mode ?? 0) & 0xF000;
bool _isDir(int? mode) => _type(mode) == 0x4000;
bool _isLink(int? mode) => _type(mode) == 0xA000;

/// One folder's entries, as POST /api/files/ID/list gives them.
Future<List<Map<String, dynamic>>> sftpList(SftpClient f, String dir) async {
  final items = await sftpCall(() => f.listdir(dir));
  final out = <Map<String, dynamic>>[];
  for (final it in items) {
    final name = it.filename;
    if (!listable(name)) continue;
    final perm = it.attr.mode?.value;
    final link = _isLink(perm);
    var isDir = _isDir(perm);
    var size = it.attr.size;
    if (link) {
      try {
        final t = await f.stat(joinRemote(dir, name));
        isDir = _isDir(t.mode?.value);
        size = t.size;
      } catch (_) {}
    }
    final mode = perm == null ? null : perm & 0xFFF;
    out.add({
      'name': name, 'dir': isDir, 'link': link, 'size': isDir ? null : size, 'mtime': it.attr.modifyTime == null ? null : it.attr.modifyTime! * 1000,
      'mode': mode, 'perms': permString(mode, isDir, link),
    });
  }
  return out;
}

/// (folder?, size) of a path, or null when it is not there.
Future<(bool, int?)?> sftpStat(SftpClient f, String path) async {
  try {
    final s = await f.stat(path);
    return (_isDir(s.mode?.value), s.size);
  } catch (_) {
    return null;
  }
}

/// Deletes a folder with what is in it (a link inside is removed as a link, never followed).
Future<void> sftpRemoveDir(SftpClient f, String path) async {
  for (final c in await f.listdir(path)) {
    if (c.filename == '.' || c.filename == '..') continue;
    final p = joinRemote(path, c.filename);
    final m = c.attr.mode?.value;
    if (_isDir(m) && !_isLink(m)) {
      await sftpRemoveDir(f, p);
    } else {
      await f.remove(p);
    }
  }
  await f.rmdir(path);
}

/// At most [limit] + 1 bytes of a file (one more than the limit says it is too big).
Future<Uint8List> sftpRead(SftpClient f, String path, {int? limit}) async {
  final file = await f.open(path);
  try {
    return await file.readBytes(length: limit == null ? null : limit + 1);
  } finally {
    await file.close();
  }
}

/// Writes a whole file (created or emptied first).
Future<void> sftpWrite(SftpClient f, String path, List<int> data) async {
  final file = await f.open(path, mode: SftpFileOpenMode.create | SftpFileOpenMode.truncate | SftpFileOpenMode.write);
  try {
    await file.writeBytes(Uint8List.fromList(data));
  } finally {
    await file.close();
  }
}

/// A file's bytes as text for the editor (src/remote/fs.rs `decode_text`).
String decodeText(List<int> data, String name) {
  if (data.length > textLimit) throw Fail.bad('$name is too big to edit here (limit 5 MB). Download it instead.');
  if (data.contains(0)) throw Fail.bad('$name looks like a binary file. Download it instead.');
  try {
    return utf8.decode(data);
  } on FormatException {
    throw Fail.bad('$name is not UTF-8 text, so saving it here could damage it. Download it instead.');
  }
}
