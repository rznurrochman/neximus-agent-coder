// What can be done to an account (the buttons of web/js/accounts.js), shared by its card, its long-press sheet and
// its detail page.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'account_terminal.dart';
import 'accounts_model.dart';

class AccountOps {
  AccountOps(this.context, this.store, this.a);
  final BuildContext context;
  final AccountsStore store;
  final Map<String, dynamic> a;

  String get id => str(a['id']);
  String get name => str(a['name']);
  String get cliKey => str(a['cli']);
  String get _path => '/api/accounts/${Uri.encodeComponent(id)}';
  bool get builtin => a['builtin'] == true;
  bool get loggedIn => asMap(a['status'])['loggedIn'] == true;
  bool get loggedOut => asMap(a['status'])['loggedIn'] == false;
  bool get termLive {
    final s = str(asMap(a['terminal'])['state']);
    return s == 'running' || s == 'stopping';
  }

  List<Map<String, dynamic>> get siblings => store.accountsOf(cliKey);
  int get index => siblings.indexWhere((x) => x['id'] == id);

  Future<void> _refresh() async {
    try {
      await store.reload();
    } catch (_) {}
  }

  Future<T?> _do<T>(Future<T> Function() f, {String? done}) async {
    final r = await run(context, f, done: done);
    await _refresh();
    return r;
  }

  void openTerminal() {
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => AccountTerminalPage(store: store, id: id)));
  }

  /// Log in (again): picks the login method when the CLI offers several, then shows the terminal.
  Future<void> login() async {
    final methods = asList(store.cli(cliKey)['loginMethods']);
    var method = '';
    if (methods.length == 1) {
      method = str(asList(methods.first).first);
    } else if (methods.length > 1) {
      final picked = await showModalBottomSheet<String>(
        context: context,
        useSafeArea: true,
        showDragHandle: true,
        builder: (ctx) => SafeArea(
          child: ListView(shrinkWrap: true, children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
              child: Text('Log in to $name with', style: Theme.of(ctx).textTheme.titleMedium, overflow: TextOverflow.ellipsis),
            ),
            for (final m in methods)
              ListTile(
                leading: const Icon(Icons.login),
                title: Text(str(asList(m).length > 1 ? asList(m)[1] : asList(m).first)),
                onTap: () => Navigator.pop(ctx, str(asList(m).first)),
              ),
          ]),
        ),
      );
      if (picked == null) return;
      method = picked;
    }
    if (!context.mounted) return;
    final ok = await run(context, () => store.api.post('$_path/login', {'method': method}));
    if (ok == null) return;
    await _refresh();
    if (context.mounted) openTerminal();
  }

  Future<void> logout() async {
    if (!await confirm(context, 'Log out of $name?', message: 'The CLI\'s logout runs in the login terminal.', ok: 'Log out')) return;
    if (!context.mounted) return;
    final ok = await run(context, () => store.api.post('$_path/logout'));
    if (ok == null) return;
    await _refresh();
    if (context.mounted) openTerminal();
  }

  Future<void> stop() => _do(() => store.api.post('$_path/stop'), done: 'Login stopped');

  Future<void> move(int dir) => _do(() => store.api.post('$_path/move', {'dir': dir}));

  Future<void> setDefault() => _do(() => store.api.post('$_path/default'), done: '$name is now the default of its CLI');

  Future<void> clearLimit() => _do(() => store.api.put(_path, {'clearLimit': true}), done: '$name can be used again');

  Future<void> setRotate(bool on) => _do(() => store.api.put(_path, {'rotate': on}));

  Future<void> rename() async {
    final v = await prompt(context, 'Rename account', initial: name, ok: 'Save');
    if (v == null || v.trim().isEmpty || v.trim() == name || !context.mounted) return;
    await _do(() => store.api.put(_path, {'name': v.trim()}), done: 'Renamed');
  }

  Future<void> fetchUsage() => _do(() => store.api.post('$_path/usage'), done: 'Asking $name\'s CLI for its usage…');

  void copyCommand() => copyText(context, str(a['shell']));

  Future<void> delete() async {
    final running = store.usersOf(id).where((u) => u.running).map((u) => u.name).toList();
    if (a['inUse'] == true || running.isNotEmpty) {
      toast(context, 'In use by ${running.isEmpty ? 'a running agent' : running.join(', ')}: stop it or switch it to another account first', error: true);
      return;
    }
    final later = store.usersOf(id).map((u) => u.name).toList();
    final notes = [
      'Its login and profile folder are deleted; the chats stay in the CLI\'s own folder.',
      if (later.isNotEmpty) '${later.join(', ')} start${later.length == 1 ? 's' : ''} with it: from now on with the CLI\'s default account.',
      if (a['default'] == true) 'It is the default of its CLI: the CLI\'s own login becomes the default again.',
      if (termLive) 'Its login terminal is stopped.',
    ];
    if (!await confirm(context, 'Delete $name?', message: notes.join('\n\n'), ok: 'Delete', danger: true)) return;
    if (!context.mounted) return;
    await _do(() => store.api.delete(_path), done: 'Account deleted');
  }

  Future<void> editReset() async {
    final saved = await showForm<bool>(context, title: 'Quota reset', builder: (ctx) => _ResetForm(store: store, a: a));
    if (saved == true) await _refresh();
  }

  /// Every action, for the long-press sheet and the ⋮ menu.
  List<PageAction> actions({bool withOpen = false, VoidCallback? onOpen}) {
    final i = index;
    final n = siblings.length;
    return [
      if (withOpen && onOpen != null) PageAction(Icons.info_outline, 'Details', onOpen),
      if (termLive) PageAction(Icons.terminal, 'Show terminal', openTerminal),
      if (termLive) PageAction(Icons.stop_circle_outlined, 'Stop login', stop),
      if (!termLive) PageAction(Icons.login, loggedIn ? 'Log in again' : 'Log in', login),
      if (!termLive) PageAction(Icons.logout, 'Log out', loggedOut ? null : logout),
      if (a['canFetchUsage'] == true) PageAction(Icons.query_stats, a['fetching'] == true ? 'Reading usage…' : 'Get usage', a['fetching'] == true ? null : fetchUsage),
      PageAction(Icons.arrow_upward, 'Earlier in the rotation', i > 0 ? () => move(-1) : null),
      PageAction(Icons.arrow_downward, 'Later in the rotation', i >= 0 && i < n - 1 ? () => move(1) : null),
      PageAction(a['rotate'] == true ? Icons.sync_disabled : Icons.sync, a['rotate'] == true ? 'Take out of the rotation' : 'Put in the rotation', () => setRotate(a['rotate'] != true)),
      if (a['default'] != true) PageAction(Icons.star_outline, 'Set as default', setDefault),
      if (a['limited'] == true && a['limitedUntil'] != null) PageAction(Icons.lock_open, 'Clear the limit', clearLimit),
      PageAction(Icons.schedule, 'Reset time', editReset),
      PageAction(Icons.content_copy, 'Copy command', copyCommand),
      PageAction(Icons.edit_outlined, 'Rename', rename),
      if (!builtin) PageAction(Icons.delete_outline, 'Delete', delete, primary: true),
    ];
  }
}

/// The quota reset of an account: every day, week or month at a time (the server's time).
class _ResetForm extends StatefulWidget {
  const _ResetForm({required this.store, required this.a});
  final AccountsStore store;
  final Map<String, dynamic> a;
  @override
  State<_ResetForm> createState() => _ResetFormState();
}

class _ResetFormState extends State<_ResetForm> {
  late String _kind;
  late TimeOfDay _time;
  late int _weekday;
  late final TextEditingController _day;
  bool _busy = false;
  String? _dayError;

  @override
  void initState() {
    super.initState();
    final r = asMap(widget.a['reset']);
    _kind = str(r['kind']);
    if (!['', 'daily', 'weekly', 'monthly'].contains(_kind)) _kind = '';
    _time = TimeOfDay(hour: (r['hour'] as num?)?.toInt() ?? 0, minute: (r['minute'] as num?)?.toInt() ?? 0);
    _weekday = ((r['weekday'] as num?)?.toInt() ?? 0).clamp(0, 6);
    _day = TextEditingController(text: '${(r['day'] as num?)?.toInt() ?? 1}');
  }

  @override
  void dispose() {
    _day.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    final day = int.tryParse(_day.text.trim());
    if (_kind == 'monthly' && (day == null || day < 1 || day > 31)) {
      setState(() => _dayError = 'A number from 1 to 31');
      return;
    }
    setState(() => _busy = true);
    final body = _kind.isEmpty
        ? {'kind': ''}
        : {'kind': _kind, 'time': '${two(_time.hour)}:${two(_time.minute)}', 'weekday': _weekday, 'day': day ?? 1};
    final id = Uri.encodeComponent(str(widget.a['id']));
    final r = await run(context, () => widget.store.api.put('/api/accounts/$id/reset', body),
        done: _kind.isEmpty ? '${widget.a['name']}: no reset schedule' : '${widget.a['name']}: its quota reset is saved');
    if (!mounted) return;
    setState(() => _busy = false);
    if (r != null) Navigator.pop(context, true);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Text('When the quota of ${widget.a['name']} comes back, in the server\'s time. An account at its limit counts as free again at this time, or at the time its CLI named, whichever is earlier.',
          style: TextStyle(color: nx.text2)),
      const Gap(14),
      DropdownButtonFormField<String>(
        initialValue: _kind,
        isExpanded: true,
        decoration: const InputDecoration(labelText: 'Resets'),
        items: const [
          DropdownMenuItem(value: '', child: Text('No schedule')),
          DropdownMenuItem(value: 'daily', child: Text('Every day')),
          DropdownMenuItem(value: 'weekly', child: Text('Every week')),
          DropdownMenuItem(value: 'monthly', child: Text('Every month')),
        ],
        onChanged: (v) => setState(() => _kind = v ?? ''),
      ),
      if (_kind.isNotEmpty) ...[
        const Gap(12),
        InkWell(
          borderRadius: BorderRadius.circular(10),
          onTap: () async {
            final t = await showTimePicker(context: context, initialTime: _time, builder: (ctx, child) => MediaQuery(data: MediaQuery.of(ctx).copyWith(alwaysUse24HourFormat: true), child: child!));
            if (t != null) setState(() => _time = t);
          },
          child: InputDecorator(
            decoration: const InputDecoration(labelText: 'Time', suffixIcon: Icon(Icons.access_time)),
            child: Text('${two(_time.hour)}:${two(_time.minute)}'),
          ),
        ),
      ],
      if (_kind == 'weekly') ...[
        const Gap(12),
        DropdownButtonFormField<int>(
          initialValue: _weekday,
          isExpanded: true,
          decoration: const InputDecoration(labelText: 'Weekday'),
          items: [for (var i = 0; i < 7; i++) DropdownMenuItem(value: i, child: Text(weekdayNames[i]))],
          onChanged: (v) => setState(() => _weekday = v ?? 0),
        ),
      ],
      if (_kind == 'monthly') ...[
        const Gap(12),
        TextField(
          controller: _day,
          keyboardType: TextInputType.number,
          decoration: InputDecoration(labelText: 'Day (1-31; the last day of a shorter month)', errorText: _dayError),
          onChanged: (_) => setState(() => _dayError = null),
        ),
      ],
      const Gap(18),
      OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        FilledButton(onPressed: _busy ? null : _save, child: const Text('Save')),
      ]),
    ]);
  }
}
