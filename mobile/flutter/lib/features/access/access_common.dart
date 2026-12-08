// Shared pieces of the Remote Access menu: the page's data (GET /api/access/state), JSON helpers, downloads
// (GET or POST, with the file name of Content-Disposition) saved to the phone or shared, small widgets.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:share_plus/share_plus.dart';

import '../../core/app_state.dart';
import '../../core/phone_files.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../ssh/remote_call.dart';

// ---------------------------------------------------------------- JSON

Map<String, dynamic> asMap(Object? v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
List<Map<String, dynamic>> asMaps(Object? v) => v is List ? [for (final x in v) asMap(x)] : <Map<String, dynamic>>[];
List<String> asStrings(Object? v) => v is List ? [for (final x in v) '$x'] : <String>[];
String str(Map<String, dynamic>? m, String k) => m?[k] == null ? '' : '${m![k]}';
bool flagOf(Map<String, dynamic>? m, String k) => m?[k] == true;

/// `[[id, name], ...]` (Cloudflare accounts / zones) as pairs.
List<(String, String)> pairs(Object? v) => [
      if (v is List)
        for (final x in v)
          if (x is List && x.length >= 2) ('${x[0]}', '${x[1]}')
    ];

// ---------------------------------------------------------------- the page's data

/// The whole state of the page (`GET /api/access/state`): tools, pcs, cf, vpns, conns, servers, vncQualities.
class AccessModel extends ChangeNotifier {
  Map<String, dynamic>? data;
  Object? error;
  bool loading = false;

  Map<String, dynamic> get cf => asMap(data?['cf']);
  List<Map<String, dynamic>> get pcs => asMaps(data?['pcs']);
  List<Map<String, dynamic>> get vpns => asMaps(data?['vpns']);
  List<Map<String, dynamic>> get conns => asMaps(data?['conns']);
  List<Map<String, dynamic>> get servers => asMaps(data?['servers']);
  Map<String, dynamic>? get tools => data?['tools'] is Map ? asMap(data!['tools']) : null;

  Future<void> load({bool refresh = false}) async {
    final api = AppState.instance.api;
    if (api == null) return;
    loading = true;
    notifyListeners();
    try {
      data = asMap(await api.get('/api/access/state', query: refresh ? {'refresh': 1} : null));
      error = null;
    } catch (e) {
      error = e;
    }
    loading = false;
    notifyListeners();
  }

  /// A call that answers the new state (cf token, pick, refresh).
  void setState(Object? v) {
    if (v is Map) {
      data = v.cast<String, dynamic>();
      notifyListeners();
    }
  }
}

// ---------------------------------------------------------------- downloads

class Download {
  Download(this.data, this.name, this.headers);
  final Uint8List data;
  final String name;
  final HttpHeaders headers;
  String get text => utf8.decode(data, allowMalformed: true);
}

final HttpClient _http = HttpClient()..connectionTimeout = const Duration(seconds: 15);

/// A file of the server: GET, or POST with a JSON [body] (a passphrase stays out of the URL).
Future<Download> download(String path, {Object? body, Map<String, dynamic>? query, String fallbackName = 'download'}) async {
  final api = AppState.instance.api;
  if (api == null) throw RemoteError('Not paired with a server');
  try {
    final req = await _http.openUrl(body == null ? 'GET' : 'POST', api.uri(path, query));
    api.headers.forEach(req.headers.set);
    if (body != null) {
      final b = utf8.encode(jsonEncode(body));
      req.headers.contentType = ContentType.json;
      req.contentLength = b.length;
      req.add(b);
    }
    final r = await req.close().timeout(const Duration(minutes: 3));
    final bytes = await r.fold<BytesBuilder>(BytesBuilder(copy: false), (b, d) => b..add(d));
    final data = bytes.toBytes();
    if (r.statusCode >= 400) {
      var msg = 'The server answered ${r.statusCode}';
      try {
        final v = jsonDecode(utf8.decode(data));
        if (v is Map && v['error'] != null) msg = '${v['error']}';
      } catch (_) {}
      throw RemoteError(msg, status: r.statusCode);
    }
    final cd = r.headers.value('content-disposition') ?? '';
    final name = RegExp(r'filename="([^"]+)"').firstMatch(cd)?.group(1) ?? fallbackName;
    return Download(data, name, r.headers);
  } on TimeoutException {
    throw RemoteError('The server did not answer in time');
  } on SocketException catch (e) {
    throw RemoteError('Cannot reach the server (${e.osError?.message ?? e.message})');
  }
}

/// Offers to save [data] on the phone (the system's file picker) or to share it (another app).
Future<void> saveOrShare(BuildContext context, Uint8List data, String name, {String? mime}) async {
  await showActions(context, title: name, actions: [
    PageAction(Icons.save_alt, 'Save to the phone', () async {
      try {
        if (await savePhoneFile(name, data, dialogTitle: 'Save $name') && context.mounted) toast(context, 'Saved $name');
      } catch (e) {
        if (context.mounted) toast(context, 'Could not save: $e', error: true);
      }
    }),
    PageAction(Icons.share_outlined, 'Share / open with…', () async {
      try {
        await SharePlus.instance.share(ShareParams(files: [XFile.fromData(data, name: name, mimeType: mime ?? 'application/octet-stream')], fileNameOverrides: [name]));
      } catch (e) {
        if (context.mounted) toast(context, 'Could not share: $e', error: true);
      }
    }),
  ]);
}

/// Downloads then offers to save / share; errors as a toast. Returns the download.
Future<Download?> downloadAndSave(BuildContext context, String path, {Object? body, String fallbackName = 'download'}) async {
  final d = await runRemote(context, () => download(path, body: body, fallbackName: fallbackName));
  if (d != null && context.mounted) await saveOrShare(context, d.data, d.name);
  return d;
}

// ---------------------------------------------------------------- widgets

/// A row of buttons that wraps on a narrow screen.
class ActionsWrap extends StatelessWidget {
  const ActionsWrap({super.key, required this.children});
  final List<Widget> children;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(top: 8),
        child: Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: children),
      );
}

/// A small muted text (hints under sections).
class Hint extends StatelessWidget {
  const Hint(this.text, {super.key, this.color});
  final String text;
  final Color? color;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(top: 6),
        child: Text(text, style: TextStyle(fontSize: 12.5, color: color ?? Nx.of(context).muted)),
      );
}

/// A one-line command / address in mono, wrapping, copyable on long-press.
class Cmd extends StatelessWidget {
  const Cmd(this.text, {super.key});
  final String text;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.only(top: 6),
      child: InkWell(
        onLongPress: () => copyText(context, text),
        borderRadius: BorderRadius.circular(6),
        child: Container(
          width: double.infinity,
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
          decoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(6), border: Border.all(color: nx.line)),
          child: Text(text, style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text2)),
        ),
      ),
    );
  }
}

/// A card of the menu's lists: a head (title + state), lines, then wrapped actions.
class AccessCard extends StatelessWidget {
  const AccessCard({super.key, required this.title, this.leading, this.state, this.lines = const [], this.actions = const [], this.onLongPress, this.selected = false});
  final String title;
  final Widget? leading;
  final Widget? state;
  final List<Widget> lines;
  final List<Widget> actions;
  final VoidCallback? onLongPress;
  final bool selected;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Card(
      color: selected ? nx.accentSoft : null,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onLongPress: onLongPress,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(14, 12, 14, 12),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
              ?leading,
              Text(title, style: const TextStyle(fontSize: 15.5, fontWeight: FontWeight.w600)),
              ?state,
            ]),
            ...lines,
            if (actions.isNotEmpty) ActionsWrap(children: actions),
          ]),
        ),
      ),
    );
  }
}

/// A list body: padded, max readable width, pull to refresh.
class AccessList extends StatelessWidget {
  const AccessList({super.key, required this.onRefresh, required this.children});
  final Future<void> Function() onRefresh;
  final List<Widget> children;
  @override
  Widget build(BuildContext context) => RefreshIndicator(
        onRefresh: onRefresh,
        child: ListView(
          padding: EdgeInsets.symmetric(vertical: pagePadding(context) / 2),
          children: [for (final c in children) MaxWidth(max: 980, child: c)],
        ),
      );
}

/// A tight button for card actions.
Widget smallBtn(String label, VoidCallback? onPressed, {bool primary = false, bool danger = false, IconData? icon, BuildContext? context}) {
  final style = ButtonStyle(
    visualDensity: VisualDensity.compact,
    minimumSize: const WidgetStatePropertyAll(Size(44, 40)),
    foregroundColor: danger && context != null ? WidgetStatePropertyAll(Nx.of(context).bad) : null,
  );
  final child = Text(label);
  if (primary) {
    return icon == null ? FilledButton.tonal(style: style, onPressed: onPressed, child: child) : FilledButton.tonalIcon(style: style, onPressed: onPressed, icon: Icon(icon, size: 18), label: child);
  }
  return icon == null ? OutlinedButton(style: style, onPressed: onPressed, child: child) : OutlinedButton.icon(style: style, onPressed: onPressed, icon: Icon(icon, size: 18), label: child);
}

/// A text block with a title in a dialog (install commands, manual config), copyable.
Future<void> showTextDialog(BuildContext context, String title, List<Widget> children) {
  return showDialog(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(title),
      scrollable: true,
      content: SizedBox(width: 560, child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: children)),
      actions: [TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close'))],
    ),
  );
}

/// Renames a PC / VPN server / connection (`PUT /api/access/{coll}/{id}/name`).
Future<bool> renameItem(BuildContext context, String coll, String id, String current) async {
  final name = await prompt(context, 'Rename', initial: current, hint: 'Name');
  if (name == null || name.trim().isEmpty || !context.mounted) return false;
  await run(context, () => AppState.instance.api!.put('/api/access/$coll/${Uri.encodeComponent(id)}/name', {'name': name.trim()}));
  return true;
}

/// Simple labelled form fields used by the menu's forms.
class FieldText extends StatelessWidget {
  const FieldText(this.controller, this.label, {super.key, this.hint, this.obscure = false, this.number = false, this.lines = 1, this.mono = false});
  final TextEditingController controller;
  final String label;
  final String? hint;
  final bool obscure, number, mono;
  final int lines;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(bottom: 10),
        child: TextField(
          controller: controller,
          obscureText: obscure,
          minLines: lines > 1 ? 3 : 1,
          maxLines: lines,
          autocorrect: false,
          enableSuggestions: !obscure && !mono,
          keyboardType: number ? TextInputType.number : (lines > 1 ? TextInputType.multiline : TextInputType.text),
          style: mono ? const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5) : null,
          decoration: InputDecoration(labelText: label, hintText: hint, alignLabelWithHint: lines > 1),
        ),
      );
}

class FieldSelect<T> extends StatelessWidget {
  const FieldSelect({super.key, required this.label, required this.value, required this.items, required this.onChanged});
  final String label;
  final T value;
  final List<(T, String)> items;
  final ValueChanged<T> onChanged;
  @override
  Widget build(BuildContext context) {
    final has = items.any((i) => i.$1 == value);
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: DropdownButtonFormField<T>(
        initialValue: has ? value : (items.isEmpty ? null : items.first.$1),
        isExpanded: true,
        decoration: InputDecoration(labelText: label),
        items: [for (final i in items) DropdownMenuItem(value: i.$1, child: Text(i.$2, overflow: TextOverflow.ellipsis))],
        onChanged: (v) {
          if (v != null) onChanged(v);
        },
      ),
    );
  }
}

class FieldCheck extends StatelessWidget {
  const FieldCheck(this.label, this.value, this.onChanged, {super.key});
  final String label;
  final bool value;
  final ValueChanged<bool> onChanged;
  @override
  Widget build(BuildContext context) => CheckboxListTile(
        value: value,
        onChanged: (v) => onChanged(v ?? false),
        title: Text(label),
        dense: true,
        contentPadding: EdgeInsets.zero,
        controlAffinity: ListTileControlAffinity.leading,
      );
}

/// Form buttons: Cancel + the main one.
class FormButtons extends StatelessWidget {
  const FormButtons({super.key, required this.ok, required this.onOk, this.busy = false});
  final String ok;
  final VoidCallback? onOk;
  final bool busy;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(top: 8),
        child: OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
          TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
          FilledButton(onPressed: busy ? null : onOk, child: busy ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : Text(ok)),
        ]),
      );
}

/// A timer that runs [fn] every [every] while [active] says so, the app is in the foreground and [context]'s
/// tickers run; cancel it in dispose.
Timer pollWhile(State state, Duration every, Future<void> Function() fn, bool Function() active) {
  var busy = false;
  return Timer.periodic(every, (_) async {
    if (busy || !state.mounted || !AppState.instance.foreground || !TickerMode.valuesOf(state.context).enabled || !active()) return;
    busy = true;
    try {
      await fn();
    } catch (_) {
    } finally {
      busy = false;
    }
  });
}
