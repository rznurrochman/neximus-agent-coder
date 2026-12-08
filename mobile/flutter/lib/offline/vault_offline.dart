// The Vault on the phone, for when the server cannot be reached: every item with its values (GET /api/offline/vault,
// src/server/api_offline.rs), kept in a file of its own (`vault.bin`) encrypted with a key of its own in Android's
// Keystore. Offline, the Vault menu opens only after the fingerprint / face / PIN, every time it is opened
// (lib/offline/vault_gate.dart sets `unlocked`); its calls are answered from this copy in the server's shapes
// (src/server/api_vault.rs), so the menu works as it is: list, values, copy, add, change, delete (and Undo).
//
// Changes wait in a queue and go to the server in one call when it is back (POST /api/offline/vault/sync): a change
// of an item changed on the server meanwhile keeps both (the server's stays, the phone's is added as
// "<name> (from phone, <time>)"). Settings > This phone > "Keep the Vault on this phone" (on by default): off deletes
// the copy.
import 'dart:async';
import 'dart:math';

import '../core/api.dart';
import '../core/app_state.dart';
import '../core/offline_hooks.dart';
import '../core/prefs.dart';
import 'cache_store.dart';
import 'common.dart';
import 'offline.dart';
import 'secure_box.dart';
import 'sync.dart';

class VaultOffline {
  VaultOffline._();
  static final VaultOffline instance = VaultOffline._();

  final _file = OfflineFile('vault.bin', box: SecureBox('offline.vaultKey'));

  /// the copy: {at, items: [item with values], folders, tags, kinds, linkable}
  Map<String, dynamic>? copy;
  /// the changes waiting for the server: {op, id | ref, base, item, at, name}
  List<Map<String, dynamic>> ops = [];
  /// the user unlocked the Vault on the phone (offline, the menu asks each time it is opened)
  bool unlocked = false;
  /// deleted on the phone, for Undo (this run of the app only)
  final Map<String, Map<String, dynamic>> _deleted = {};
  bool _refreshing = false, _again = false;

  /// Settings > This phone: keep the Vault on this phone (on by default).
  static bool get enabled => Prefs.flag('offline.vault') ?? true;

  int get pending => ops.length;
  DateTime? get copiedAt {
    final ms = copy?['savedAt'];
    return ms is num ? DateTime.fromMillisecondsSinceEpoch(ms.toInt()) : null;
  }

  List<Map<String, dynamic>> get items => mapsOf(copy?['items']);

  Future<void> load() async {
    copy = null;
    ops = [];
    _deleted.clear();
    unlocked = false;
    final v = mapOf(await _file.read());
    if (v.isEmpty) return;
    if (v['copy'] is Map) copy = mapOf(v['copy']);
    ops = mapsOf(v['ops']);
  }

  Future<void> _save() => _file.write({'copy': copy, 'ops': ops});

  Future<void> settle() => _file.settle();

  /// Turns the copy on or off (off: the copy and its waiting changes are deleted).
  Future<void> setEnabled(bool on) async {
    await Prefs.setFlag('offline.vault', on);
    if (on) {
      unawaited(refresh(force: true));
    } else {
      await forget();
    }
  }

  Future<void> forget() async {
    copy = null;
    ops = [];
    _deleted.clear();
    unlocked = false;
    await _file.delete();
  }

  // ---------------------------------------------------------------- online: the copy

  /// Takes a new copy from the server (the queued changes first). [force]: even when the last one is recent.
  Future<void> refresh({bool force = false}) async {
    if (!enabled) return;
    if (_refreshing) {
      _again = true;
      return;
    }
    // (without a reason, at most once an hour: each copy is a line of the Vault's access log)
    final last = copiedAt;
    if (!force && copy != null && last != null && DateTime.now().difference(last).inMinutes < 60) return;
    _refreshing = true;
    try {
      do {
        _again = false;
        final api = AppState.instance.api;
        if (api == null || Offline.instance.offline || ops.isNotEmpty) return;
        final v = await api.get('/api/offline/vault');
        if (v is! Map || !enabled || ops.isNotEmpty) return;
        copy = {...mapOf(v), 'savedAt': DateTime.now().millisecondsSinceEpoch};
        await _save();
      } while (_again);
    } catch (_) {
      // (the next chance tries again)
    } finally {
      _refreshing = false;
    }
  }

  /// A Vault call answered by the server: a change made elsewhere makes a new copy.
  void observe(String method, String path, dynamic result) {
    if (!enabled || !path.startsWith('/api/vault')) return;
    if (method == 'GET' && path == '/api/vault' && result is Map) {
      // the list differs from the copy (an item added, changed or deleted elsewhere): copy again
      String sig(Iterable<Map<String, dynamic>> l) => (l.map((i) => '${i['id']}@${i['updatedAt']}').toList()..sort()).join('|');
      if (copy == null || sig(mapsOf(result['items'])) != sig(items)) unawaited(refresh(force: true));
      return;
    }
    if (method != 'GET' && !path.startsWith('/api/vault/generate') && !path.startsWith('/api/vault/expand') && !path.endsWith('/reveal') && !path.endsWith('/history') && !path.startsWith('/api/vault/requests')) {
      unawaited(refresh(force: true));
    }
  }

  // ---------------------------------------------------------------- offline: the phone answers

  static final _itemRe = RegExp(r'^/api/vault/items/([^/]+)(/[a-z]+)?$');

  /// What the phone answers for a Vault call while offline (null: not one it answers).
  Future<LocalAnswer?> answer(String method, String path, Map<String, dynamic>? query, Object? body) async {
    if (!path.startsWith('/api/vault')) return null;
    if (path == '/api/vault/requests' && method == 'GET') return const LocalAnswer(200, []);
    if (path == '/api/vault/generate' && method == 'POST') return LocalAnswer(200, {'password': generate(mapOf(body))});
    if (!enabled) throw ApiError('Offline: the Vault is not kept on this phone (Settings > This phone).', status: 0);
    if (copy == null) throw ApiError('Offline: the Vault was not copied to this phone yet (it is, the next time the server can be reached).', status: 0);
    if (!unlocked) throw ApiError('Offline: unlock the Vault first.', status: 0);
    final b = mapOf(body);
    if (method == 'GET' && path == '/api/vault') return LocalAnswer(200, listJson());
    if (method == 'GET' && path == '/api/vault/kinds') return LocalAnswer(200, copy!['kinds'] ?? []);
    if (method == 'GET' && path == '/api/vault/login-choices') {
      return LocalAnswer(200, [for (final i in items) if (i['kind'] == 'login' || i['kind'] == 'ssh' || i['kind'] == 'bank') summaryOf(i)]);
    }
    if (method == 'POST' && path == '/api/vault/items') return _save1(null, b);
    if (method == 'POST' && path == '/api/vault/bulk') {
      final ids = (b['ids'] is List ? b['ids'] as List : const []).map((e) => '$e').toList();
      if (b['action'] != 'delete' || ids.isEmpty) return const LocalAnswer(400, {'error': 'Unknown action.'});
      return LocalAnswer(200, {
        'results': [
          for (final id in ids) _remove(id) == null ? {'id': id, 'ok': false, 'error': 'This item no longer exists.'} : {'id': id, 'ok': true},
        ],
      });
    }
    final m = _itemRe.firstMatch(path);
    if (m == null) return null;
    final id = Uri.decodeComponent(m.group(1)!);
    final rest = m.group(2) ?? '';
    final item = _find(id);
    switch ((method, rest)) {
      case ('POST', '/reveal'):
        if (item == null) return const LocalAnswer(404, {'error': 'This item no longer exists.'});
        return LocalAnswer(200, {...item, 'linked': item['linkedRecords'] ?? []});
      case ('GET', '/linked'):
        if (item == null) return const LocalAnswer(404, {'error': 'This item no longer exists.'});
        return LocalAnswer(200, item['linkedRecords'] ?? []);
      case ('PUT', ''):
        if (item == null) return const LocalAnswer(404, {'error': 'This item no longer exists (deleted meanwhile?).'});
        return _save1(item, b);
      case ('DELETE', ''):
        if (item == null) return const LocalAnswer(404, {'error': 'This item no longer exists.'});
        final gone = _remove(id);
        return LocalAnswer(200, {'item': summaryOf(gone!), 'undo': id});
      case ('POST', '/restore'):
        final back = _deleted.remove(id);
        if (back == null) return const LocalAnswer(404, {'error': 'Nothing to restore.'});
        _restore(back);
        return LocalAnswer(200, summaryOf(back));
      case ('POST', '/history'):
        throw ApiError('Offline: the old values open when the server is back.', status: 0);
    }
    return null;
  }

  Map<String, dynamic>? _find(String id) {
    for (final i in items) {
      if (i['id'] == id) return i;
    }
    return null;
  }

  List<Map<String, dynamic>> get _kinds => mapsOf(copy?['kinds']);

  Map<String, dynamic> _kind(String key) => _kinds.firstWhere((k) => k['key'] == key, orElse: () => _kinds.isNotEmpty ? _kinds.first : {'key': 'login', 'label': 'Login', 'fields': []});

  /// The list's summary of an item (src/vault/mod.rs summary): no secret in it.
  Map<String, dynamic> summaryOf(Map<String, dynamic> item) {
    final k = _kind(strOf(item['kind']));
    final values = mapOf(item['values']);
    final secret = {for (final f in mapsOf(k['fields'])) if (f['secret'] == true) strOf(f['key'])};
    String shown(String key) => secret.contains(key) ? '' : strOf(values[key]);
    final kind = strOf(k['key']);
    return {
      'id': item['id'], 'kind': kind, 'kindLabel': k['label'], 'name': item['name'], 'folder': item['folder'] ?? '',
      'tags': item['tags'] ?? [], 'url': shown('url'), 'username': shown('username'),
      'subtitle': switch (kind) { 'login' || 'ssh' => shown('username'), 'card' => shown('holder'), 'bank' => shown('bank'), _ => '' },
      'hasPassword': strOf(values['password']).isNotEmpty, 'hasNotes': strOf(item['notes']).isNotEmpty,
      'fieldCount': item['fields'] is List ? (item['fields'] as List).length : 0, 'historyCount': item['historyCount'] ?? 0,
      'agentsAllowed': item['agentsAllowed'] ?? [], 'updatedAt': item['updatedAt'], 'createdAt': item['createdAt'],
      'linked': item['linked'] ?? 0,
    };
  }

  /// GET /api/vault from the copy.
  Map<String, dynamic> listJson() {
    final folders = <String>{}, tags = <String>{};
    final list = [...items]..sort((a, b) {
        final f = strOf(a['folder']).toLowerCase().compareTo(strOf(b['folder']).toLowerCase());
        return f != 0 ? f : strOf(a['name']).toLowerCase().compareTo(strOf(b['name']).toLowerCase());
      });
    for (final i in list) {
      if (strOf(i['folder']).isNotEmpty) folders.add(strOf(i['folder']));
      for (final t in (i['tags'] is List ? i['tags'] as List : const [])) {
        tags.add('$t');
      }
    }
    return {
      'items': [for (final i in list) summaryOf(i)],
      'folders': folders.toList()..sort(),
      'tags': tags.toList()..sort(),
      'kinds': copy?['kinds'] ?? [],
      'linkable': copy?['linkable'] ?? [],
    };
  }

  void _put(Map<String, dynamic> item) {
    final l = items;
    final i = l.indexWhere((x) => x['id'] == item['id']);
    if (i < 0) {
      l.add(item);
    } else {
      l[i] = item;
    }
    copy!['items'] = l;
  }

  /// Makes the phone's change of an item wait for the server (one entry per item).
  void _queue(String id, String op, {Map<String, dynamic>? item, String base = '', String name = ''}) {
    final i = ops.indexWhere((o) => o['id'] == id);
    final now = DateTime.now().millisecondsSinceEpoch;
    if (i < 0) {
      ops.add({'op': op, 'id': id, 'base': base, 'item': item, 'at': now, 'name': name});
    } else if (op == 'delete' && ops[i]['op'] == 'create') {
      ops.removeAt(i);
    } else {
      ops[i] = {...ops[i], 'op': ops[i]['op'] == 'create' ? 'create' : op, 'item': item ?? ops[i]['item'], 'at': now, 'name': name};
    }
    unawaited(_save());
    OfflineSync.instance.changed();
  }

  /// A save of the form (new: [old] null), checked as src/vault/mod.rs save checks it.
  LocalAnswer _save1(Map<String, dynamic>? old, Map<String, dynamic> b) {
    final name = strOf(b['name']).trim();
    if (name.isEmpty) return const LocalAnswer(400, {'error': 'Give the item a name.'});
    if (name.contains('{') || name.contains('}')) return const LocalAnswer(400, {'error': 'A name cannot hold { or }: it is used in {{vault:name}} references.'});
    final id = old == null ? localId() : strOf(old['id']);
    if (items.any((x) => strOf(x['name']).toLowerCase() == name.toLowerCase() && x['id'] != id)) {
      return LocalAnswer(400, {'error': 'Another item is named "$name" already: names are how references find an item.'});
    }
    final k = _kind(strOf(b['kind']));
    final inValues = mapOf(b['values']);
    final values = <String, dynamic>{
      for (final f in mapsOf(k['fields'])) strOf(f['key']): f['secret'] == true ? strOf(inValues[f['key']]) : strOf(inValues[f['key']]).trim(),
    };
    final fields = [
      for (final f in mapsOf(b['fields']))
        if (strOf(f['name']).trim().isNotEmpty || strOf(f['value']).isNotEmpty) {'name': strOf(f['name']).trim(), 'value': strOf(f['value']), 'secret': f['secret'] == true},
    ];
    if (fields.any((f) => strOf(f['name']).isEmpty)) return const LocalAnswer(400, {'error': 'Every field of your own needs a name.'});
    final tags = ((b['tags'] is List ? b['tags'] as List : const []).map((t) => '$t'.trim()).where((t) => t.isNotEmpty).toSet().toList())..sort();
    final now = nowIso();
    final item = <String, dynamic>{
      ...?old,
      'id': id, 'kind': k['key'], 'name': name, 'folder': strOf(b['folder']).trim(), 'tags': tags, 'values': values,
      'notes': strOf(b['notes']), 'fields': fields, 'updatedAt': now, 'createdAt': old?['createdAt'] ?? now,
      if (old == null) ...{'linked': 0, 'linkedRecords': [], 'agentsAllowed': [], 'historyCount': 0},
    };
    // (the summary's fields of the item follow its values: url, username, subtitle...)
    final saved = summaryOf(item);
    item.addAll(saved);
    _put(item);
    // what the server's save takes (the form's fields)
    final form = {'kind': item['kind'], 'name': name, 'folder': item['folder'], 'tags': tags, 'values': values, 'notes': item['notes'], 'fields': fields};
    if (old == null) {
      _queue(id, 'create', item: form, name: name);
    } else {
      final prior = ops.where((o) => o['id'] == id).firstOrNull;
      _queue(id, isLocalId(id) ? 'create' : 'update', item: form, base: prior == null ? strOf(old['updatedAt']) : strOf(prior['base']), name: name);
    }
    return LocalAnswer(200, saved);
  }

  /// Deletes an item on the phone: the item as it was (for Undo).
  Map<String, dynamic>? _remove(String id) {
    final item = _find(id);
    if (item == null) return null;
    copy!['items'] = items.where((x) => x['id'] != id).toList();
    final prior = ops.where((o) => o['id'] == id).firstOrNull;
    _deleted[id] = {...item, '_op': prior};
    _queue(id, 'delete', base: prior == null ? strOf(item['updatedAt']) : strOf(prior['base']), name: strOf(item['name']));
    return item;
  }

  void _restore(Map<String, dynamic> back) {
    final prior = back.remove('_op');
    _put(back);
    ops.removeWhere((o) => o['id'] == back['id']);
    if (prior is Map) ops.add(mapOf(prior));
    unawaited(_save());
  }

  // ---------------------------------------------------------------- back online: send the changes

  /// Sends the queued changes in one call; the conflicts as {kind, name, reason, copy?, at}. Keeps them when the
  /// server stops answering.
  Future<List<Map<String, dynamic>>> sync(Api api) async {
    if (ops.isEmpty) return [];
    final sent = [...ops];
    final body = {
      'ops': [
        for (final o in sent)
          {
            'op': o['op'],
            if (o['op'] == 'create') 'ref': o['id'] else 'id': o['id'],
            'base': o['base'],
            if (o['item'] != null) 'item': o['item'],
            'copyName': fromPhoneName(strOf(o['name']), DateTime.fromMillisecondsSinceEpoch((o['at'] as num?)?.toInt() ?? 0)),
          },
      ],
    };
    final r = mapOf(await api.post('/api/offline/vault/sync', body));
    ops.removeWhere((o) => sent.contains(o));
    _deleted.clear();
    await _save();
    final now = DateTime.now().millisecondsSinceEpoch;
    final conflicts = [
      for (final c in mapsOf(r['conflicts'])) {'kind': 'vault', 'name': strOf(c['name']), 'reason': strOf(c['reason']), if (c['copy'] is Map) 'copy': strOf(mapOf(c['copy'])['name']), 'at': now},
    ];
    await refresh(force: true);
    return conflicts;
  }

  // ---------------------------------------------------------------- the generator (src/vault/mod.rs generate)

  static String generate(Map<String, dynamic> o) {
    final r = Random.secure();
    bool flag(String k, bool d) => o[k] is bool ? o[k] as bool : d;
    final length = ((o['length'] as num?)?.toInt() ?? 20).clamp(4, 128);
    final words = ((o['words'] as num?)?.toInt() ?? 0).clamp(0, 12);
    final sep = strOf(o['separator'] ?? '-');
    if (words > 0) {
      final list = _words.split(' ');
      final out = [for (var i = 0; i < max(words, 3); i++) list[r.nextInt(list.length)]];
      if (flag('digits', true)) {
        final i = r.nextInt(out.length);
        out[i] = '${out[i]}${r.nextInt(10)}';
      }
      if (flag('upper', true)) {
        final i = r.nextInt(out.length);
        out[i] = out[i][0].toUpperCase() + out[i].substring(1);
      }
      return out.join(sep.length > 3 ? sep.substring(0, 3) : sep);
    }
    final noLook = flag('noLookalikes', false);
    List<String> strip(String s) => s.split('').where((c) => !noLook || !'0Oo1lI|'.contains(c)).toList();
    final sets = <List<String>>[
      if (flag('lower', true)) strip('abcdefghijklmnopqrstuvwxyz'),
      if (flag('upper', true)) strip('ABCDEFGHIJKLMNOPQRSTUVWXYZ'),
      if (flag('digits', true)) strip('0123456789'),
      if (flag('symbols', true)) strip('!@#\$%^&*()-_=+[]{};:,.?/'),
    ];
    if (sets.isEmpty) sets.add(strip('abcdefghijklmnopqrstuvwxyz'));
    final all = sets.expand((s) => s).toList();
    final out = [for (final s in sets) s[r.nextInt(s.length)]];
    while (out.length < length) {
      out.add(all[r.nextInt(all.length)]);
    }
    out.shuffle(r);
    return out.join();
  }

  static const _words = 'able acid aged also area army away baby back ball band bank base bath bear beat bell belt best bird blow blue boat body bone book boot born boss both bowl bulk burn bush busy cake calm came camp card care cart case cash cast cell chat chip city clay club coal coat code cold come cook cool cope copy core corn cost crew crop dark data date dawn deal dear deep deer desk dial dice diet dish dock door dose down draw drop drum dual duck dust duty each earn east easy edge else even ever exit face fact fair fall farm fast fear feed feel file fill film find fine fire firm fish flag flat flow folk food foot fork form fort four free frog fuel full fund gain game gate gear gift girl give glad goal gold golf good gray grow gulf hair half hall hand hang hard harm hawk head heat help herb hero hill hint hold hole home hook hope horn host hour huge hunt idea inch iron item jazz join joke jump jury keen keep kind king kite knee knot lake lamp land lane last late lawn lead leaf lean left lens lift like lime line link lion list live load loan lock long loop lord loud love luck lung made mail main make mall many mark mask mass mate meal meat menu mild milk mill mind mine mint miss mode mood moon more moss most move much nail name navy near neat neck need nest news next nice node noon nose note oath open oven pace pack page pair palm park part pass path peak pear pick pile pine pink pipe plan play plot plug poem pole pond pool port post pour pull pump pure push race rain rank rare rate read real rice rich ride ring rise risk road rock roof room root rope rose ruby rule safe sail salt sand save seal seat seed self send ship shoe shop shot sign silk sing site size skin slow snow soap sock soft soil song soon sort soup spin spot star stay stem step stop such suit sure swim tail take tale talk tall tank tape task team tent term test text tide tile time tiny tone tool town tree trip true tube tune turn twin type unit user vast verb view vote wage wait walk wall warm wash wave weak wear week well west wide wild wind wine wing wire wise wish wolf wood wool word work yard year yoga zero zone';
}
