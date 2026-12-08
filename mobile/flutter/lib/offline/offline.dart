// Whether the paired server can be reached. A call of the paired server's Api that gets no answer at all (no
// connection, the connection broke, a tunnel that answers "bad gateway" for it) turns the app offline; from then on
// its calls do not wait for the network: they are answered on the phone (lib/offline/local_api.dart) until a probe
// (GET /api/meta, 4 s, every 10 s while the app is shown, at once when it comes back to the foreground or on Retry)
// gets an answer. Back online, the changes made offline are synced (lib/offline/sync.dart) and the views reload.
//
// Only the paired server's calls are covered (`covers(baseUrl)`): a page that talks to another address, and the
// tests of lib/core/api.dart (no paired server), behave as before.
import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../core/api.dart';
import '../core/prefs.dart';

class Offline extends ChangeNotifier {
  Offline._();
  static final Offline instance = Offline._();

  /// the paired server's base URL (null: not paired)
  String? url;
  String _token = '';
  /// the server cannot be reached
  bool offline = false;
  /// since when
  DateTime? since;
  /// the last answer of the server: what the phone shows offline is from then or before
  DateTime? lastContact;
  /// a probe is under way
  bool probing = false;
  /// how often a probe is sent while offline (tests shorten or stretch it)
  Duration probeEvery = const Duration(seconds: 10);
  Duration probeTimeout = const Duration(seconds: 4);

  bool _foreground = true;
  Timer? _timer;
  DateTime? _savedContact;
  Completer<void> _went = Completer<void>();

  /// What runs when the server answers again (sync, refresh): registered by lib/offline/offline_mode.dart.
  final List<Future<void> Function()> onBackOnline = [];
  /// What runs when the server stops answering (save the live data now).
  final List<void Function()> onOffline = [];

  /// Calls of [baseUrl] go through the offline mode (it is the paired server).
  bool covers(String baseUrl) => url != null && baseUrl == url;

  /// Calls of [baseUrl] are answered on the phone now.
  bool isOffline(String baseUrl) => offline && covers(baseUrl);

  /// Completes when the server goes offline (a call that is still connecting gives up then).
  Future<void> get wentOffline => _went.future;

  /// The paired server changed (or none): online until a call says otherwise.
  void attach(String? baseUrl, String token) {
    _timer?.cancel();
    _timer = null;
    url = baseUrl;
    _token = token;
    final was = offline;
    offline = false;
    since = null;
    probing = false;
    if (_went.isCompleted) _went = Completer<void>();
    final ms = baseUrl == null ? null : Prefs.number('offline.lastContact');
    lastContact = ms == null ? null : DateTime.fromMillisecondsSinceEpoch(ms);
    _savedContact = lastContact;
    if (was || baseUrl == null) notifyListeners();
  }

  /// A call of [baseUrl] got no answer.
  void noAnswer(String baseUrl) {
    if (!covers(baseUrl) || offline) return;
    offline = true;
    since = DateTime.now();
    if (!_went.isCompleted) _went.complete();
    for (final f in [...onOffline]) {
      try {
        f();
      } catch (_) {}
    }
    _schedule();
    notifyListeners();
  }

  /// A call of [baseUrl] got an answer (any HTTP status of the server itself).
  void answered(String baseUrl) {
    if (!covers(baseUrl)) return;
    final now = DateTime.now();
    lastContact = now;
    // (remembered for the next start, at most once a minute)
    if (_savedContact == null || now.difference(_savedContact!).inSeconds >= 60) {
      _savedContact = now;
      Prefs.setNumber('offline.lastContact', now.millisecondsSinceEpoch);
    }
    if (offline) _backOnline();
  }

  void _backOnline() {
    offline = false;
    since = null;
    _timer?.cancel();
    _timer = null;
    _went = Completer<void>();
    notifyListeners();
    for (final f in [...onBackOnline]) {
      unawaited(f().catchError((_) {}));
    }
  }

  /// The app was shown again (or left): probes only while it is shown, one at once when it comes back.
  void setForeground(bool fg) {
    if (fg == _foreground) return;
    _foreground = fg;
    if (!offline) return;
    if (fg) {
      unawaited(probe());
      _schedule();
    } else {
      _timer?.cancel();
      _timer = null;
    }
  }

  void _schedule() {
    _timer?.cancel();
    _timer = null;
    if (!offline || !_foreground || url == null) return;
    _timer = Timer.periodic(probeEvery, (_) => probe());
  }

  /// Stops the probes (tests; the app stops them by coming back online).
  void stopProbes() {
    _timer?.cancel();
    _timer = null;
  }

  /// Asks the server (GET /api/meta): true when it answered (then the app is online).
  Future<bool> probe({Duration? timeout}) async {
    final u = url;
    if (u == null || probing) return !offline;
    final probeTimeout = timeout ?? this.probeTimeout;
    probing = true;
    if (offline) notifyListeners();
    final client = HttpClient()..connectionTimeout = probeTimeout;
    var ok = false;
    try {
      final api = Api(u, _token);
      final req = await client.getUrl(api.uri('/api/meta')).timeout(probeTimeout);
      api.headers.forEach(req.headers.set);
      final r = await req.close().timeout(probeTimeout);
      final text = await r.transform(const SystemEncoding().decoder).join().timeout(probeTimeout);
      api.close();
      ok = !Api.isGatewayError(r.statusCode, text);
    } catch (_) {
      ok = false;
    } finally {
      client.close(force: true);
    }
    probing = false;
    if (u != url) return ok;
    if (ok) {
      answered(u);
    } else {
      noAnswer(u);
      notifyListeners();
    }
    return ok;
  }
}
