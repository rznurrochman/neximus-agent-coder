// The app lock: when the user turned it on (Settings > This phone), the app asks for the fingerprint, the face or
// the phone's PIN / pattern (local_auth, the system's prompt) at the start and after it was in the background for
// longer than the chosen time. The settings live on the Kotlin side (Native.lockPrefs), next to the notification
// settings. `AppLock.confirm` is the same prompt for one action (the Vault's "before Vault values").
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:local_auth/local_auth.dart';

import 'native.dart';
import 'responsive.dart';
import 'theme.dart';

class AppLock extends StatefulWidget {
  const AppLock({super.key, required this.child});
  final Widget child;

  /// The lock settings (loaded by [load], changed by [setPrefs]).
  static final ValueNotifier<LockPrefs> prefs = ValueNotifier(const LockPrefs());
  static final _auth = LocalAuthentication();
  static bool _authenticating = false;
  static _AppLockState? _state;

  /// Reads the settings before the first frame: an enabled lock covers the app from its first frame.
  static Future<void> load() async {
    prefs.value = await Native.lockPrefs();
  }

  static Future<LockPrefs> setPrefs({bool? enabled, int? afterSeconds, bool? vault}) async {
    final p = await Native.setLockPrefs(enabled: enabled, afterSeconds: afterSeconds, vault: vault);
    if (p.known) prefs.value = p;
    return prefs.value;
  }

  /// Whether this phone can ask (a screen lock is set up).
  static Future<bool> available() async {
    try {
      return await _auth.isDeviceSupported();
    } catch (_) {
      return false;
    }
  }

  /// The system's prompt: true when the user confirmed. [error] gets a message when it could not be asked.
  static Future<bool> authenticate(String reason, {void Function(String message)? error}) async {
    if (_authenticating) return false;
    _authenticating = true;
    try {
      return await _auth.authenticate(localizedReason: reason, persistAcrossBackgrounding: true, biometricOnly: false, sensitiveTransaction: false);
    } on LocalAuthException catch (e) {
      final why = failure(e);
      if (why != null) error?.call(why);
      return false;
    } on PlatformException catch (e) {
      error?.call(e.message ?? e.code);
      return false;
    } finally {
      // (the prompt's own pause/resume is not "the app was left")
      _authenticating = false;
      _state?._leftAt = null;
    }
  }

  /// Why the prompt could not be asked, in words; null when the user (or the system) cancelled it, a plain "no"
  /// (local_auth 3 throws these, its system dialogs for the errors are gone).
  static String? failure(LocalAuthException e) => switch (e.code) {
        LocalAuthExceptionCode.userCanceled || LocalAuthExceptionCode.systemCanceled || LocalAuthExceptionCode.timeout => null,
        LocalAuthExceptionCode.authInProgress || LocalAuthExceptionCode.userRequestedFallback => null,
        LocalAuthExceptionCode.noCredentialsSet => 'No screen lock (PIN, pattern or password) is set up on this phone.',
        LocalAuthExceptionCode.noBiometricsEnrolled => 'No fingerprint or face is enrolled on this phone.',
        LocalAuthExceptionCode.noBiometricHardware => 'This phone has no fingerprint or face sensor.',
        LocalAuthExceptionCode.biometricHardwareTemporarilyUnavailable => 'The fingerprint / face sensor is busy: try again.',
        LocalAuthExceptionCode.temporaryLockout => 'Too many attempts: try again in a moment.',
        LocalAuthExceptionCode.biometricLockout => 'Too many attempts: unlock the phone with its PIN first.',
        _ => e.description ?? e.code.name,
      };

  /// Confirms one sensitive action (a Vault value): asks only when "Before Vault values" is on.
  static Future<bool> confirm(String reason) async {
    if (!prefs.value.vault) return true;
    return authenticate(reason);
  }

  /// Locks now (Settings' "Lock now").
  static void lockNow() => _state?._lock();

  @override
  State<AppLock> createState() => _AppLockState();
}

class _AppLockState extends State<AppLock> with WidgetsBindingObserver {
  bool _locked = false;
  DateTime? _leftAt;
  String? _error;

  @override
  void initState() {
    super.initState();
    AppLock._state = this;
    WidgetsBinding.instance.addObserver(this);
    final p = AppLock.prefs.value;
    if (p.enabled && p.available) {
      _locked = true;
      WidgetsBinding.instance.addPostFrameCallback((_) => _unlock());
    }
  }

  @override
  void dispose() {
    if (AppLock._state == this) AppLock._state = null;
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (AppLock._authenticating) return;
    if (state == AppLifecycleState.paused || state == AppLifecycleState.hidden) {
      _leftAt ??= DateTime.now();
    } else if (state == AppLifecycleState.resumed) {
      final left = _leftAt;
      _leftAt = null;
      final p = AppLock.prefs.value;
      if (left == null || _locked || !p.enabled || !p.available) return;
      if (DateTime.now().difference(left).inSeconds >= p.afterSeconds) _lock();
    }
  }

  void _lock() {
    final p = AppLock.prefs.value;
    if (!p.enabled || !p.available || _locked) return;
    setState(() {
      _locked = true;
      _error = null;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) => _unlock());
  }

  Future<void> _unlock() async {
    if (!mounted || !_locked) return;
    String? err;
    final ok = await AppLock.authenticate('Unlock Neximus', error: (m) => err = m);
    if (!mounted) return;
    setState(() {
      if (ok) _locked = false;
      _error = ok ? null : err;
    });
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    // the app stays built underneath (its state and sockets), hidden and not hit-testable while locked; the same
    // tree either way, so unlocking keeps every page as it was
    return Stack(fit: StackFit.expand, children: [
      Offstage(key: const ValueKey('app'), offstage: _locked, child: TickerMode(enabled: !_locked, child: widget.child)),
      if (_locked)
        Positioned.fill(
        child: Material(
          color: nx.bg,
          child: SafeArea(
            child: Center(
              child: SingleChildScrollView(
                padding: const EdgeInsets.all(24),
                child: MaxWidth(
                  max: 360,
                  child: Column(mainAxisSize: MainAxisSize.min, children: [
                    Icon(Icons.lock_outline, size: 56, color: nx.accent),
                    const Gap(14),
                    Text('Neximus is locked', textAlign: TextAlign.center, style: TextStyle(fontFamily: display, fontSize: 22, fontWeight: FontWeight.w600, color: nx.text)),
                    const Gap(8),
                    Text('Use your fingerprint, face or the phone\'s PIN to open it.', textAlign: TextAlign.center, style: TextStyle(color: nx.text2)),
                    if (_error != null) ...[const Gap(10), Text(_error!, textAlign: TextAlign.center, style: TextStyle(color: nx.bad))],
                    const Gap(22),
                    FilledButton.icon(
                      onPressed: _unlock,
                      icon: const Icon(Icons.fingerprint),
                      label: const Padding(padding: EdgeInsets.symmetric(vertical: 12), child: Text('Unlock')),
                    ),
                  ]),
                ),
              ),
            ),
          ),
        ),
      ),
    ]);
  }
}
