// The state of one side of the Files menu: the server machine ("local") or a saved server ("remote").
import 'package:flutter/foundation.dart';

import '../../core/prefs.dart';

/// A listed item: {name, dir, link, size, mtime, mode, perms, drive?}
typedef Entry = Map<String, dynamic>;

bool isDir(Entry e) => e['dir'] == true;
bool isDrive(Entry e) => e['drive'] == true;
String nameOf(Entry e) => '${e['name'] ?? ''}';

/// Where each side was last ('local', 'remote:ID'), the picked saved server and root mode: remembered (Prefs
/// 'files.dirs', 'files.server', 'files.root'; the web's localStorage).
String? rememberedDir(String key) {
  final v = Prefs.json('files.dirs');
  return v is Map && v[key] is String ? v[key] as String : null;
}

void rememberDir(String key, String dir) {
  final v = Prefs.json('files.dirs');
  final m = v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
  if (m[key] == dir) return;
  m[key] = dir;
  Prefs.setJson('files.dirs', m);
}

String? get rememberedServer => Prefs.str('files.server');
set rememberedServer(String? id) => Prefs.setStr('files.server', id);
bool get rememberedRoot => Prefs.flag('files.root') ?? false;
set rememberedRoot(bool v) => Prefs.setFlag('files.root', v);

class PaneState extends ChangeNotifier {
  PaneState(this.side);
  final String side; // 'local' | 'remote'
  bool get remote => side == 'remote';

  String? cwd;
  String? parent;
  List<Entry> entries = [];
  final Set<String> selected = {};
  bool loading = false;
  String? error;
  int token = 0;

  bool get selecting => selected.isNotEmpty;
  List<Entry> get chosen => entries.where((e) => selected.contains(nameOf(e))).toList();
  Entry? entry(String name) {
    for (final e in entries) {
      if (nameOf(e) == name) return e;
    }
    return null;
  }

  void toggle(String name) {
    if (!selected.remove(name)) selected.add(name);
    notifyListeners();
  }

  void selectAll() {
    selected
      ..clear()
      ..addAll(entries.where((e) => !isDrive(e)).map(nameOf));
    notifyListeners();
  }

  void clearSelection() {
    if (selected.isEmpty) return;
    selected.clear();
    notifyListeners();
  }

  void reset() {
    cwd = null;
    parent = null;
    entries = [];
    selected.clear();
    error = null;
    loading = false;
    token++;
    notifyListeners();
  }

  void changed() => notifyListeners();

  /// Takes a listing `{path, parent, entries}`.
  void take(Map data, {bool keepSelection = false}) {
    final path = '${data['path'] ?? ''}';
    final changedDir = path != cwd;
    cwd = path;
    parent = data['parent'] == null ? null : '${data['parent']}';
    final list = ((data['entries'] as List?) ?? const []).whereType<Map>().map((m) => m.cast<String, dynamic>()).toList();
    list.sort((a, b) {
      if (isDir(a) != isDir(b)) return isDir(a) ? -1 : 1;
      return naturalCompare(nameOf(a), nameOf(b));
    });
    entries = list;
    if (changedDir || !keepSelection) {
      selected.clear();
    } else {
      selected.removeWhere((n) => entry(n) == null);
    }
    error = null;
  }
}

/// Case-insensitive compare with numbers in order ("file2" before "file10").
int naturalCompare(String a, String b) {
  final ra = RegExp(r'(\d+|\D+)');
  final pa = ra.allMatches(a.toLowerCase()).map((m) => m.group(0)!).toList();
  final pb = ra.allMatches(b.toLowerCase()).map((m) => m.group(0)!).toList();
  for (var i = 0; i < pa.length && i < pb.length; i++) {
    final x = pa[i], y = pb[i];
    final nx = int.tryParse(x), ny = int.tryParse(y);
    final c = (nx != null && ny != null) ? nx.compareTo(ny) : x.compareTo(y);
    if (c != 0) return c;
  }
  return pa.length.compareTo(pb.length);
}

String joinPath(String dir, String name) => dir.endsWith('/') ? '$dir$name' : '$dir/$name';
String dirOf(String p) {
  final i = p.lastIndexOf('/');
  return i <= 0 ? '/' : p.substring(0, i);
}

String two(int n) => n.toString().padLeft(2, '0');
String fileDate(Object? ms) {
  if (ms is! num || ms == 0) return '';
  final d = DateTime.fromMillisecondsSinceEpoch(ms > 1e11 ? ms.toInt() : (ms * 1000).toInt());
  return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
}
