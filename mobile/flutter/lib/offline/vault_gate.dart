// The Vault menu while the server cannot be reached: its values come from the phone's encrypted copy
// (lib/offline/vault_offline.dart), so it opens only after the fingerprint, face or the phone's PIN — every time it
// is opened (each time the menu is shown again, and after the app was in the background). Online, the menu is shown
// as it is (the server's own checks apply); back online it loads again from the server.
import 'dart:async';

import 'package:flutter/material.dart';

import '../core/app_state.dart';
import '../core/lock.dart';
import '../core/responsive.dart';
import '../core/theme.dart';
import 'common.dart';
import 'offline.dart';
import 'vault_offline.dart';

class VaultOfflineGate extends StatefulWidget {
  const VaultOfflineGate({super.key, required this.child});
  final Widget child;
  @override
  State<VaultOfflineGate> createState() => _VaultOfflineGateState();
}

class _VaultOfflineGateState extends State<VaultOfflineGate> {
  bool _offline = Offline.instance.offline;
  bool _unlocked = false;
  bool _visible = true;
  bool _asking = false;
  String? _error;
  // a new child (it loads again) when the source of its data changes: unlocked offline, back online
  int _gen = 0;

  @override
  void initState() {
    super.initState();
    Offline.instance.addListener(_onOffline);
    AppState.instance.addListener(_onApp);
    if (_offline) WidgetsBinding.instance.addPostFrameCallback((_) => _ask());
  }

  @override
  void dispose() {
    Offline.instance.removeListener(_onOffline);
    AppState.instance.removeListener(_onApp);
    _lock();
    super.dispose();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    // the menu hidden (another one shown) locks it; shown again, it asks again
    final v = TickerMode.valuesOf(context).enabled;
    if (v == _visible) return;
    _visible = v;
    if (!v) {
      _lock();
    } else if (_offline) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _ask());
    }
  }

  void _lock() {
    VaultOffline.instance.unlocked = false;
    _unlocked = false;
  }

  void _onApp() {
    // (the app went to the background: locked when it comes back)
    if (!AppState.instance.foreground && _unlocked && mounted) setState(_lock);
  }

  void _onOffline() {
    final off = Offline.instance.offline;
    if (off == _offline || !mounted) return;
    setState(() {
      _offline = off;
      _lock();
      _error = null;
      _gen++;
    });
    if (off && _visible) WidgetsBinding.instance.addPostFrameCallback((_) => _ask());
  }

  Future<void> _ask() async {
    final v = VaultOffline.instance;
    if (!mounted || !_offline || _unlocked || _asking || !_visible || !VaultOffline.enabled || v.copy == null) return;
    setState(() {
      _asking = true;
      _error = null;
    });
    String? err;
    var ok = await AppLock.available();
    if (!ok) {
      err = 'Set up a screen lock (PIN, pattern, fingerprint or face) on the phone to open the Vault offline.';
    } else {
      ok = await AppLock.authenticate('Open the Vault (offline)', error: (m) => err = m);
    }
    if (!mounted) return;
    setState(() {
      _asking = false;
      if (ok && Offline.instance.offline) {
        _unlocked = true;
        v.unlocked = true;
        _gen++;
      } else {
        _error = ok ? null : (err ?? 'Not unlocked.');
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    if (!_offline || _unlocked) return KeyedSubtree(key: ValueKey(_gen), child: widget.child);
    final nx = Nx.of(context);
    final v = VaultOffline.instance;
    final kept = VaultOffline.enabled && v.copy != null;
    final at = v.copiedAt;
    return Scaffold(
      appBar: AppBar(title: const Text('Vault')),
      body: SafeArea(
        top: false,
        child: Center(
          child: SingleChildScrollView(
            padding: const EdgeInsets.all(24),
            child: MaxWidth(
              max: 380,
              child: Column(mainAxisSize: MainAxisSize.min, children: [
                Icon(kept ? Icons.lock_outline : Icons.cloud_off, size: 52, color: kept ? nx.accent : nx.warn),
                const Gap(14),
                Text(kept ? 'The Vault on this phone' : 'The Vault needs the server', textAlign: TextAlign.center, style: TextStyle(fontFamily: display, fontSize: 20, fontWeight: FontWeight.w600, color: nx.text)),
                const Gap(8),
                Text(
                  kept
                      ? 'The server cannot be reached: this is the copy kept on the phone${at == null ? '' : ' (from ${shortTime(at)})'}. '
                          'Use your fingerprint, face or the phone\'s PIN to open it. Changes made now are sent when the server is back.'
                      : !VaultOffline.enabled
                          ? 'The Vault is not kept on this phone. Turn on "Keep the Vault on this phone" in Settings > This phone: it is copied the next time the server can be reached.'
                          : 'The Vault was not copied to this phone yet: it is, the next time the server can be reached.',
                  textAlign: TextAlign.center,
                  style: TextStyle(color: nx.text2),
                ),
                if (_error != null) ...[const Gap(10), Text(_error!, textAlign: TextAlign.center, style: TextStyle(color: nx.bad))],
                if (kept) ...[
                  const Gap(20),
                  FilledButton.icon(
                    onPressed: _asking ? null : () => unawaited(_ask()),
                    icon: const Icon(Icons.fingerprint),
                    label: const Padding(padding: EdgeInsets.symmetric(vertical: 12), child: Text('Unlock')),
                  ),
                ],
              ]),
            ),
          ),
        ),
      ),
    );
  }
}
