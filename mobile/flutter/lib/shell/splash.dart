// The splash of a cold start: the logo and name, a spinner and what is happening ("Connecting to host…"), over the
// app that is already building behind it (its menus load meanwhile). It goes (a fade) once the server answers (the
// live events socket is open), and never holds the app: after 8 s it goes anyway (the menus then show the server's
// state themselves), and "Open anyway" is there once the link looks slow. Android draws the logo on the theme's
// background before Flutter starts (res/drawable/launch_background.xml, values-v31 for Android 12+), so the two
// splashes look like one.
import 'dart:async';

import 'package:flutter/material.dart';

import '../core/app_state.dart';
import '../core/theme.dart';
import '../offline/offline.dart';

class Splash extends StatefulWidget {
  const Splash({super.key, required this.onDone, this.waitForServer = true});
  final VoidCallback onDone;
  /// false: only while the app itself loads (no server to wait for)
  final bool waitForServer;
  @override
  State<Splash> createState() => _SplashState();
}

class _SplashState extends State<Splash> {
  final _timers = <Timer>[];
  bool _slow = false;
  bool _connected = false;
  bool _done = false;
  ValueNotifier<bool>? _conn;

  @override
  void initState() {
    super.initState();
    if (!widget.waitForServer) return;
    _conn = AppState.instance.events.connected..addListener(_check);
    // (the server cannot be reached: the app opens at once, with what the phone kept)
    Offline.instance.addListener(_whenOffline);
    _timers.add(Timer(const Duration(milliseconds: 3500), () {
      if (mounted) setState(() => _slow = true);
    }));
    _timers.add(Timer(const Duration(seconds: 8), _finish));
    _check();
  }

  void _check() {
    if (_conn?.value != true || _connected) return;
    setState(() => _connected = true);
    // (a moment for the first lists to come: Workspace opens with its agents, not empty)
    _timers.add(Timer(const Duration(milliseconds: 250), _finish));
  }

  void _whenOffline() {
    if (Offline.instance.offline) _finish();
  }

  void _finish() {
    if (_done || !mounted) return;
    _done = true;
    widget.onDone();
  }

  @override
  void dispose() {
    for (final t in _timers) {
      t.cancel();
    }
    _conn?.removeListener(_check);
    if (widget.waitForServer) Offline.instance.removeListener(_whenOffline);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final host = AppState.instance.server?.host ?? '';
    final status = !widget.waitForServer
        ? 'Starting…'
        : _connected
            ? 'Loading the workspace…'
            : _slow
                ? 'Still connecting to ${host.isEmpty ? 'the server' : host}…'
                : 'Connecting to ${host.isEmpty ? 'the server' : host}…';
    return Material(
      color: nx.bg,
      child: SafeArea(
        child: LayoutBuilder(builder: (context, c) {
          final logo = (c.biggest.shortestSide * 0.26).clamp(72.0, 120.0);
          return Column(children: [
            const Spacer(flex: 5),
            Image.asset('assets/icon.png', width: logo, height: logo, errorBuilder: (_, _, _) => Icon(Icons.hub, size: logo, color: nx.accent)),
            const SizedBox(height: 18),
            Text('NEXIMUS', style: TextStyle(fontFamily: display, fontSize: 28, fontWeight: FontWeight.w700, letterSpacing: 6, color: nx.text)),
            const SizedBox(height: 4),
            Text('Agent Coder', style: TextStyle(fontSize: 13, letterSpacing: 1.5, color: nx.muted)),
            const Spacer(flex: 4),
            SizedBox(width: 26, height: 26, child: CircularProgressIndicator(strokeWidth: 2.5, color: nx.accent2)),
            const SizedBox(height: 14),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 32),
              child: AnimatedSwitcher(
                duration: const Duration(milliseconds: 200),
                child: Text(status, key: ValueKey(status), textAlign: TextAlign.center, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.text2)),
              ),
            ),
            SizedBox(
              height: 48,
              child: AnimatedOpacity(
                opacity: _slow && !_connected ? 1 : 0,
                duration: const Duration(milliseconds: 300),
                child: TextButton(onPressed: _slow && !_connected ? _finish : null, child: const Text('Open anyway')),
              ),
            ),
            const Spacer(flex: 1),
          ]);
        }),
      ),
    );
  }
}

/// [child] with the splash over it until the server answers, then a fade (once per start of the app).
class SplashOver extends StatefulWidget {
  const SplashOver({super.key, required this.child});
  final Widget child;
  static bool _shown = false;
  @override
  State<SplashOver> createState() => _SplashOverState();
}

class _SplashOverState extends State<SplashOver> {
  // (shown once a process: not again after pairing anew or a theme change)
  bool _show = false;
  bool _fading = false;

  @override
  void initState() {
    super.initState();
    _show = !SplashOver._shown;
    SplashOver._shown = true;
  }

  @override
  Widget build(BuildContext context) {
    if (!_show) return widget.child;
    return Stack(children: [
      widget.child,
      Positioned.fill(
        child: IgnorePointer(
          ignoring: _fading,
          child: AnimatedOpacity(
            opacity: _fading ? 0 : 1,
            duration: const Duration(milliseconds: 280),
            onEnd: () {
              if (_fading && mounted) setState(() => _show = false);
            },
            child: Splash(onDone: () {
              if (mounted) setState(() => _fading = true);
            }),
          ),
        ),
      ),
    ]);
  }
}
