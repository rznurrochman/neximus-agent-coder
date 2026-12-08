// What the Development menus of this folder and its neighbours (SQL, Redis & MongoDB, API, DevToys) share: calls
// that keep the server's error details, NDJSON streams, streamed downloads, saving / sharing / picking
// files, a login from the Vault, the dev jobs poller, a code editor field, small form widgets and formatters.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:path_provider/path_provider.dart';
import 'package:re_editor/re_editor.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/download.dart' as core_dl;
import '../../core/phone_files.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/code_lang.dart';

// ---------------------------------------------------------------- requests that keep the details

/// A failed call with what the server added to its `{error}` (statements to confirm, a host key, a file that exists).
class ReqError implements Exception {
  ReqError(this.message, {this.status = 0, this.data});
  final String message;
  final int status;
  final Map<String, dynamic>? data;
  @override
  String toString() => message;
}

final HttpClient _http = HttpClient()
  ..connectionTimeout = const Duration(seconds: 15)
  ..idleTimeout = const Duration(seconds: 30);

Future<HttpClientResponse> _open(Api api, String method, String path, {Object? body, Map<String, dynamic>? query, Duration timeout = const Duration(seconds: 120)}) async {
  try {
    final q = query == null ? null : {for (final e in query.entries) if (e.value != null && '${e.value}' != '') e.key: e.value};
    final req = await _http.openUrl(method, api.uri(path, q));
    api.headers.forEach(req.headers.set);
    if (body != null) {
      final data = utf8.encode(body is String ? body : jsonEncode(body));
      req.headers.contentType = ContentType.json;
      req.contentLength = data.length;
      req.add(data);
    }
    return await req.close().timeout(timeout);
  } on TimeoutException {
    throw ReqError('The server did not answer in time');
  } on SocketException catch (e) {
    throw ReqError('Cannot reach the server (${e.osError?.message ?? e.message})');
  } on HandshakeException catch (e) {
    throw ReqError('Secure connection failed: ${e.message}');
  } on HttpException catch (e) {
    throw ReqError(e.message);
  }
}

Never _fail(int status, String text) {
  if (status == 401) {
    Api.onUnauthorized?.call();
    throw ReqError('This phone is no longer paired with the server', status: 401);
  }
  Map<String, dynamic>? data;
  try {
    final v = jsonDecode(text);
    if (v is Map) data = v.cast<String, dynamic>();
  } catch (_) {}
  final msg = data?['error']?.toString() ?? data?['message']?.toString() ?? (text.trim().isEmpty ? 'The server answered $status' : text.trim());
  throw ReqError(msg, status: status, data: data);
}

/// A JSON call whose failure keeps the server's details ([ReqError.data]).
Future<dynamic> req(Api api, String method, String path, {Object? body, Map<String, dynamic>? query, Duration timeout = const Duration(seconds: 120)}) async {
  final r = await _open(api, method, path, body: body, query: query, timeout: timeout);
  final text = await r.transform(utf8.decoder).join();
  if (r.statusCode >= 400) _fail(r.statusCode, text);
  if (text.isEmpty) return null;
  try {
    return jsonDecode(text);
  } catch (_) {
    return text;
  }
}

/// A call answered by one JSON object per line, given as they come (a script's statements as they finish).
Stream<Map<String, dynamic>> ndjson(Api api, String method, String path, Object body) async* {
  final r = await _open(api, method, path, body: body, timeout: const Duration(minutes: 30));
  if (r.statusCode >= 400) {
    _fail(r.statusCode, await r.transform(utf8.decoder).join());
  }
  await for (final line in r.transform(utf8.decoder).transform(const LineSplitter())) {
    if (line.trim().isEmpty) continue;
    final v = jsonDecode(line);
    if (v is Map) yield v.cast<String, dynamic>();
  }
}

// ---------------------------------------------------------------- files of the phone

/// Saves bytes that are already in memory (a response, a text) as a file: written to the app's cache, then the same
/// choice as a download (save to Downloads, or share).
Future<void> saveOrShare(BuildContext context, String name, List<int> bytes, {String mime = 'application/octet-stream'}) async {
  try {
    final dir = Directory('${(await getTemporaryDirectory()).path}/downloads');
    await dir.create(recursive: true);
    final file = File('${dir.path}/${name.replaceAll(RegExp(r'[/\\\x00]'), '_')}');
    await file.writeAsBytes(bytes, flush: true);
    if (context.mounted) await core_dl.saveOrShare(context, file, mime: mime);
  } catch (e) {
    if (context.mounted) toast(context, 'Could not save: $e', error: true);
  }
}

/// Saves text as a file (UTF-8).
Future<void> saveText(BuildContext context, String name, String text, {String mime = 'text/plain'}) => saveOrShare(context, name, utf8.encode(text), mime: mime);

/// Downloads a file of the server and saves / shares it: streamed to a file of the app's cache with a progress dialog
/// (a dump, a backup or an export can be large), then the user saves it to Downloads or shares it.
Future<void> downloadAndSave(BuildContext context, String path, {Map<String, dynamic>? query, String fallback = 'download', String method = 'GET', Object? body, String? mime}) async {
  final q = query == null ? null : {for (final e in query.entries) if (e.value != null && '${e.value}' != '') e.key: e.value};
  final f = await core_dl.downloadFile(context, path, query: q, method: method, body: body, name: fallback);
  if (f != null && context.mounted) await core_dl.saveOrShare(context, f, mime: mime);
}

class PickedFile {
  PickedFile(this.name, this.bytes);
  final String name;
  final Uint8List bytes;
  String get text => utf8.decode(bytes, allowMalformed: true);
}

/// Picks one file of the phone, read into memory; null when cancelled.
Future<PickedFile?> pickFile(BuildContext context, {int maxBytes = 200 << 20}) async {
  try {
    final f = await pickPhoneFile(withData: true);
    if (f == null) return null;
    final bytes = f.bytes;
    if (bytes == null) return null;
    if (bytes.length > maxBytes) {
      if (context.mounted) toast(context, 'The file is over ${humanBytes(maxBytes)}: too big.', error: true);
      return null;
    }
    return PickedFile(f.name, bytes);
  } catch (e) {
    if (context.mounted) toast(context, 'Could not read the file: $e', error: true);
    return null;
  }
}

// ---------------------------------------------------------------- the dev jobs (/api/dev/jobs)

class JobEnd {
  JobEnd({this.result, this.error, this.stopped = false});
  final dynamic result;
  final String? error;
  final bool stopped;
}

/// Follows a job of the server (a stream of DevToys, an import, a runner, a WebSocket client, a load test): its
/// output piece by piece, its progress, its end. [detach] stops following without stopping the job.
class DevJob {
  DevJob(this.api, this.id, {this.onOut, this.onProgress, this.every = const Duration(milliseconds: 400)}) {
    done = _run();
  }
  final Api api;
  final String id;
  final void Function(String text)? onOut;
  final void Function(dynamic progress)? onProgress;
  final Duration every;
  late final Future<JobEnd> done;
  bool _stopped = false;
  bool _detached = false;
  int _from = 0;
  String _lastProgress = '';

  Future<JobEnd> _run() async {
    while (!_detached) {
      try {
        final r = await api.get('/api/dev/jobs/${Uri.encodeComponent(id)}', query: {'from': _from});
        if (r is Map) {
          final out = r['out'];
          if (out is String && out.isNotEmpty) onOut?.call(out);
          _from = (r['next'] as num?)?.toInt() ?? _from;
          final p = jsonEncode(r['progress']);
          if (p != _lastProgress) {
            _lastProgress = p;
            if (r['progress'] != null) onProgress?.call(r['progress']);
          }
          if (r['done'] == true) return JobEnd(result: r['result'], error: r['error']?.toString(), stopped: r['stopped'] == true || _stopped);
        }
      } catch (e) {
        return JobEnd(error: '$e', stopped: _stopped);
      }
      await Future<void>.delayed(every);
    }
    return JobEnd(stopped: true);
  }

  Future<void> stop() async {
    _stopped = true;
    try {
      await api.post('/api/dev/jobs/${Uri.encodeComponent(id)}/stop');
    } catch (_) {}
  }

  void detach() => _detached = true;
}

// ---------------------------------------------------------------- text

String prettyJson(Object? v) => const JsonEncoder.withIndent('  ').convert(v);

/// The text pretty-printed when it is JSON, else as it is.
String prettyIfJson(String text) {
  final t = text.trimLeft();
  if (!(t.startsWith('{') || t.startsWith('['))) return text;
  try {
    return prettyJson(jsonDecode(text));
  } catch (_) {
    return text;
  }
}

/// "12 ms", "1.20 s", "3 min 4 s".
String fmtMs(num? ms) {
  if (ms == null) return '';
  final m = ms.round();
  if (m < 1000) return '$m ms';
  if (m < 60000) return '${(m / 1000).toStringAsFixed(m < 10000 ? 2 : 1)} s';
  return '${m ~/ 60000} min ${((m % 60000) / 1000).round()} s';
}

/// 1234567 as "1,234,567".
String fmtCount(num? n) {
  if (n == null) return '';
  final s = n.round().abs().toString();
  final b = StringBuffer(n < 0 ? '-' : '');
  for (var i = 0; i < s.length; i++) {
    if (i > 0 && (s.length - i) % 3 == 0) b.write(',');
    b.write(s[i]);
  }
  return b.toString();
}

/// Milliseconds as "2 h 05" or "12 min".
String hm(num? ms) {
  final m = ((ms ?? 0) / 60000).round();
  return m >= 60 ? '${m ~/ 60} h ${(m % 60).toString().padLeft(2, '0')}' : '$m min';
}

String plural(int n, String word) => '$n $word${n == 1 ? '' : 's'}';

/// A time (ms since 1970) as "HH:MM:SS", with the date when it is not today.
String when(num? ms) {
  if (ms == null) return '';
  final d = DateTime.fromMillisecondsSinceEpoch(ms.toInt());
  final now = DateTime.now();
  String p(int n) => n.toString().padLeft(2, '0');
  final today = d.year == now.year && d.month == now.month && d.day == now.day;
  return '${today ? '' : '${d.year}-${p(d.month)}-${p(d.day)} '}${p(d.hour)}:${p(d.minute)}:${p(d.second)}';
}

String str(Object? v) => v == null ? '' : '$v';

/// A JSON map (empty when it is not one).
Map<String, dynamic> asMap(Object? v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};

/// A JSON list (empty when it is not one).
List<dynamic> asList(Object? v) => v is List ? v : const [];

// ---------------------------------------------------------------- debounce

class Debounce {
  Debounce([this.delay = const Duration(milliseconds: 200)]);
  final Duration delay;
  Timer? _t;
  void call(VoidCallback f) {
    _t?.cancel();
    _t = Timer(delay, f);
  }

  void cancel() => _t?.cancel();
}

// ---------------------------------------------------------------- a login from the Vault (web/js/vault-link.js)

/// "From the Vault…" beside the user and password of a connection dialog (SQL, Redis / MongoDB): the record takes its
/// username and password from a Vault item, now and whenever the item changes. The dialog saves the record as before;
/// [commit] then links or unlinks it (POST /api/vault/link), as the web.
class VaultLink {
  VaultLink({required this.collection, required this.user, this.passwords = const []});

  /// the record's collection on the server: 'databases' (SQL), 'nosqlConnections' (Redis / MongoDB)
  final String collection;
  final TextEditingController user;
  final List<TextEditingController> passwords;
  String _original = '', ref = '', name = '';
  String _userBefore = '';

  bool get linked => ref.isNotEmpty;

  /// The record edited (null: a new one): its vaultRef names the item (its name is read from the Vault).
  Future<void> load(Api api, Map<String, dynamic>? record) async {
    _original = ref = '${record?['vaultRef'] ?? ''}';
    name = '';
    _userBefore = user.text;
    if (ref.isEmpty) return;
    try {
      final list = asList(await api.get('/api/vault/login-choices'));
      name = '${list.map(asMap).where((i) => i['id'] == ref).firstOrNull?['name'] ?? ''}';
      if (name.isEmpty) name = '(the item is gone: choose another one or unlink)';
    } catch (_) {}
  }

  Future<void> pick(BuildContext context, VoidCallback redraw) async {
    final item = await pickVaultLogin(context, current: ref);
    if (item == null) return;
    if (ref.isEmpty) _userBefore = user.text;
    ref = '${item['id']}';
    name = '${item['name'] ?? ''}';
    if ('${item['username'] ?? ''}'.isNotEmpty) user.text = '${item['username']}';
    for (final p in passwords) {
      p.clear();
    }
    redraw();
  }

  void unlink(VoidCallback redraw) {
    ref = '';
    if (_userBefore.isNotEmpty) user.text = _userBefore;
    redraw();
  }

  /// After the record is saved: links it to the item chosen, or unlinks it (nothing when it never was linked).
  Future<void> commit(Api api, String? recordId) async {
    if (recordId == null || recordId.isEmpty || (ref == _original && ref.isEmpty)) return;
    // (linked again even when unchanged: the record just saved gets the item's login back)
    await req(api, 'POST', '/api/vault/link', body: {'collection': collection, 'recordId': recordId, 'itemId': ref.isEmpty ? null : ref});
    _original = ref;
  }

  /// The row under the user and password fields.
  Widget row(BuildContext context, VoidCallback redraw) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('Login from the Vault (optional)', style: TextStyle(fontSize: 12.5, color: nx.text2)),
        const SizedBox(height: 4),
        Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
          ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 300),
            child: Text(linked ? '🔒 ${name.isEmpty ? 'a Vault item' : name}' : 'Not linked: the username and password above are used.',
                style: TextStyle(color: linked ? nx.text : nx.muted, fontSize: 13)),
          ),
          OutlinedButton.icon(onPressed: () => pick(context, redraw), icon: const Icon(Icons.key, size: 16), label: Text(linked ? 'Change…' : 'From the Vault…')),
          if (linked) TextButton(onPressed: () => unlink(redraw), child: const Text('Unlink')),
        ]),
        if (linked)
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text('The login comes from the Vault item "${name.isEmpty ? ref : name}": it is copied in when you save and follows the item when it changes. Unlink to type one here.',
                style: TextStyle(color: nx.muted, fontSize: 12)),
          ),
      ]),
    );
  }
}

/// The Vault's items that can give a login (asked each time: the Vault may have changed): the one chosen or null.
Future<Map<String, dynamic>?> pickVaultLogin(BuildContext context, {String current = ''}) {
  final api = apiOf(context);
  final load = api.get('/api/vault/login-choices').then((v) => asList(v).map(asMap).toList());
  var q = '';
  return showModalBottomSheet<Map<String, dynamic>>(
    context: context,
    useSafeArea: true,
    showDragHandle: true,
    isScrollControlled: true,
    builder: (ctx) => ConstrainedBox(
      constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.8),
      child: StatefulBuilder(builder: (ctx, set) {
        final nx = Nx.of(ctx);
        return Padding(
          padding: EdgeInsets.only(bottom: MediaQuery.viewInsetsOf(ctx).bottom),
          child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Padding(padding: const EdgeInsets.fromLTRB(20, 0, 20, 8), child: Text('Login from the Vault', style: Theme.of(ctx).textTheme.titleMedium)),
            Padding(padding: const EdgeInsets.fromLTRB(16, 0, 16, 6), child: SearchField(hint: 'Search the Vault...', onChanged: (v) => set(() => q = v.trim().toLowerCase()))),
            Flexible(
              child: FutureBuilder<List<Map<String, dynamic>>>(
                future: load,
                builder: (ctx, snap) {
                  if (snap.connectionState != ConnectionState.done) return const Padding(padding: EdgeInsets.all(24), child: LoadingView());
                  if (snap.hasError) return Padding(padding: const EdgeInsets.all(16), child: Text('${snap.error}', style: TextStyle(color: nx.bad)));
                  final all = snap.data ?? const [];
                  final rows = all.where((i) => q.isEmpty || '${i['name']} ${i['username']}'.toLowerCase().contains(q)).toList();
                  if (rows.isEmpty) {
                    return Padding(padding: const EdgeInsets.all(16), child: Text(all.isEmpty ? 'The Vault has no item with a username or a password yet.' : 'Nothing matches.', style: TextStyle(color: nx.muted)));
                  }
                  return ListView.builder(
                    shrinkWrap: true,
                    itemCount: rows.length,
                    itemBuilder: (ctx, i) {
                      final it = rows[i];
                      final on = it['id'] == current;
                      return ListTile(
                        leading: Icon(on ? Icons.radio_button_checked : Icons.key_outlined, color: on ? nx.accent : null),
                        title: Text('${it['name'] ?? ''}', overflow: TextOverflow.ellipsis),
                        subtitle: Text('${it['username'] ?? ''}'.isEmpty ? '(no username)' : '${it['username']}', overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.muted, fontSize: 12)),
                        onTap: () => Navigator.pop(ctx, it),
                      );
                    },
                  );
                },
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 6, 16, 12),
              child: Text('The username and password of the item are copied into this connection when you save, and again whenever the item changes. Manage the items in the Vault menu.',
                  style: TextStyle(color: nx.muted, fontSize: 12)),
            ),
          ]),
        );
      }),
    ),
  );
}

// ---------------------------------------------------------------- widgets

/// A code editor (re_editor): monospace, line numbers, the phone's copy / paste toolbar. Give it a bounded height.
class CodeArea extends StatefulWidget {
  const CodeArea({super.key, required this.controller, this.readOnly = false, this.hint, this.onChanged, this.wrap = false, this.numbers = true, this.fontSize = 13, this.autofocus = false, this.language});
  final CodeLineEditingController controller;
  /// the syntax colours (the Code menu's highlighter, light and dark): 'sql', 'json', 'javascript'…; null: plain
  final String? language;
  final bool readOnly, wrap, numbers, autofocus;
  final String? hint;
  final ValueChanged<CodeLineEditingValue>? onChanged;
  final double fontSize;

  @override
  State<CodeArea> createState() => _CodeAreaState();
}

class _CodeAreaState extends State<CodeArea> {
  late final MobileSelectionToolbarController _toolbar = MobileSelectionToolbarController(
    builder: ({required context, required anchors, required controller, required onDismiss, required onRefresh}) {
      void act(VoidCallback f) {
        f();
        onDismiss();
      }

      return AdaptiveTextSelectionToolbar.buttonItems(anchors: anchors, buttonItems: [
        if (!widget.readOnly && !controller.selection.isCollapsed) ContextMenuButtonItem(label: 'Cut', onPressed: () => act(controller.cut)),
        if (!controller.selection.isCollapsed) ContextMenuButtonItem(label: 'Copy', onPressed: () => act(() => controller.copy())),
        if (!widget.readOnly) ContextMenuButtonItem(label: 'Paste', onPressed: () => act(controller.paste)),
        ContextMenuButtonItem(label: 'Select all', onPressed: () {
          controller.selectAll();
          onRefresh();
        }),
      ]);
    },
  );

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final lang = widget.language;
    return Container(
      decoration: BoxDecoration(color: nx.field, border: Border.all(color: nx.line), borderRadius: BorderRadius.circular(8)),
      clipBehavior: Clip.antiAlias,
      child: CodeEditor(
        controller: widget.controller,
        readOnly: widget.readOnly,
        wordWrap: widget.wrap,
        autofocus: widget.autofocus,
        hint: widget.hint,
        onChanged: widget.onChanged,
        toolbarController: _toolbar,
        padding: const EdgeInsets.fromLTRB(6, 6, 8, 6),
        style: CodeEditorStyle(
          fontFamily: 'JetBrainsMono',
          fontSize: widget.fontSize,
          fontHeight: 1.35,
          textColor: nx.text,
          hintTextColor: nx.muted,
          backgroundColor: nx.field,
          cursorColor: nx.accent,
          selectionColor: nx.accent.withValues(alpha: 0.28),
          cursorLineColor: nx.accentSoft,
          codeTheme: lang == null ? null : editorStyle(context, 'x.${_extOf[lang] ?? lang}', fontSize: widget.fontSize).codeTheme,
        ),
        indicatorBuilder: !widget.numbers
            ? null
            : (context, editingController, chunkController, notifier) => DefaultCodeLineNumber(
                  controller: editingController,
                  notifier: notifier,
                  textStyle: TextStyle(fontFamily: 'JetBrainsMono', fontSize: widget.fontSize - 2, color: nx.muted),
                  focusedTextStyle: TextStyle(fontFamily: 'JetBrainsMono', fontSize: widget.fontSize - 2, color: nx.text2),
                ),
      ),
    );
  }
}

/// A file extension the Code menu's highlighter knows, per language.
const _extOf = {'sql': 'sql', 'json': 'json', 'javascript': 'js', 'typescript': 'ts', 'yaml': 'yml', 'xml': 'xml', 'bash': 'sh', 'graphql': 'graphql'};

/// The text before the cursor's absolute position in a re_editor controller (the cursor as an offset in `text`).
int cursorOffset(CodeLineEditingController c) {
  final sel = c.selection;
  final lines = c.text.split('\n');
  var at = 0;
  for (var i = 0; i < sel.extentIndex && i < lines.length; i++) {
    at += lines[i].length + 1;
  }
  return at + sel.extentOffset;
}

/// Appends text at the end of an editor (a blank line before when there is text) and puts the cursor there.
void appendTo(CodeLineEditingController c, String text) {
  final cur = c.text;
  final next = cur.trim().isEmpty ? text : '${cur.trimRight()}\n\n$text';
  c.text = next;
  final lines = next.split('\n');
  c.selection = CodeLineSelection.collapsed(index: lines.length - 1, offset: lines.last.length);
}

/// A multi-line monospace text field (inputs of tools, JSON documents...).
class MonoField extends StatelessWidget {
  const MonoField({super.key, required this.controller, this.hint, this.minLines = 3, this.maxLines = 12, this.readOnly = false, this.onChanged, this.label});
  final TextEditingController controller;
  final String? hint, label;
  final int minLines;
  final int? maxLines;
  final bool readOnly;
  final ValueChanged<String>? onChanged;
  @override
  Widget build(BuildContext context) => TextField(
        controller: controller,
        readOnly: readOnly,
        minLines: minLines,
        maxLines: maxLines,
        onChanged: onChanged,
        keyboardType: TextInputType.multiline,
        autocorrect: false,
        enableSuggestions: false,
        style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, height: 1.35),
        decoration: InputDecoration(hintText: hint, labelText: label, alignLabelWithHint: true),
      );
}

/// A one-line text field with a label (forms).
class Field extends StatelessWidget {
  const Field(this.label, this.controller, {super.key, this.hint, this.obscure = false, this.mono = false, this.number = false, this.onChanged, this.onSubmitted, this.enabled = true, this.helper, this.suffix, this.autofocus = false});
  final String label;
  final TextEditingController controller;
  final String? hint, helper;
  final bool obscure, mono, number, enabled, autofocus;
  final ValueChanged<String>? onChanged, onSubmitted;
  final Widget? suffix;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(bottom: 10),
        child: TextField(
          controller: controller,
          obscureText: obscure,
          enabled: enabled,
          autofocus: autofocus,
          autocorrect: false,
          enableSuggestions: !mono && !obscure,
          keyboardType: number ? const TextInputType.numberWithOptions(signed: true, decimal: true) : null,
          onChanged: onChanged,
          onSubmitted: onSubmitted,
          style: mono ? const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13) : null,
          decoration: InputDecoration(labelText: label, hintText: hint, helperText: helper, helperMaxLines: 4, suffixIcon: suffix),
        ),
      );
}

/// A choice among values: a dropdown that fills its width, with a label.
class Pick<T> extends StatelessWidget {
  const Pick({super.key, required this.label, required this.value, required this.items, required this.onChanged, this.dense = false});
  final String label;
  final T value;
  /// (value, text)
  final List<(T, String)> items;
  final ValueChanged<T>? onChanged;
  final bool dense;
  @override
  Widget build(BuildContext context) {
    final has = items.any((i) => i.$1 == value);
    return Padding(
      padding: EdgeInsets.only(bottom: dense ? 0 : 10),
      child: InputDecorator(
        decoration: InputDecoration(labelText: label.isEmpty ? null : label, contentPadding: const EdgeInsets.fromLTRB(12, 4, 4, 4)),
        child: DropdownButtonHideUnderline(
          child: DropdownButton<T>(
            isExpanded: true,
            isDense: true,
            value: has ? value : null,
            items: [for (final i in items) DropdownMenuItem<T>(value: i.$1, child: Text(i.$2, overflow: TextOverflow.ellipsis))],
            onChanged: onChanged == null ? null : (v) => v is T ? onChanged!(v) : null,
          ),
        ),
      ),
    );
  }
}

/// A check box with its text (wraps).
class Check extends StatelessWidget {
  const Check(this.label, this.value, this.onChanged, {super.key, this.subtitle});
  final String label;
  final String? subtitle;
  final bool value;
  final ValueChanged<bool>? onChanged;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return InkWell(
      onTap: onChanged == null ? null : () => onChanged!(!value),
      borderRadius: BorderRadius.circular(6),
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 44),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          Checkbox(value: value, onChanged: onChanged == null ? null : (v) => onChanged!(v ?? false), visualDensity: VisualDensity.compact),
          Flexible(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
              Text(label, style: TextStyle(fontSize: 14, color: onChanged == null ? nx.muted : nx.text)),
              if (subtitle != null) Text(subtitle!, style: TextStyle(fontSize: 12, color: nx.muted)),
            ]),
          ),
          const SizedBox(width: 8),
        ]),
      ),
    );
  }
}

/// A line of small text: a hint or an error.
class Note extends StatelessWidget {
  const Note(this.text, {super.key, this.error = false, this.good = false, this.warn = false});
  final String text;
  final bool error, good, warn;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: SelectableText(text, style: TextStyle(fontSize: 12.5, color: error ? nx.bad : good ? nx.good : warn ? nx.warn : nx.muted)),
    );
  }
}

/// A row of buttons that wraps on a narrow screen.
class Buttons extends StatelessWidget {
  const Buttons(this.children, {super.key, this.end = false});
  final List<Widget> children;
  final bool end;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.symmetric(vertical: 4),
        child: Wrap(spacing: 8, runSpacing: 6, alignment: end ? WrapAlignment.end : WrapAlignment.start, crossAxisAlignment: WrapCrossAlignment.center, children: children),
      );
}

/// A small heading inside a page.
class Heading extends StatelessWidget {
  const Heading(this.text, {super.key, this.trailing});
  final String text;
  final Widget? trailing;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.fromLTRB(0, 14, 0, 6),
        child: Row(children: [
          Expanded(child: Text(text, style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600))),
          ?trailing,
        ]),
      );
}

/// A table of text that scrolls sideways inside its box (lists of a few hundred rows).
class TextTable extends StatelessWidget {
  const TextTable({super.key, required this.columns, required this.rows, this.onTap, this.maxCell = 260, this.mono = true, this.trailing});
  final List<String> columns;
  final List<List<String>> rows;
  final void Function(int row)? onTap;
  final double maxCell;
  final bool mono;
  /// a widget at the end of each row (actions)
  final Widget Function(int row)? trailing;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final style = TextStyle(fontFamily: mono ? 'JetBrainsMono' : null, fontSize: 12, color: nx.text);
    return Container(
      decoration: BoxDecoration(border: Border.all(color: nx.line), borderRadius: BorderRadius.circular(8)),
      clipBehavior: Clip.antiAlias,
      child: SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: DataTable(
          headingRowHeight: 34,
          dataRowMinHeight: 32,
          dataRowMaxHeight: 52,
          columnSpacing: 18,
          horizontalMargin: 10,
          headingTextStyle: TextStyle(fontWeight: FontWeight.w600, fontSize: 12, color: nx.text2),
          showCheckboxColumn: false,
          columns: [for (final c in columns) DataColumn(label: Text(c)), if (trailing != null) const DataColumn(label: Text(''))],
          rows: [
            for (var i = 0; i < rows.length; i++)
              DataRow(
                onSelectChanged: onTap == null ? null : (_) => onTap!(i),
                cells: [
                  for (var c = 0; c < columns.length; c++)
                    DataCell(ConstrainedBox(
                      constraints: BoxConstraints(maxWidth: maxCell),
                      child: Text(c < rows[i].length ? rows[i][c] : '', style: style, maxLines: 2, overflow: TextOverflow.ellipsis),
                    )),
                  if (trailing != null) DataCell(trailing!(i)),
                ],
              ),
          ],
        ),
      ),
    );
  }
}

/// A full-screen page (pushed) for a detail on a phone, a dialog-sized sheet otherwise.
Future<T?> pushPage<T>(BuildContext context, String title, Widget Function(BuildContext) body, {List<Widget>? actions}) {
  return Navigator.of(context).push<T>(MaterialPageRoute(
    builder: (ctx) => Scaffold(
      appBar: AppBar(title: Text(title, overflow: TextOverflow.ellipsis), actions: actions),
      body: SafeArea(top: false, child: body(ctx)),
    ),
  ));
}

/// Shows text in a dialog / sheet with Copy (a log, a script, statements).
Future<void> showTextSheet(BuildContext context, String title, String text, {String? intro, List<PageAction> extra = const []}) {
  return showForm(context, title: title, builder: (ctx) {
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      if (intro != null) Note(intro),
      MonoBlock(text.isEmpty ? '(empty)' : text, maxHeight: MediaQuery.sizeOf(ctx).height * 0.55),
      const Gap(10),
      Buttons([
        FilledButton.tonalIcon(onPressed: () => copyText(ctx, text), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy')),
        for (final a in extra) OutlinedButton.icon(onPressed: a.onPressed, icon: Icon(a.icon, size: 18), label: Text(a.label)),
        TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close')),
      ], end: true),
    ]);
  });
}

/// A form in a sheet / dialog that runs [submit] on its main button: an error stays shown in the form, a result
/// closes it (null keeps it open). Fields are built by [fields] with a setState of the form.
Future<T?> formSheet<T>(
  BuildContext context, {
  required String title,
  required List<Widget> Function(BuildContext ctx, StateSetter set) fields,
  required Future<T?> Function(BuildContext ctx) submit,
  String ok = 'OK',
  bool danger = false,
  List<(String, Future<String?> Function(BuildContext ctx))> extra = const [],
}) {
  String? error;
  String? info;
  var busy = false;
  return showForm<T>(context, title: title, builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      Future<void> go() async {
        set(() {
          busy = true;
          error = null;
        });
        try {
          final r = await submit(ctx);
          if (r != null && ctx.mounted) {
            Navigator.pop(ctx, r);
            return;
          }
        } catch (e) {
          error = '$e';
        }
        if (ctx.mounted) set(() => busy = false);
      }

      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
        ...fields(ctx, set),
        if (info != null) Note(info!),
        if (error != null) Note(error!, error: true),
        const Gap(6),
        Buttons([
          for (final x in extra)
            OutlinedButton(
              onPressed: busy
                  ? null
                  : () async {
                      set(() {
                        busy = true;
                        error = null;
                        info = null;
                      });
                      try {
                        info = await x.$2(ctx);
                      } catch (e) {
                        error = '$e';
                      }
                      if (ctx.mounted) set(() => busy = false);
                    },
              child: Text(x.$1),
            ),
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          FilledButton(
            style: danger ? FilledButton.styleFrom(backgroundColor: Nx.of(ctx).bad) : null,
            onPressed: busy ? null : go,
            child: busy ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : Text(ok),
          ),
        ], end: true),
      ]);
    });
  });
}

/// A segmented choice that scrolls sideways when it does not fit (modes, sub tabs).
class Segments<T> extends StatelessWidget {
  const Segments({super.key, required this.value, required this.items, required this.onChanged});
  final T value;
  final List<(T, String)> items;
  final ValueChanged<T> onChanged;
  @override
  Widget build(BuildContext context) => SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: Row(children: [
          for (final i in items)
            Padding(
              padding: const EdgeInsets.only(right: 6),
              child: ChoiceChip(label: Text(i.$2), selected: i.$1 == value, onSelected: (_) => onChanged(i.$1), visualDensity: VisualDensity.compact),
            ),
        ]),
      );
}

/// A labelled number / text tile (monitors, summaries).
class Tile extends StatelessWidget {
  const Tile(this.label, this.value, {super.key, this.sub, this.color, this.child});
  final String label, value;
  final String? sub;
  final Color? color;
  final Widget? child;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Container(
      constraints: const BoxConstraints(minWidth: 130),
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(10), border: Border.all(color: nx.line)),
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
        Text(label, style: TextStyle(fontSize: 12, color: nx.muted), overflow: TextOverflow.ellipsis),
        const Gap(2),
        Text(value, style: TextStyle(fontSize: 17, fontWeight: FontWeight.w600, color: color ?? nx.text), overflow: TextOverflow.ellipsis),
        if (sub != null && sub!.isNotEmpty) Text(sub!, style: TextStyle(fontSize: 11.5, color: nx.muted), maxLines: 3, overflow: TextOverflow.ellipsis),
        ?child,
      ]),
    );
  }
}

/// A timer that runs [tick] every [every] while the app is in the foreground (and the caller says it is shown).
class ForegroundTimer {
  ForegroundTimer(this.every, this.tick, {this.shown});
  final Duration every;
  final VoidCallback tick;
  final bool Function()? shown;
  Timer? _t;
  void start() {
    _t?.cancel();
    _t = Timer.periodic(every, (_) {
      if (AppState.instance.foreground && (shown?.call() ?? true)) tick();
    });
  }

  void stop() {
    _t?.cancel();
    _t = null;
  }

  bool get running => _t != null;
}

/// The colour of an HTTP method.
Color methodColor(BuildContext context, String m) {
  final nx = Nx.of(context);
  switch (m.toUpperCase()) {
    case 'GET':
      return nx.good;
    case 'POST':
      return nx.warn;
    case 'PUT':
      return nx.accent2;
    case 'PATCH':
      return const Color(0xFFA78BFA);
    case 'DELETE':
      return nx.bad;
    default:
      return nx.muted;
  }
}

String methodTag(String m) => switch (m.toUpperCase()) { 'DELETE' => 'DEL', 'OPTIONS' => 'OPT', final x => x };

/// Copies text to the clipboard without a toast.
void copyQuiet(String text) => Clipboard.setData(ClipboardData(text: text));

/// The breakpoint of the screen: true on a phone.
bool isPhone(BuildContext context) => Breakpoint.of(context).isCompact;
