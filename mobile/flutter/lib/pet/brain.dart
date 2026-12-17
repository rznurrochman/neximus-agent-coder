// What the pet feels and says, from the agents' states: src/views/pet/brain.rs in Dart (change both). No widgets and
// no clock of its own (the time is given, in seconds), so that it can be tested.
enum Mood { idle, working, waiting, done, error, sleep, drag, love }

/// An agent as the pet sees it. [status]: working, your turn, running, exited or stopped.
class Seen {
  const Seen(this.id, this.name, this.status);
  final String id, name, status;

  /// The agents of the server's 'agents' event.
  static List<Seen> list(dynamic agents) => [
        if (agents is List)
          for (final a in agents)
            if (a is Map) Seen('${a['id'] ?? ''}', '${a['name'] ?? ''}', _status(a['status'])),
      ];

  static String _status(dynamic s) {
    if (s is! Map) return 'stopped';
    return switch (s['state']) {
      'running' => switch (s['activity']) { 'working' => 'working', 'waiting' => 'your turn', _ => 'running' },
      'exited' => 'exited',
      _ => 'stopped',
    };
  }
}

class Bubble {
  const Bubble(this.text, this.agent);
  final String text, agent;
}

class _Track {
  _Track(this.status, this.since);
  String status;
  double since;
  bool pending = false;
}

String shortName(String s, int max) => s.runes.length <= max ? s : '${String.fromCharCodes(s.runes.take(max - 1)).trimRight()}…';

class Brain {
  static const worked = 5.0, settled = 2.0, bubbleTime = 7.0, sleepAfter = 180.0;

  final Map<String, _Track> _tracks = {};
  final List<Bubble> _queue = [];
  (Mood, double)? _flash;
  (Bubble, double)? _bubble;
  bool _working = false, _waiting = false;
  double _calmSince = 0;

  void look(double now, List<Seen> agents) {
    _tracks.removeWhere((id, _) => !agents.any((a) => a.id == id));
    for (final a in agents) {
      final t = _tracks[a.id];
      if (t == null) {
        _tracks[a.id] = _Track(a.status, now);
        continue;
      }
      if (t.status != a.status) {
        final long = t.status == 'working' && now - t.since >= worked;
        final live = const ['working', 'your turn', 'running'].contains(t.status);
        t.pending = a.status == 'your turn' && (long || t.pending);
        if (a.status == 'exited' && live) {
          _flash = (Mood.error, now + 6);
          _queue.add(Bubble('${shortName(a.name, 22)} exited', a.id));
        }
        t.status = a.status;
        t.since = now;
      }
      if (t.pending && now - t.since >= settled) {
        t.pending = false;
        _flash = (Mood.done, now + 4);
        _queue.add(Bubble('${shortName(a.name, 22)}: your turn', a.id));
      }
    }
    _working = agents.any((a) => a.status == 'working');
    _waiting = agents.any((a) => a.status == 'your turn');
    if (_working || _flash != null) _calmSince = now;
  }

  void touch(double now) => _calmSince = now;

  void love(double now) {
    _calmSince = now;
    _flash = (Mood.love, now + 2.5);
  }

  Mood mood(double now) {
    final f = _flash;
    if (f != null) {
      if (now < f.$2) return f.$1;
      _flash = null;
    }
    if (_working) return Mood.working;
    if (now - _calmSince > sleepAfter) return Mood.sleep;
    return _waiting ? Mood.waiting : Mood.idle;
  }

  Bubble? bubble(double now) {
    if (_bubble != null && now >= _bubble!.$2) _bubble = null;
    if (_bubble == null && _queue.isNotEmpty) _bubble = (_queue.removeAt(0), now + bubbleTime);
    return _bubble?.$1;
  }

  void dismiss() => _bubble = null;

  /// The agent a tap opens: the bubble's, else one that waits, else one that works.
  String? target(List<Seen> agents) {
    if (_bubble != null) return _bubble!.$1.agent;
    for (final s in const ['your turn', 'working']) {
      for (final a in agents) {
        if (a.status == s) return a.id;
      }
    }
    return null;
  }
}
