// Settings > This phone: the theme, the notifications (per kind, in the background), the app lock, what is kept for
// offline use (the Vault's copy, the server's answers: lib/offline/), the paired server (scan a new QR, disconnect)
// and the app's version (check for an update: lib/core/update.dart; the server's own: server_update.dart). The notification and lock settings live
// on the Kotlin side (lib/core/native.dart), so the notification service reads them without Flutter.
import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/lock.dart';
import '../../core/native.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/update.dart';
import '../../core/widgets.dart';
import '../../offline/cache_store.dart';
import '../../offline/common.dart';
import '../../offline/offline.dart';
import '../../offline/offline_widgets.dart';
import '../../offline/ssh/ssh_settings.dart';
import '../../offline/sync.dart';
import '../../offline/vault_offline.dart';
import '../../pairing/pair_page.dart';
import '../../pet/pet.dart';
import 'common.dart';
import 'server_update.dart';

class PhoneTab extends StatefulWidget {
  const PhoneTab({super.key});
  @override
  State<PhoneTab> createState() => _PhoneTabState();
}

class _PhoneTabState extends State<PhoneTab> with WidgetsBindingObserver {
  NotifyPrefs _notify = const NotifyPrefs();
  ({String version, int code})? _app;
  bool _lockAvailable = true;
  String? _serverVersion;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _load();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  // (back from Android's notification settings: the permission may have changed)
  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) _load();
  }

  Future<void> _load() async {
    final n = await Native.notifyPrefs();
    final v = await Native.appVersion();
    final avail = await AppLock.available();
    await AppLock.load();
    if (!mounted) return;
    setState(() {
      _notify = n;
      _app = v;
      _lockAvailable = avail && AppLock.prefs.value.available;
    });
    final api = AppState.read(context).api;
    if (api != null && _serverVersion == null) {
      try {
        final meta = await api.get('/api/meta');
        if (mounted && meta is Map) setState(() => _serverVersion = '${meta['version'] ?? ''}');
      } catch (_) {}
    }
  }

  Future<void> _setNotify({bool? enabled, bool? background, Map<String, bool>? kinds}) async {
    final n = await Native.setNotifyPrefs(enabled: enabled, background: background, kinds: kinds);
    if (mounted && n.known) setState(() => _notify = n);
  }

  Future<void> _setLock(bool on) async {
    if (on) {
      if (!_lockAvailable) {
        toast(context, 'Set up a screen lock (PIN, pattern, fingerprint or face) on the phone first.', error: true);
        return;
      }
      // (asked once now, so a lock that cannot be opened is never turned on)
      String? err;
      final ok = await AppLock.authenticate('Turn on the app lock', error: (m) => err = m);
      if (!ok) {
        if (mounted && err != null) toast(context, err!, error: true);
        return;
      }
    }
    await AppLock.setPrefs(enabled: on);
    if (mounted) setState(() {});
  }

  /// Keep the Vault on this phone: off deletes the copy (and its changes not synced yet, after asking).
  Future<void> _setVaultKept(bool on) async {
    final v = VaultOffline.instance;
    if (!on && v.pending > 0) {
      final ok = await confirm(context, 'Delete the Vault\'s copy?',
          message: '${v.pending} change${v.pending == 1 ? '' : 's'} made offline ${v.pending == 1 ? 'has' : 'have'} not reached the server yet: ${v.pending == 1 ? 'it is' : 'they are'} lost.',
          ok: 'Delete', danger: true);
      if (!ok) return;
    }
    await v.setEnabled(on);
    if (!mounted) return;
    setState(() {});
    toast(context, on ? 'The Vault is copied to this phone (encrypted) whenever the server can be reached.' : 'The Vault\'s copy was deleted from this phone.');
  }

  Future<void> _clearKept() async {
    final ok = await confirm(context, 'Clear what is kept for offline?', message: 'The menus\' last data are deleted from the phone (Notes, the Vault\'s copy and the changes waiting stay).', ok: 'Clear');
    if (!ok) return;
    await OfflineCache.instance.clearAnswers();
    if (mounted) setState(() {});
  }

  Widget _offlineSection(Nx nx) {
    final v = VaultOffline.instance;
    final at = v.copiedAt;
    final cache = OfflineCache.instance;
    return ListenableBuilder(
      listenable: Listenable.merge([Offline.instance, OfflineSync.instance]),
      builder: (context, _) => Section(
        title: 'Offline',
        trailing: Offline.instance.offline ? StatusChip('offline', color: nx.warn, icon: Icons.cloud_off) : null,
        children: [
          const Hint('When the server cannot be reached, the app shows what it kept (marked with its time): the agents and their last output, Notes, the Vault and every menu\'s last data, read-only. Notes and the Vault can be changed: the changes are sent when the server is back.'),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Keep the Vault on this phone for offline use'),
            subtitle: Text(!VaultOffline.enabled
                ? 'Off: the Vault opens only with the server.'
                : at == null
                    ? 'Encrypted, opened with your fingerprint, face or PIN each time. Copied the next time the server can be reached.'
                    : 'Encrypted, opened with your fingerprint, face or PIN each time. Copy of ${shortTime(at)} · ${v.items.length} item${v.items.length == 1 ? '' : 's'}${v.pending > 0 ? ' · ${v.pending} change${v.pending == 1 ? '' : 's'} waiting' : ''}.'),
            value: VaultOffline.enabled,
            onChanged: _setVaultKept,
          ),
          KV('Kept for offline', '${humanBytes(cache.totalSize)} · ${cache.count} answer${cache.count == 1 ? '' : 's'}'),
          Buttons([
            OutlinedButton.icon(onPressed: cache.count == 0 ? null : _clearKept, icon: const Icon(Icons.delete_sweep_outlined), label: const Text('Clear')),
            if (OfflineSync.instance.conflicts.isNotEmpty)
              OutlinedButton.icon(
                onPressed: () => showConflicts(context),
                icon: const Icon(Icons.call_split),
                label: Text('Sync conflicts (${OfflineSync.instance.conflicts.length})'),
              ),
          ]),
        ],
      ),
    );
  }

  Future<void> _rescan() async {
    await Navigator.of(context, rootNavigator: true).push(MaterialPageRoute(builder: (_) => const PairPage()));
    if (mounted) setState(() => _serverVersion = null);
    _load();
  }

  Future<void> _disconnect() async {
    final app = AppState.read(context);
    final s = app.server;
    if (s == null) return;
    final ok = await confirm(context, 'Disconnect from ${s.host}?',
        message: 'This phone forgets the server and its key is revoked there: no more notifications. Pair it again with a new QR code.',
        ok: 'Disconnect', danger: true);
    if (!ok || !mounted) return;
    // (revoked on the server first; offline: the phone forgets it anyway)
    if (s.deviceId.isNotEmpty) {
      try {
        await app.api?.delete('/api/devices/${Uri.encodeComponent(s.deviceId)}');
      } catch (_) {}
    }
    await app.unpaired();
  }

  @override
  Widget build(BuildContext context) {
    final app = AppState.of(context);
    final nx = Nx.of(context);
    final s = app.server;
    return RefreshIndicator(
      onRefresh: _load,
      child: SettingsList(children: [
        // ---------- appearance
        Section(title: 'Appearance', children: [
          SegmentedButton<ThemeMode>(
            segments: const [
              ButtonSegment(value: ThemeMode.system, label: Text('System'), icon: Icon(Icons.brightness_auto_outlined)),
              ButtonSegment(value: ThemeMode.light, label: Text('Light'), icon: Icon(Icons.light_mode_outlined)),
              ButtonSegment(value: ThemeMode.dark, label: Text('Dark'), icon: Icon(Icons.dark_mode_outlined)),
            ],
            selected: {app.themeMode},
            showSelectedIcon: false,
            onSelectionChanged: (v) => app.setTheme(v.first),
          ),
          const Gap(8),
          const Hint('Applies right away, on this phone only. System follows the light / dark setting of the phone.'),
        ]),

        // ---------- the pet
        ValueListenableBuilder<PetPrefs>(
          valueListenable: PetPrefs.current,
          builder: (_, pet, _) => Section(title: 'Virtual pet', children: [
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Show the pet'),
              subtitle: const Text('It shows how your agents do. Drag it anywhere; a tap opens the agent it tells about.'),
              value: pet.on,
              onChanged: (v) => PetPrefs.set(on: v),
            ),
            if (pet.on) ...[
              SwitchListTile(contentPadding: EdgeInsets.zero, title: const Text('Walks around'), value: pet.walk, onChanged: (v) => PetPrefs.set(walk: v)),
              SwitchListTile(contentPadding: EdgeInsets.zero, title: const Text('Message bubbles'), value: pet.bubbles, onChanged: (v) => PetPrefs.set(bubbles: v)),
              SegmentedButton<int>(
                segments: [for (final s in PetPrefs.sizes.entries) ButtonSegment(value: s.key, label: Text(s.value))],
                selected: {pet.size},
                showSelectedIcon: false,
                onSelectionChanged: (v) => PetPrefs.set(size: v.first),
              ),
            ],
          ]),
        ),

        // ---------- notifications
        Section(title: 'Notifications', children: [
          if (!_notify.known) const Notice('The notification service is not available in this build of the app.', warn: true),
          if (_notify.known && _notify.enabled && !_notify.permission)
            const Notice('Android does not let Neximus show notifications.', warn: true, icon: Icons.notifications_off_outlined),
          if (_notify.known && _notify.enabled && !_notify.permission)
            Buttons([
              FilledButton.tonal(
                onPressed: () async {
                  final on = await Native.askNotifications();
                  if (!on) await Native.notificationSettings();
                  _load();
                },
                child: const Text('Allow notifications'),
              ),
            ]),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Notifications'),
            subtitle: const Text('From the server, as Android notifications'),
            value: _notify.enabled,
            onChanged: _notify.known ? (v) => _setNotify(enabled: v) : null,
          ),
          if (_notify.enabled) ...[
            Padding(
              padding: const EdgeInsets.only(top: 4, bottom: 2),
              child: Text('SHOW', style: TextStyle(fontSize: 11.5, letterSpacing: 1, color: nx.muted, fontWeight: FontWeight.w600)),
            ),
            for (final k in notifyKinds.entries)
              SwitchListTile(
                dense: true,
                contentPadding: const EdgeInsets.only(left: 8),
                title: Text(k.value),
                value: _notify.kind(k.key),
                onChanged: _notify.known ? (v) => _setNotify(kinds: {k.key: v}) : null,
              ),
          ],
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Keep connected in the background'),
            subtitle: const Text('Notifications also while the app is closed (a permanent "Connected" notification). Off: only while the app is open.'),
            value: _notify.background,
            onChanged: _notify.known && _notify.enabled ? (v) => _setNotify(background: v) : null,
          ),
          Buttons([
            TextButton.icon(onPressed: Native.notificationSettings, icon: const Icon(Icons.tune), label: const Text('Android notification settings')),
          ]),
        ]),

        // ---------- app lock
        ValueListenableBuilder<LockPrefs>(
          valueListenable: AppLock.prefs,
          builder: (context, lock, _) => Section(title: 'App lock', children: [
            if (!_lockAvailable) const Notice('This phone has no screen lock: set up a PIN, pattern, fingerprint or face in Android\'s settings to use the app lock.', warn: true),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('App lock'),
              subtitle: const Text('Fingerprint, face or the phone\'s PIN to open the app'),
              value: lock.enabled,
              onChanged: lock.known ? _setLock : null,
            ),
            ListTile(
              contentPadding: EdgeInsets.zero,
              enabled: lock.enabled,
              title: const Text('Lock after'),
              subtitle: const Text('Time in the background before it asks again'),
              trailing: DropdownButton<int>(
                value: LockPrefs.afterChoices.containsKey(lock.afterSeconds) ? lock.afterSeconds : 60,
                onChanged: lock.enabled ? (v) => v == null ? null : AppLock.setPrefs(afterSeconds: v) : null,
                items: [for (final e in LockPrefs.afterChoices.entries) DropdownMenuItem(value: e.key, child: Text(e.value))],
              ),
            ),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Before Vault values'),
              subtitle: const Text('Fingerprint before a Vault value is shown or copied'),
              value: lock.vault,
              onChanged: lock.known
                  ? (v) async {
                      if (v && !_lockAvailable) {
                        toast(context, 'Set up a screen lock on the phone first.', error: true);
                        return;
                      }
                      await AppLock.setPrefs(vault: v);
                    }
                  : null,
            ),
            if (lock.enabled) Buttons([OutlinedButton.icon(onPressed: AppLock.lockNow, icon: const Icon(Icons.lock_outline), label: const Text('Lock now'))]),
          ]),
        ),

        // ---------- offline
        _offlineSection(nx),
        const OfflineSshSettings(),

        // ---------- the server
        Section(
          title: 'Server',
          trailing: ValueListenableBuilder<bool>(
            valueListenable: app.events.connected,
            builder: (_, on, _) => StatusChip(on ? 'connected' : 'connecting', color: on ? nx.good : nx.warn),
          ),
          children: [
            if (s != null) ...[
              KV('Address', s.url, mono: true, copy: true),
              KV('Server version', _serverVersion ?? (s.version.isEmpty ? '…' : s.version)),
              if (s.name.isNotEmpty) KV('This phone', s.name),
              const ServerUpdatePanel(),
            ],
            Buttons([
              OutlinedButton.icon(onPressed: _rescan, icon: const Icon(Icons.qr_code_scanner), label: const Text('Scan a new QR code')),
              FilledButton.icon(
                style: FilledButton.styleFrom(backgroundColor: nx.bad, foregroundColor: Theme.of(context).colorScheme.onError),
                onPressed: s == null ? null : _disconnect,
                icon: const Icon(Icons.link_off),
                label: const Text('Disconnect'),
              ),
            ]),
            const Gap(6),
            const Hint('A new QR code: the server or PC has a new address (another Cloudflare Tunnel, another Wi-Fi). The phone stays paired, with the same name.'),
          ],
        ),

        // ---------- the app
        Section(title: 'The app', children: [
          KV('Neximus for Android', _app == null ? '…' : '${_app!.version} (${_app!.code})'),
          const AppUpdatePanel(),
          const Gap(6),
          const Hint('Releases come from GitHub (rznurrochman/neximus-agent-coder); the APK is checked against the release\'s SHA256SUMS before Android installs it. Without GitHub, the paired server\'s copy is offered.'),
        ]),
      ]),
    );
  }
}
