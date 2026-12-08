// The Android SDK Manager of Help › Dependencies (src/server/pages_infra/sdk.rs on top of src/vms/avd/pkgs.rs; the
// desktop's src/views/help_sdk.rs): every SDK package of the server, installed or offered, as Android Studio's SDK
// Manager shows them, with checkboxes. Ticking a package that is not installed installs it, unticking an installed
// one removes it, ticking one with an update updates it; ONE Apply plans the whole set (dependencies, download size,
// licences, warnings) and runs it as one sdkmanager job of the server.
//   GET  /api/deps/android[?refresh=1] → {packages, licences, listedAt, note, settings, sdkRoot, sdkExists, canManage,
//        channels, jobs}
//   POST /api/deps/android/plan {install, remove} → {install, remove, also, download, unknownSizes, frees, licences,
//        warnings}
//   POST /api/deps/android/apply {install, remove, acceptLicences} → {id}; …/update {acceptLicences} → {id};
//        …/licences → {id}; GET/POST /api/deps/android/settings
//   jobs: GET /api/avd/jobs, POST /api/avd/jobs/{id}/cancel, DELETE /api/avd/jobs/{id} (kind "sdk-*").
// The listing is a GET: kept on the phone like every menu's data (lib/offline), so it shows offline; the changes are
// POSTs and wait for the server.
import 'package:flutter/foundation.dart';

import '../../core/api.dart';
import '../../offline/offline.dart';
import 'help_common.dart';

Map<String, dynamic> _m(Object? v) => v is Map ? v.map((k, v) => MapEntry('$k', v)) : <String, dynamic>{};
List<dynamic> _l(Object? v) => v is List ? v : const [];
String _s(Object? v) => v == null ? '' : '$v';
int? _i(Object? v) => v is num ? v.toInt() : null;

/// One SDK package (pkgs.rs `Package`).
class SdkPackage {
  SdkPackage(Map<String, dynamic> j)
      : path = _s(j['path']),
        name = _s(j['name']).isEmpty ? _s(j['path']) : _s(j['name']),
        kind = _s(j['kind']),
        tab = _s(j['tab']),
        api = _s(j['api']),
        apiLevel = _i(j['apiLevel']) ?? 0,
        androidName = _s(j['androidName']),
        installed = _s(j['installed']),
        available = _s(j['available']),
        update = j['update'] == true,
        location = _s(j['location']),
        disk = _i(j['disk']),
        download = _i(j['download']),
        licence = _s(j['licence']),
        deps = [for (final d in _l(j['deps'])) '$d'],
        obsolete = j['obsolete'] == true,
        channel = _i(j['channel']) ?? 0;

  final String path, name, kind, tab, api, androidName, installed, available, location, licence;
  final int apiLevel, channel;
  final bool update, obsolete;
  final int? disk, download;
  final List<String> deps;

  bool get isInstalled => installed.isNotEmpty;
  /// the revision shown: the installed one, else the one offered
  String get revision => isInstalled ? installed : available;
  String get version => androidName.isNotEmpty ? androidName : (api.isNotEmpty ? 'API $api' : '');
}

/// A licence (pkgs.rs `Licence`).
class SdkLicence {
  SdkLicence(Map<String, dynamic> j)
      : id = _s(j['id']),
        text = _s(j['text']),
        accepted = j['accepted'] == true;
  final String id, text;
  final bool accepted;
}

/// A row with one checkbox: a single package, or (package details off) a group whose box acts on its [target]
/// (the newest of the group) and on every installed member.
class SdkRow {
  SdkRow({required this.key, required this.title, required this.members, required this.target, this.group = false, List<SdkPackage>? related})
      : related = related ?? members;
  final String key, title;
  /// what the checkbox installs / removes
  final List<SdkPackage> members;
  /// what is installed when the box is ticked
  final SdkPackage target;
  final bool group;
  /// what the row's status counts (an Android version: all of its packages)
  final List<SdkPackage> related;
}

class SdkSection {
  SdkSection(this.title, this.rows);
  /// "" = no header
  final String title;
  final List<SdkRow> rows;
}

/// The kinds of the SDK Tools tab, in Android Studio's order, with their names.
const sdkToolKinds = ['build-tools', 'ndk', 'cmake', 'cmdline-tools', 'emulator', 'platform-tools', 'extra', 'other'];

/// Kinds with many versions side by side (one row each with package details on, one row for all of them off).
const sdkMultiKinds = {'build-tools', 'ndk', 'cmake', 'cmdline-tools'};

String sdkKindLabel(String kind) => switch (kind) {
      'platform' => tr('SDK Platform', 'SDK Platform'),
      'sources' => tr('Sources for Android SDK', 'Kode sumber Android SDK'),
      'system-image' => tr('System images', 'System image'),
      'add-on' => tr('Add-ons', 'Add-on'),
      'build-tools' => 'Android SDK Build-Tools',
      'ndk' => 'NDK (Side by side)',
      'cmake' => 'CMake',
      'cmdline-tools' => 'Android SDK Command-line Tools',
      'emulator' => 'Android Emulator',
      'platform-tools' => 'Android SDK Platform-Tools',
      'extra' => tr('Extras', 'Ekstra'),
      _ => tr('Other', 'Lainnya'),
    };

/// The state of the SDK Manager: the listing, the ticks, the jobs.
class SdkManager extends ChangeNotifier {
  SdkManager(this.api);
  final Api api;

  Map<String, dynamic>? data;
  String? error;
  bool loading = false;
  /// asking sdkmanager again (refresh=1: slow)
  bool refreshing = false;
  bool _disposed = false;

  /// path → wanted: true = install / update, false = remove (only differences from what is installed)
  final Map<String, bool> want = {};

  /// the sdk-* jobs (from the listing, then /api/avd/jobs while one runs)
  List<Map<String, dynamic>> jobs = [];
  final Set<String> closedJobs = {};
  final Set<String> _doneSeen = {};
  bool _seeded = false;

  /// a job ended (its title and how): the page tells it
  void Function(String text, bool error)? onMessage;

  List<SdkPackage> packages = [];
  List<SdkLicence> licences = [];

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }

  @override
  void notifyListeners() {
    if (!_disposed) super.notifyListeners();
  }

  bool get offline => Offline.instance.isOffline(api.baseUrl);

  // ---------- the listing

  Map<String, dynamic> get settings => _m(data?['settings']);
  bool get canManage => data?['canManage'] == true;
  String get note => _s(data?['note']);
  String get sdkRoot => _s(data?['sdkRoot']);
  bool get sdkExists => data?['sdkExists'] == true;
  int get listedAt => _i(data?['listedAt']) ?? 0;
  List<String> get channels {
    final c = [for (final x in _l(data?['channels'])) '$x'];
    return c.isEmpty ? const ['Stable', 'Beta', 'Dev', 'Canary'] : c;
  }

  SdkPackage? byPath(String path) => packages.where((p) => p.path == path).firstOrNull;
  String nameOf(String path) => byPath(path)?.name ?? path;
  List<SdkPackage> get updates => packages.where((p) => p.update).toList();
  List<SdkLicence> get unaccepted => licences.where((l) => !l.accepted).toList();

  /// Loads the listing; [refresh] asks sdkmanager again (not while offline: the kept list is shown).
  Future<void> load({bool refresh = false}) async {
    if (loading) return;
    final fresh = refresh && !offline;
    loading = true;
    refreshing = fresh;
    notifyListeners();
    try {
      final d = _m(await api.get('/api/deps/android', query: fresh ? {'refresh': '1'} : null, timeout: Duration(minutes: fresh ? 6 : 2)));
      take(d);
      error = null;
    } catch (e) {
      error = '$e';
    } finally {
      loading = false;
      refreshing = false;
      notifyListeners();
    }
  }

  /// Takes a listing (also used by tests).
  void take(Map<String, dynamic> d) {
    data = d;
    packages = [for (final p in _l(d['packages'])) SdkPackage(_m(p))];
    licences = [for (final l in _l(d['licences'])) SdkLicence(_m(l))];
    // (ticks of packages that are gone, or that the change made true already)
    want.removeWhere((path, w) {
      final p = byPath(path);
      if (p == null) return true;
      return w ? (p.isInstalled && !p.update) : !p.isInstalled;
    });
    _takeJobs(_l(d['jobs']));
  }

  // ---------- the ticks

  void _set(SdkPackage p, bool on) {
    if (on) {
      if (p.isInstalled && !p.update) {
        want.remove(p.path);
      } else {
        want[p.path] = true;
      }
    } else {
      if (p.isInstalled) {
        want[p.path] = false;
      } else {
        want.remove(p.path);
      }
    }
  }

  /// The box of a row as nothing was ticked: true installed (newest), false not installed, null partly / an update.
  bool? natural(SdkRow r) {
    if (!r.members.any((p) => p.isInstalled)) return false;
    return r.target.isInstalled && !r.target.update ? true : null;
  }

  /// The box of a row now.
  bool? value(SdkRow r) {
    if (!r.members.any((p) => want.containsKey(p.path))) return natural(r);
    final installed = r.members.where((p) => p.isInstalled).toList();
    final kept = installed.where((p) => want[p.path] != false).length;
    final t = r.target;
    final targetOn = want[t.path] == true || (t.isInstalled && !t.update && want[t.path] != false);
    if (kept == 0 && !targetOn) return false;
    if (targetOn && kept == installed.length) return true;
    return null;
  }

  /// A tap on a row's box: not installed → install; installed → remove; an update (or a partly installed group) →
  /// update / install the newest, then remove, then back as it was.
  void tap(SdkRow r) {
    final v = value(r);
    final nat = natural(r);
    for (final p in r.members) {
      want.remove(p.path);
    }
    if (v == true) {
      for (final p in r.members) {
        if (p.isInstalled) _set(p, false);
      }
    } else if (v == false) {
      if (nat == false) _set(r.target, true);
      // (else: back to what is installed)
    } else {
      _set(r.target, true);
    }
    notifyListeners();
  }

  void reset() {
    want.clear();
    notifyListeners();
  }

  List<String> get installList => [for (final p in packages) if (want[p.path] == true) p.path];
  List<String> get removeList => [for (final p in packages) if (want[p.path] == false) p.path];
  bool get hasChanges => want.isNotEmpty;

  /// The known download of the ticked installs, and how many have no known size.
  ({int bytes, int unknown}) get downloadSize {
    var b = 0, u = 0;
    for (final p in packages) {
      if (want[p.path] != true) continue;
      if (p.download == null) {
        u++;
      } else {
        b += p.download!;
      }
    }
    return (bytes: b, unknown: u);
  }

  /// What a package becomes: "install", "update", "remove" or "".
  String change(SdkPackage p) => switch (want[p.path]) {
        true => p.isInstalled ? 'update' : 'install',
        false => 'remove',
        _ => '',
      };

  // ---------- the rows of the tabs

  bool _match(SdkPackage p, String q) =>
      q.isEmpty || '${p.name} ${p.path} ${p.androidName} api ${p.api} ${sdkKindLabel(p.kind)}'.toLowerCase().contains(q);

  bool _shown(SdkPackage p, bool hideObsolete) => !hideObsolete || !p.obsolete || p.isInstalled;

  /// The newest member worth installing: not obsolete; for the command-line tools "latest".
  static SdkPackage _newest(List<SdkPackage> l) {
    final latest = l.where((p) => p.path == 'cmdline-tools;latest').firstOrNull;
    if (latest != null) return latest;
    return l.where((p) => !p.obsolete && p.available.isNotEmpty).firstOrNull ?? l.where((p) => !p.obsolete).firstOrNull ?? l.first;
  }

  /// The SDK Platforms tab: one row per Android version (its SDK Platform), or with [details] every package of each
  /// version under its header.
  List<SdkSection> platformSections({bool details = false, String query = '', bool hideObsolete = true}) {
    final q = query.trim().toLowerCase();
    final byApi = <String, List<SdkPackage>>{};
    for (final p in packages.where((p) => p.tab == 'platforms' && _shown(p, hideObsolete))) {
      byApi.putIfAbsent(p.api, () => []).add(p);
    }
    String head(List<SdkPackage> l) {
      final p = l.first;
      return p.api.isEmpty ? tr('Other', 'Lainnya') : '${p.version}${p.androidName.isNotEmpty ? ' (API ${p.api})' : ''}';
    }

    if (details) {
      return [
        for (final e in byApi.entries)
          if (e.value.any((p) => _match(p, q)))
            SdkSection(head(e.value), [
              for (final p in e.value)
                if (_match(p, q) || head(e.value).toLowerCase().contains(q)) SdkRow(key: p.path, title: p.name, members: [p], target: p),
            ]),
      ];
    }
    final rows = <SdkRow>[];
    for (final e in byApi.entries) {
      final all = e.value;
      if (!all.any((p) => _match(p, q))) continue;
      final plat = all.where((p) => p.kind == 'platform').toList();
      final members = plat.isNotEmpty ? plat : all;
      rows.add(SdkRow(key: 'api:${e.key}', title: head(all), members: members, target: _newest(members), group: true, related: all));
    }
    return [SdkSection('', rows)];
  }

  /// The SDK Tools tab: one row per tool (the newest of build-tools, NDK, CMake, command-line tools), or with
  /// [details] every version under the tool's header.
  List<SdkSection> toolSections({bool details = false, String query = '', bool hideObsolete = true}) {
    final q = query.trim().toLowerCase();
    final byKind = <String, List<SdkPackage>>{};
    for (final p in packages.where((p) => p.tab != 'platforms' && _shown(p, hideObsolete))) {
      byKind.putIfAbsent(sdkToolKinds.contains(p.kind) ? p.kind : 'other', () => []).add(p);
    }
    final kinds = [for (final k in sdkToolKinds) if (byKind.containsKey(k)) k];
    if (details) {
      return [
        for (final k in kinds)
          if (byKind[k]!.any((p) => _match(p, q)))
            SdkSection(sdkKindLabel(k), [
              for (final p in byKind[k]!)
                if (_match(p, q)) SdkRow(key: p.path, title: p.name, members: [p], target: p),
            ]),
      ];
    }
    final rows = <SdkRow>[];
    for (final k in kinds) {
      final all = byKind[k]!;
      if (sdkMultiKinds.contains(k)) {
        if (!all.any((p) => _match(p, q))) continue;
        rows.add(SdkRow(key: 'kind:$k', title: sdkKindLabel(k), members: all, target: _newest(all), group: all.length > 1));
      } else {
        for (final p in all) {
          if (_match(p, q)) rows.add(SdkRow(key: p.path, title: p.name, members: [p], target: p));
        }
      }
    }
    return [SdkSection('', rows)];
  }

  // ---------- the server's changes

  Never _offline() => throw ApiError(tr('Offline: the SDK Manager changes the server\'s SDK, and the server cannot be reached. Try again when it is back.',
      'Offline: SDK Manager mengubah SDK di server, dan server tidak bisa dihubungi. Coba lagi setelah server kembali.'));

  /// What applying the ticks (or [install] / [remove]) would do.
  Future<Map<String, dynamic>> plan({List<String>? install, List<String>? remove}) async {
    if (offline) _offline();
    return _m(await api.post('/api/deps/android/plan', {'install': install ?? installList, 'remove': remove ?? removeList}));
  }

  /// Runs the ticks as one job; the ticks are cleared.
  Future<String> apply({required List<String> install, required List<String> remove, required bool acceptLicences}) async {
    if (offline) _offline();
    final r = _m(await api.post('/api/deps/android/apply', {'install': install, 'remove': remove, 'acceptLicences': acceptLicences}));
    want.clear();
    await pollJobs();
    return _s(r['id']);
  }

  Future<String> updateAll({required bool acceptLicences}) async {
    if (offline) _offline();
    final r = _m(await api.post('/api/deps/android/update', {'acceptLicences': acceptLicences}));
    await pollJobs();
    return _s(r['id']);
  }

  Future<String> acceptAllLicences() async {
    if (offline) _offline();
    final r = _m(await api.post('/api/deps/android/licences'));
    await pollJobs();
    return _s(r['id']);
  }

  Future<void> saveSettings(Map<String, dynamic> s) async {
    if (offline) _offline();
    await api.post('/api/deps/android/settings', s);
    await load();
  }

  // ---------- jobs

  /// The SDK Manager's jobs to show (not closed here).
  List<Map<String, dynamic>> get shownJobs => jobs.where((j) => !closedJobs.contains(_s(j['id']))).toList();
  bool get jobRunning => jobs.any((j) => j['done'] != true);

  void _takeJobs(List<dynamic> list) {
    jobs = [for (final j in list) if (_s(_m(j)['kind']).startsWith('sdk-')) _m(j)];
    var ended = false;
    for (final j in jobs) {
      final id = _s(j['id']);
      if (j['done'] == true && !_doneSeen.contains(id)) {
        _doneSeen.add(id);
        if (_seeded) {
          ended = true;
          final err = j['error'];
          onMessage?.call(err != null ? '${j['title']}: $err' : '${j['title']}: ${_s(j['text']).isEmpty ? tr('done', 'selesai') : j['text']}', err != null && j['cancelled'] != true);
        }
      }
    }
    _seeded = true;
    // (a job ended: what is installed changed)
    if (ended && !loading) Future.microtask(load);
  }

  /// The jobs again (while one runs: the page asks every second while it is shown).
  Future<void> pollJobs() async {
    try {
      final r = _m(await api.get('/api/avd/jobs'));
      _takeJobs(_l(r['jobs']));
      notifyListeners();
    } catch (_) {}
  }

  Future<void> cancelJob(String id) async {
    await api.post('/api/avd/jobs/${Uri.encodeComponent(id)}/cancel');
    await pollJobs();
  }

  Future<void> closeJob(String id) async {
    closedJobs.add(id);
    notifyListeners();
    try {
      await api.delete('/api/avd/jobs/${Uri.encodeComponent(id)}');
    } catch (_) {}
  }
}
