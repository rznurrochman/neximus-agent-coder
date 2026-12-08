// The Git menu's data: one repository's state (GET /api/git/r/{repo}/state, src/server/api_publish.rs), its commits,
// the actions (POST /api/git/r/{repo}/{action}), the GitHub account, and the pure parts of web/js/gitk: reading a
// unified diff, the patch of picked lines, conflict blocks, the commit graph's lanes.
import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/prefs.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';

/// The GitHub account of the server ({connected, login, name, avatar}), shared by every repository view.
final ValueNotifier<Map<String, dynamic>> githubStatus = ValueNotifier(<String, dynamic>{'connected': false});

/// How each repository pulls (ff | merge | rebase), remembered on the phone (Prefs 'git.pullModes').
final Map<String, String> _pullModes = {
  for (final e in asMap(Prefs.json('git.pullModes')).entries) e.key: str(e.value),
};

// ---------------------------------------------------------------- sudo (web/js/sudo.js apiSudo)

/// Asks the sudo password of the server's user (set by the Git page while it is open); true when it was typed right.
Future<bool> Function(String message)? gitSudoAsker;
Future<bool>? _asking;

/// A request of the Git menu: when git runs as another user through sudo and the server answers 403 `needsSudo`, the
/// sudo password is asked (once for the requests waiting together) and the request sent again.
Future<dynamic> gitRequest(Api api, String method, String path, {Object? body, Map<String, dynamic>? query}) async {
  for (var attempt = 0;; attempt++) {
    try {
      return await switch (method) {
        'GET' => api.get(path, query: query),
        'PUT' => api.put(path, body),
        'DELETE' => api.delete(path, body, query),
        _ => api.post(path, body ?? <String, dynamic>{}, query),
      };
    } on ApiError catch (e) {
      final d = e.data;
      if (e.status == 403 && d is Map && d['needsSudo'] == true && attempt < 3) {
        final ask = gitSudoAsker;
        if (ask != null && await (_asking ??= ask(e.message).whenComplete(() => _asking = null))) continue;
        throw ApiError('Cancelled: this needs root.', status: 403);
      }
      rethrow;
    }
  }
}

/// Asks the sudo password until it is right (POST /api/local/sudo) or cancelled.
Future<bool> askGitSudo(BuildContext context, String message) async {
  var note = message;
  for (;;) {
    if (!context.mounted) return false;
    final pw = await prompt(context, 'sudo password',
        hint: '$note\nThe password of your user on the server. The Neximus server keeps it in memory only, until you make it forget (Settings) or it stops. It is never saved.',
        obscure: true);
    if (pw == null || !context.mounted) return false;
    try {
      await apiOf(context).post('/api/local/sudo', {'password': pw});
      return true;
    } on ApiError catch (e) {
      note = e.message;
    }
  }
}

const commitPage = 400;

String short(Object? sha) {
  final s = str(sha);
  return s.length > 7 ? s.substring(0, 7) : s;
}

/// "dir/", "base" of a path.
(String, String) splitPath(String p) {
  final i = p.lastIndexOf('/');
  return i < 0 ? ('', p) : (p.substring(0, i + 1), p.substring(i + 1));
}

const letters = {'M': 'Modified', 'A': 'Added', 'D': 'Deleted', 'R': 'Renamed', 'C': 'Copied', 'U': 'Conflict', 'T': 'Type changed', '?': 'New'};

/// The letter of a working-tree file (as the web's letterOf).
String letterOf(Map<String, dynamic> f) => f['conflict'] == true
    ? 'U'
    : f['untracked'] == true
        ? '?'
        : (str(f['worktree']) != '.' ? str(f['worktree']) : str(f['index']));

bool isUnstaged(Map<String, dynamic> f) => f['conflict'] != true && (f['untracked'] == true || str(f['worktree']) != '.');
bool isStaged(Map<String, dynamic> f) => f['conflict'] != true && f['untracked'] != true && str(f['index']) != '.' && str(f['index']) != '?';

String stripStash(Object? m) => str(m).replaceFirst(RegExp(r'^(On|WIP on) [^:]+: '), '');

String initials(String name) {
  final w = name.split(RegExp(r'[\s._-]+')).where((x) => x.isNotEmpty).take(2).map((x) => x[0].toUpperCase()).join();
  return w.isEmpty ? '?' : w;
}

/// A colour from a name (an author's avatar).
Color hashColor(String text) {
  var h = 0;
  for (final c in text.codeUnits) {
    h = (h * 31 + c) & 0x7fffffff;
  }
  return HSLColor.fromAHSL(1, (h % 360).toDouble(), 0.6, 0.55).toColor();
}

/// A date of git (seconds) in full.
String fullDate(Object? seconds) {
  final s = intOf(seconds);
  if (s == 0) return '';
  final d = DateTime.fromMillisecondsSinceEpoch(s * 1000);
  String two(int n) => n.toString().padLeft(2, '0');
  return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
}

/// A reference pointing at a commit.
class GitRef {
  const GitRef(this.kind, this.name, {this.current = false, this.remotes = const []});
  /// local | remote | tag | head
  final String kind;
  final String name;
  final bool current;
  final List<String> remotes;
}

// ---------------------------------------------------------------- one repository

class GitRepo extends ChangeNotifier {
  GitRepo(this.api, this.id, this.name, {this.worktreeOf});

  final Api api;
  final String id;
  String name;
  /// the agent this agent's worktree belongs to (a parallel agent), or null
  String? worktreeOf;

  Map<String, dynamic>? state;
  List<Map<String, dynamic>> commits = [];
  bool more = false;
  /// {remote, slug, pulls} | {error, pulls: []}
  Map<String, dynamic>? pulls;
  bool _pullsLoading = false;
  /// {worktrees} | {error, worktrees: []}
  Map<String, dynamic>? worktrees;
  bool _wtLoading = false;
  int busy = 0;
  Object? error;
  String _sig = '';
  String _filesSig = '';
  bool _disposed = false;
  Future<void>? _loading;

  /// the commit message being written (kept while the tabs change)
  final summary = TextEditingController();
  final body = TextEditingController();
  bool amend = false;

  @override
  void dispose() {
    _disposed = true;
    summary.dispose();
    body.dispose();
    super.dispose();
  }

  void changed() {
    if (!_disposed) notifyListeners();
  }

  String get base => '/api/git/r/${Uri.encodeComponent(id)}';
  Future<dynamic> get(String path, [Map<String, dynamic>? query]) => gitRequest(api, 'GET', '$base$path', query: query);
  Future<dynamic> post(String path, [Object? body]) => gitRequest(api, 'POST', '$base$path', body: body ?? <String, dynamic>{});

  String get pullMode => _pullModes[id] ?? 'ff';
  set pullMode(String m) {
    _pullModes[id] = m;
    Prefs.setJson('git.pullModes', _pullModes);
    changed();
  }

  // ----- the state's parts

  Map<String, dynamic> get status => asMap(state?['status']);
  bool get isRepo => status['repo'] == true;
  List<Map<String, dynamic>> _list(String k) => asList(state?[k]).map(asMap).toList();
  List<Map<String, dynamic>> get files => asList(status['files']).map(asMap).toList();
  List<Map<String, dynamic>> get branches => _list('branches');
  List<Map<String, dynamic>> get remoteBranches => _list('remoteBranches');
  List<Map<String, dynamic>> get tags => _list('tags');
  List<Map<String, dynamic>> get stashes => _list('stashes');
  List<Map<String, dynamic>> get remotes => _list('remotes');
  String get operation => str(state?['operation']);
  String get headSha => str(state?['headSha']);
  String get branch => str(status['branch']);
  bool get dirty => files.isNotEmpty;
  bool get hasGithubRemote => remotes.any((r) => r['github'] != null);
  bool get isAgent => id.startsWith('a-');
  int get conflicts => files.where((f) => f['conflict'] == true).length;

  String? get defaultRemote {
    final r = remotes;
    if (r.any((x) => x['name'] == 'origin')) return 'origin';
    return r.isEmpty ? null : str(r.first['name']);
  }

  Map<String, dynamic>? branchOf(String name) => branches.where((b) => b['name'] == name).firstOrNull;
  Map<String, dynamic>? stashOf(String sha) => stashes.where((s) => s['sha'] == sha).firstOrNull;
  Map<String, dynamic>? commitOf(String sha) => commits.where((c) => c['sha'] == sha).firstOrNull;

  /// Which refs point at each commit (a local branch with the same remote branch shows once, with a cloud).
  Map<String, List<GitRef>> refsByCommit() {
    final map = <String, List<GitRef>>{};
    void add(String sha, GitRef r) => (map[sha] ??= []).add(r);
    final same = <String>{};
    for (final b in branches) {
      final twins = remoteBranches.where((r) => r['branch'] == b['name'] && r['sha'] == b['sha']).map((r) => str(r['remote'])).toList();
      for (final t in twins) {
        same.add('$t/${b['name']}');
      }
      add(str(b['sha']), GitRef('local', str(b['name']), current: b['current'] == true, remotes: twins));
    }
    for (final r in remoteBranches) {
      if (!same.contains(r['name'])) add(str(r['sha']), GitRef('remote', str(r['name'])));
    }
    for (final t in tags) {
      add(str(t['sha']), GitRef('tag', str(t['name'])));
    }
    if (branch.isEmpty && headSha.isNotEmpty) add(headSha, const GitRef('head', 'HEAD'));
    return map;
  }

  String _signature(Map<String, dynamic> s) {
    if (asMap(s['status'])['repo'] != true) return 'none';
    String names(String k, String a, String b) => asList(s[k]).map((x) => '${asMap(x)[a]}${asMap(x)[b]}').join(',');
    return [s['headSha'], names('branches', 'name', 'sha'), names('remoteBranches', 'name', 'sha'), names('tags', 'name', 'sha'), names('stashes', 'ref', 'sha')].join('|');
  }

  // ----- loading

  Future<void> refresh({bool log = false, bool quiet = false}) {
    return _loading ??= _refresh(log: log, quiet: quiet).whenComplete(() => _loading = null);
  }

  Future<void> _refresh({bool log = false, bool quiet = false}) async {
    if (!quiet) {
      busy++;
      changed();
    }
    try {
      final s = asMap(await get('/state'));
      final sig = _signature(s);
      final filesSig = '${asMap(s['status'])['files']}|${s['operation']}';
      final changedRefs = sig != _sig;
      final changedFiles = filesSig != _filesSig;
      state = s;
      error = null;
      _filesSig = filesSig;
      if (asMap(s['status'])['repo'] == true && (log || changedRefs)) {
        _sig = sig;
        worktrees = null;
        await _loadLog(commits.length > commitPage ? commits.length : commitPage);
      } else {
        _sig = sig;
      }
      if (!quiet || changedRefs || changedFiles) changed();
    } catch (e) {
      if (!quiet || state == null) {
        error = e;
        changed();
      }
    } finally {
      if (!quiet) {
        busy--;
        changed();
      }
    }
  }

  Future<void> _loadLog(int limit) async {
    final d = asMap(await get('/log', {'limit': limit}));
    commits = asList(d['commits']).map(asMap).toList();
    more = d['more'] == true;
  }

  Future<void> loadMore(BuildContext context) async {
    busy++;
    changed();
    try {
      final d = asMap(await get('/log', {'skip': commits.length, 'limit': commitPage}));
      commits = [...commits, ...asList(d['commits']).map(asMap)];
      more = d['more'] == true;
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    } finally {
      busy--;
      changed();
    }
  }

  Future<void> loadPulls({bool force = false}) async {
    if (_pullsLoading || (pulls != null && !force)) return;
    _pullsLoading = true;
    if (force) pulls = null;
    changed();
    try {
      pulls = asMap(await get('/pulls'));
    } catch (e) {
      pulls = {'error': '$e', 'pulls': <dynamic>[]};
    } finally {
      _pullsLoading = false;
      changed();
    }
  }

  Future<void> loadWorktrees() async {
    if (_wtLoading || worktrees != null) return;
    _wtLoading = true;
    try {
      worktrees = asMap(await get('/worktrees'));
    } catch (e) {
      worktrees = {'error': '$e', 'worktrees': <dynamic>[]};
    } finally {
      _wtLoading = false;
      changed();
    }
  }

  /// Runs an action: its output (the last lines) in a toast, then everything read again. Null when it failed.
  Future<Map<String, dynamic>?> act(BuildContext context, String action, [Map<String, dynamic> args = const {}, String done = '', bool quiet = false]) async {
    busy++;
    changed();
    try {
      final r = asMap(await post('/$action', args));
      if (context.mounted) {
        if (r['conflicts'] == true) {
          toast(context, 'Stopped for conflicts: resolve them in Changes, then Continue.', error: true);
        } else if (!quiet) {
          final lines = str(r['output']).trim().split('\n');
          var text = done.isNotEmpty ? done : lines.skip(lines.length > 2 ? lines.length - 2 : 0).join(' ');
          if (text.length > 220) text = '${text.substring(0, 220)}…';
          if (text.isNotEmpty) toast(context, text);
        }
      }
      await refresh(log: true, quiet: true);
      changed();
      return r;
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
      return null;
    } finally {
      busy--;
      changed();
    }
  }
}

// ---------------------------------------------------------------- diffs (web/js/gitk/diff.js)

class DLine {
  const DLine(this.t, this.s, this.o, this.n);
  /// ' ' context, '-' removed, '+' added, '\\' no newline at end of file
  final String t;
  final String s;
  final int? o, n;
}

class DHunk {
  DHunk(this.head, this.oldStart, this.newStart, this.context);
  final String head, context;
  final int oldStart, newStart;
  final List<DLine> lines = [];
}

class ParsedDiff {
  ParsedDiff(this.header, this.hunks);
  final List<String> header;
  final List<DHunk> hunks;
  String get _h => header.join('\n');
  bool get isNew => RegExp(r'^new file mode', multiLine: true).hasMatch(_h);
  bool get isDeleted => RegExp(r'^deleted file mode', multiLine: true).hasMatch(_h);
  bool get isRename => RegExp(r'^rename from', multiLine: true).hasMatch(_h);
  bool get binary => RegExp(r'^Binary files .* differ$', multiLine: true).hasMatch(_h);
  /// single hunks / lines can be staged: a plain change of an existing file
  bool get partial => hunks.isNotEmpty && !isNew && !isDeleted && !isRename && !binary;
}

ParsedDiff parseDiff(String text) {
  final header = <String>[];
  final hunks = <DHunk>[];
  DHunk? hunk;
  var o = 0, n = 0;
  final re = RegExp(r'^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$');
  for (final line in text.split('\n')) {
    final m = re.firstMatch(line);
    if (m != null) {
      hunk = DHunk(line, int.parse(m[1]!), int.parse(m[2]!), m[3]!.trim());
      hunks.add(hunk);
      o = hunk.oldStart;
      n = hunk.newStart;
      continue;
    }
    if (hunk == null) {
      if (line.isNotEmpty || header.isNotEmpty) header.add(line);
      continue;
    }
    if (line.isEmpty) continue;
    final t = line[0];
    if (t == ' ') {
      hunk.lines.add(DLine(' ', line.substring(1), o++, n++));
    } else if (t == '-') {
      hunk.lines.add(DLine('-', line.substring(1), o++, null));
    } else if (t == '+') {
      hunk.lines.add(DLine('+', line.substring(1), null, n++));
    } else if (t == '\\') {
      hunk.lines.add(DLine('\\', line.substring(1).trim(), null, null));
    }
  }
  while (header.isNotEmpty && header.last.isEmpty) {
    header.removeLast();
  }
  return ParsedDiff(header, hunks);
}

/// A patch with only the chosen lines (hunk index → line indexes). reverse: applied with -R (unstage, discard).
String buildPatch(ParsedDiff d, Map<int, Set<int>> selected, bool reverse) {
  final out = d.header.where((l) => RegExp(r'^(diff --git|--- |\+\+\+ |old mode|new mode)').hasMatch(l)).toList();
  var any = false;
  for (var hi = 0; hi < d.hunks.length; hi++) {
    final pick = selected[hi];
    if (pick == null || pick.isEmpty) continue;
    final h = d.hunks[hi];
    final body = <String>[];
    var oldCount = 0, newCount = 0;
    var kept = false;
    for (var li = 0; li < h.lines.length; li++) {
      final l = h.lines[li];
      if (l.t == '\\') {
        if (kept) body.add('\\ ${l.s}');
        continue;
      }
      kept = true;
      if (l.t == ' ') {
        body.add(' ${l.s}');
        oldCount++;
        newCount++;
      } else if (pick.contains(li)) {
        body.add('${l.t}${l.s}');
        if (l.t == '-') {
          oldCount++;
        } else {
          newCount++;
        }
        any = true;
      } else if ((l.t == '-' && !reverse) || (l.t == '+' && reverse)) {
        body.add(' ${l.s}');
        oldCount++;
        newCount++;
      } else {
        kept = false;
      }
    }
    out.add('@@ -${h.oldStart},$oldCount +${h.newStart},$newCount @@');
    out.addAll(body);
  }
  return any ? '${out.join('\n')}\n' : '';
}

/// Every changed line of one hunk, as a selection.
Map<int, Set<int>> hunkSelection(ParsedDiff d, int hi) {
  final set = <int>{};
  final lines = d.hunks[hi].lines;
  for (var i = 0; i < lines.length; i++) {
    if (lines[i].t == '-' || lines[i].t == '+') set.add(i);
  }
  return {hi: set};
}

// ---------------------------------------------------------------- conflicts

/// Plain text, or a conflict block (ours / theirs with their labels).
class CPart {
  CPart.text(this.text)
      : ours = const [],
        theirs = const [],
        oursLabel = '',
        theirsLabel = '';
  CPart.block(this.oursLabel) : text = null, ours = [], theirs = [], theirsLabel = '';
  final List<String>? text;
  final List<String> ours, theirs;
  final String oursLabel;
  String theirsLabel;
  bool get isText => text != null;
}

List<CPart> parseConflicts(String text) {
  final parts = <CPart>[];
  final lines = text.split('\n');
  var plain = <String>[];
  var i = 0;
  while (i < lines.length) {
    final line = lines[i];
    if (line.startsWith('<<<<<<<')) {
      if (plain.isNotEmpty) parts.add(CPart.text(plain));
      plain = [];
      final block = CPart.block(line.substring(7).trim());
      var where = 'ours';
      i++;
      for (; i < lines.length; i++) {
        final l = lines[i];
        if (where == 'ours' && l.startsWith('|||||||')) {
          where = 'base';
        } else if ((where == 'ours' || where == 'base') && l.startsWith('=======')) {
          where = 'theirs';
        } else if (where == 'theirs' && l.startsWith('>>>>>>>')) {
          block.theirsLabel = l.substring(7).trim();
          break;
        } else if (where == 'ours') {
          block.ours.add(l);
        } else if (where == 'theirs') {
          block.theirs.add(l);
        }
      }
      parts.add(block);
      i++;
      continue;
    }
    plain.add(line);
    i++;
  }
  if (plain.isNotEmpty) parts.add(CPart.text(plain));
  return parts;
}

String resolveConflicts(List<CPart> parts, List<Set<String>> choices) {
  final out = <String>[];
  var k = 0;
  for (final p in parts) {
    if (p.isText) {
      out.addAll(p.text!);
    } else {
      final c = k < choices.length ? choices[k] : <String>{};
      k++;
      if (c.contains('ours')) out.addAll(p.ours);
      if (c.contains('theirs')) out.addAll(p.theirs);
    }
  }
  return out.join('\n');
}

// ---------------------------------------------------------------- the commit graph (web/js/gitk/graph.js)

const laneColors = [
  Color(0xFF4DA3FF), Color(0xFFF472B6), Color(0xFF34D399), Color(0xFFFBBF24), Color(0xFFA78BFA), Color(0xFF22D3EE), //
  Color(0xFFFB923C), Color(0xFFF87171), Color(0xFFA3E635), Color(0xFFE879F9), Color(0xFF60A5FA), Color(0xFF2DD4BF),
];
Color laneColor(int i) => laneColors[i % laneColors.length];

class GraphRow {
  GraphRow(this.sha, this.lane, this.before, this.after, this.parents);
  final String sha;
  final int lane;
  /// what each lane waits for above / below the row
  final List<String?> before, after;
  /// the lanes its lines go down to
  final List<int> parents;
}

class GraphLayout {
  GraphLayout(this.rows, this.width);
  final List<GraphRow> rows;
  final int width;
}

/// The lane of each commit ([(sha, parents)] newest first) and the lines between them.
GraphLayout layoutGraph(List<(String, List<String>)> commits) {
  final lanes = <String?>[];
  final rows = <GraphRow>[];
  var width = 1;
  int free() {
    final i = lanes.indexOf(null);
    if (i != -1) return i;
    lanes.add(null);
    return lanes.length - 1;
  }

  for (final (sha, ps) in commits) {
    final before = List<String?>.of(lanes);
    var lane = lanes.indexOf(sha);
    if (lane == -1) lane = free();
    for (var i = 0; i < lanes.length; i++) {
      if (i != lane && lanes[i] == sha) lanes[i] = null;
    }
    final parents = <int>[];
    if (ps.isEmpty) {
      lanes[lane] = null;
    } else {
      final first = ps.first;
      final there = lanes.indexOf(first);
      if (there != -1 && there < lane) {
        lanes[lane] = null;
        parents.add(there);
      } else {
        lanes[lane] = first;
        parents.add(lane);
      }
      for (final p in ps.skip(1)) {
        var j = lanes.indexOf(p);
        if (j == -1) {
          j = free();
          lanes[j] = p;
        }
        parents.add(j);
      }
    }
    while (lanes.isNotEmpty && lanes.last == null) {
      lanes.removeLast();
    }
    rows.add(GraphRow(sha, lane, before, List<String?>.of(lanes), parents));
    final w = [before.length, lanes.length, lane + 1].reduce((a, b) => a > b ? a : b);
    if (w > width) width = w;
  }
  return GraphLayout(rows, width);
}

const laneW = 16.0;
const lanePad = 12.0;
double laneX(int i) => lanePad + i * laneW;

/// The width of the graph column for [lanes] lanes shown.
double graphWidth(int lanes) => laneX(lanes - 1) + lanePad;

/// One row of the graph: lines through it and its dot.
class GraphRowPainter extends CustomPainter {
  GraphRowPainter(this.row, this.maxLanes, {required this.kind, required this.head, required this.dotFill});
  final GraphRow row;
  final int maxLanes;
  /// commit | merge | wip
  final String kind;
  final bool head;
  final Color dotFill;

  @override
  void paint(Canvas canvas, Size size) {
    final h = size.height;
    final mid = h / 2;
    int clamp(int i) => i < maxLanes ? i : maxLanes - 1;
    Paint pen(int lane) => Paint()
      ..color = laneColor(lane)
      ..strokeWidth = 2
      ..style = PaintingStyle.stroke;
    void curve(int color, double x1, double y1, double x2, double y2) {
      final p = Path()..moveTo(x1, y1);
      if (x1 == x2) {
        p.lineTo(x2, y2);
      } else {
        final m = (y1 + y2) / 2;
        p.cubicTo(x1, m, x2, m, x2, y2);
      }
      canvas.drawPath(p, pen(color));
    }

    final x = laneX(clamp(row.lane));
    for (var i = 0; i < row.before.length; i++) {
      final sha = row.before[i];
      if (sha == null || i >= maxLanes) continue;
      if (sha == row.sha) {
        curve(i, laneX(i), 0, x, mid);
      } else if (i < row.after.length && row.after[i] == sha) {
        curve(i, laneX(i), 0, laneX(i), h);
      }
    }
    for (final j in row.parents) {
      if (j >= maxLanes && row.lane >= maxLanes) continue;
      curve(j == row.lane ? row.lane : j, x, mid, laneX(clamp(j)), h);
    }
    final color = laneColor(row.lane);
    if (kind == 'wip') {
      canvas.drawCircle(Offset(x, mid), 6, Paint()..color = dotFill);
      canvas.drawCircle(
          Offset(x, mid),
          6,
          Paint()
            ..color = color
            ..style = PaintingStyle.stroke
            ..strokeWidth = 2);
    } else if (kind == 'merge') {
      canvas.drawCircle(Offset(x, mid), 4.5, Paint()..color = color);
    } else {
      final r = head ? 7.0 : 6.0;
      canvas.drawCircle(Offset(x, mid), r, Paint()..color = dotFill);
      canvas.drawCircle(
          Offset(x, mid),
          r,
          Paint()
            ..color = color
            ..style = PaintingStyle.stroke
            ..strokeWidth = head ? 3 : 2);
    }
  }

  @override
  bool shouldRepaint(GraphRowPainter old) => old.row != row || old.maxLanes != maxLanes || old.kind != kind || old.head != head || old.dotFill != dotFill;
}
