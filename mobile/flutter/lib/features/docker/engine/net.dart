// Helpers the Docker, Podman and Virtual machines menus share: requests whose error body matters (host key to trust,
// sudo needed), streamed uploads with progress, downloads saved through the system's file dialog, the host-key and
// sudo questions of the web UI (files.js confirmHostKey, sudo.js askLocalSudo), and a widget that tells a controller
// whether its screen is shown (polling and live refreshes only then).
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';

import '../../../core/api.dart';
import '../../../core/download.dart';
import '../../../core/phone_files.dart';
import '../../../core/responsive.dart';
import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import '../../../offline/local_api.dart';
import '../../../offline/offline.dart';

/// An answer with its status and decoded body (for the routes that answer 409 {hostKey} or 403 {needsSudo}).
class RawResponse {
  RawResponse(this.status, this.body);
  final int status;
  final dynamic body;
  bool get ok => status >= 200 && status < 300;
  Map get map => body is Map ? body as Map : const {};
  String get error {
    final m = map;
    if (m['error'] != null) return '${m['error']}';
    if (body is String && (body as String).trim().isNotEmpty) return (body as String).trim();
    return 'The server answered $status';
  }
}

/// Offline (lib/offline/): the phone answers itself (its own SSH connection to the engine's host, through
/// LocalRoutes.http), else the last answer kept of a GET, else the offline error at once.
Future<RawResponse> rawRequest(Api api, String method, String path, {Object? body, Map<String, dynamic>? query, Duration timeout = const Duration(minutes: 3)}) async {
  final off = Offline.instance;
  if (off.isOffline(api.baseUrl)) return _offlineAnswer(method, path, query, body);
  try {
    final r = await _rawRequest(api, method, path, body: body, query: query, timeout: timeout);
    if (off.covers(api.baseUrl)) {
      // (a tunnel's page instead of the server's JSON: the server is not there)
      if (r.body is! Map && Api.isGatewayError(r.status, r.body is String ? r.body as String : '')) throw ApiError('Cannot reach the server (it answered ${r.status})', noAnswer: true);
      off.answered(api.baseUrl);
      if (r.ok) OfflineApi.observe(method, path, query, body, r.body);
    }
    return r;
  } on ApiError catch (e) {
    if (!e.noAnswer || !off.covers(api.baseUrl)) rethrow;
    off.noAnswer(api.baseUrl);
    return _offlineAnswer(method, path, query, body);
  }
}

Future<RawResponse> _offlineAnswer(String method, String path, Map<String, dynamic>? query, Object? body) async {
  final a = await OfflineApi.local(method, path, query, body);
  if (a == null) throw method == 'GET' ? ApiError('Offline: the server cannot be reached, and this was not kept on the phone.', status: 0) : Api.readOnlyError();
  return RawResponse(a.status, a.data);
}

Future<RawResponse> _rawRequest(Api api, String method, String path, {Object? body, Map<String, dynamic>? query, required Duration timeout}) async {
  final client = HttpClient()..connectionTimeout = const Duration(seconds: 15);
  try {
    final req = await client.openUrl(method, api.uri(path, query));
    api.headers.forEach(req.headers.set);
    if (body != null) {
      final data = utf8.encode(jsonEncode(body));
      req.headers.contentType = ContentType.json;
      req.contentLength = data.length;
      req.add(data);
    }
    final r = await req.close().timeout(timeout);
    final text = await r.transform(utf8.decoder).join();
    dynamic v;
    try {
      v = text.isEmpty ? null : jsonDecode(text);
    } catch (_) {
      v = text;
    }
    if (r.statusCode == 401) Api.onUnauthorized?.call();
    return RawResponse(r.statusCode, v);
  } on SocketException catch (e) {
    throw ApiError('Cannot reach the server (${e.osError?.message ?? e.message})', noAnswer: true);
  } on TimeoutException {
    throw ApiError('The server did not answer in time');
  } on HandshakeException catch (e) {
    throw ApiError('Secure connection failed: ${e.message}', noAnswer: true);
  } on HttpException catch (e) {
    throw ApiError(e.message, noAnswer: true);
  } finally {
    client.close();
  }
}

/// A cancel switch for an upload.
class UploadCancel {
  bool cancelled = false;
  void cancel() => cancelled = true;
}

/// Sends a local file as the raw body of [method] [path] (PUT / POST), in chunks, with [progress]; [cancel] stops it.
Future<dynamic> streamUpload(Api api, String path, String filePath,
    {Map<String, dynamic>? query, String method = 'PUT', void Function(int sent, int total)? progress, UploadCancel? cancel}) async {
  final f = File(filePath);
  final total = await f.length();
  if (Offline.instance.isOffline(api.baseUrl)) {
    // offline: the phone's own SSH connection takes the file (read whole: uploads from a phone are modest)
    if (total > 256 * 1024 * 1024) throw ApiError('Offline: files over 256 MB are sent only through the server', status: 0);
    final data = await f.readAsBytes();
    progress?.call(0, total);
    final a = await OfflineApi.local(method, path, query, data);
    if (a == null) throw Api.readOnlyError();
    progress?.call(total, total);
    if (a.status >= 400) throw ApiError(RawResponse(a.status, a.data).error, status: a.status, data: a.data);
    return a.data;
  }
  final client = HttpClient()..connectionTimeout = const Duration(seconds: 15);
  try {
    final req = await client.openUrl(method, api.uri(path, query));
    api.headers.forEach(req.headers.set);
    req.headers.contentType = ContentType.binary;
    req.contentLength = total;
    var sent = 0;
    await for (final chunk in f.openRead()) {
      if (cancel?.cancelled == true) {
        req.abort();
        throw ApiError('Cancelled');
      }
      req.add(chunk);
      sent += chunk.length;
      progress?.call(sent, total);
      await req.flush();
    }
    final r = await req.close().timeout(const Duration(minutes: 30));
    final text = await r.transform(utf8.decoder).join();
    dynamic v;
    try {
      v = text.isEmpty ? null : jsonDecode(text);
    } catch (_) {
      v = text;
    }
    if (r.statusCode >= 400) throw ApiError(RawResponse(r.statusCode, v).error, status: r.statusCode);
    return v;
  } on SocketException catch (e) {
    throw ApiError('Cannot reach the server (${e.osError?.message ?? e.message})');
  } on HttpException catch (e) {
    throw ApiError(e.message);
  } finally {
    client.close();
  }
}

/// Uploads a picked file (its path when Android gave one, its bytes otherwise).
Future<dynamic> uploadPicked(Api api, String path, PhoneFile file,
    {Map<String, dynamic>? query, String method = 'PUT', void Function(int sent, int total)? progress, UploadCancel? cancel}) {
  if (file.path != null) return streamUpload(api, path, file.path!, query: query, method: method, progress: progress, cancel: cancel);
  final bytes = file.bytes;
  if (bytes == null) throw ApiError('The file could not be read.');
  return api.upload(path, bytes, query: query, method: method);
}

/// Picks files on the phone (with their path, or their bytes when there is none).
Future<List<PhoneFile>> pickFiles({bool multiple = true, List<String>? extensions}) async {
  final files = await pickPhoneFiles(multiple: multiple, extensions: extensions);
  // (Android copies a pick into the app's cache: a path; the bytes only when there is none)
  return [for (final f in files) f.path != null ? f : PhoneFile(f.file, size: f.size, bytes: await f.file.readAsBytes())];
}

/// Downloads `path?query` streamed to a file in the cache (a volume backup can be GBs: never whole in memory, with
/// progress and Cancel), then lets the user save it to Downloads or share it (core/download.dart).
Future<void> downloadAndSave(BuildContext context, Api api, String path, String fileName, {Map<String, dynamic>? query}) async {
  final f = await downloadFile(context, path, query: query, name: fileName, title: 'Downloading $fileName');
  if (f != null && context.mounted) await saveOrShare(context, f);
}

/// The server does not know this SSH host key yet (or it changed): shown with its fingerprint, trusted on OK.
Future<bool> confirmHostKey(BuildContext context, Map hostKey, {String? name}) async {
  final nx = Nx.of(context);
  final changed = hostKey['changed'] == true;
  final r = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(changed ? 'The host key has CHANGED' : 'Unknown host key'),
      content: SingleChildScrollView(
        child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
          if (changed)
            Text('The key of ${hostKey['host']}:${hostKey['port']} is not the one saved. This can be a reinstalled server, or someone in between. Trust it only if you know why it changed.',
                style: TextStyle(color: nx.bad))
          else
            Text('${name ?? hostKey['host']} (${hostKey['host']}:${hostKey['port']}) is not known yet. Check its fingerprint before trusting it.'),
          const Gap(12),
          Text('${hostKey['type'] ?? 'key'} fingerprint', style: TextStyle(color: nx.muted, fontSize: 12)),
          SelectableText('${hostKey['fingerprint'] ?? ''}', style: const TextStyle(fontFamily: mono, fontSize: 12.5)),
        ]),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
        FilledButton(
          style: changed ? FilledButton.styleFrom(backgroundColor: nx.bad) : null,
          onPressed: () => Navigator.pop(ctx, true),
          child: const Text('Trust and connect'),
        ),
      ],
    ),
  );
  return r == true;
}

/// Root on the server's machine: the sudo password, kept in the server's memory only. Asked until right or cancelled.
Future<bool> askLocalSudo(BuildContext context, Api api, String message) async {
  var note = message;
  for (;;) {
    if (!context.mounted) return false;
    final pw = await prompt(context, 'sudo password', hint: note, obscure: true);
    if (pw == null || pw.isEmpty) return false;
    final r = await rawRequest(api, 'POST', '/api/local/sudo', body: {'password': pw});
    if (r.ok) return true;
    note = r.error;
  }
}

/// Tells [onChange] whether this part of a screen is shown (TickerMode: a hidden menu or a covered page is not).
class LiveHold extends StatefulWidget {
  const LiveHold({super.key, required this.onChange, required this.child});
  final void Function(Object token, bool shown) onChange;
  final Widget child;
  @override
  State<LiveHold> createState() => _LiveHoldState();
}

class _LiveHoldState extends State<LiveHold> {
  bool? _last;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final v = TickerMode.valuesOf(context).enabled;
    if (v != _last) {
      _last = v;
      // (after the frame: the controller may notify its listeners)
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _last == v) widget.onChange(this, v);
      });
    }
  }

  @override
  void dispose() {
    widget.onChange(this, false);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

/// A set of screens that hold a controller live: shown while at least one of them is.
mixin LiveHolders on ChangeNotifier {
  final Set<Object> _holders = {};
  bool get shown => _holders.isNotEmpty;

  void hold(Object token, bool on) {
    final before = shown;
    if (on) {
      _holders.add(token);
    } else {
      _holders.remove(token);
    }
    if (before != shown) onShown(shown);
  }

  /// called when the first screen shows / the last one hides
  void onShown(bool shown);
}

// ---------------------------------------------------------------- small UI pieces

/// A row of choice chips with counts (All 3 · Running 2 · Stopped 1).
class FilterChips extends StatelessWidget {
  const FilterChips({super.key, required this.items, required this.value, required this.onChanged});
  final List<(String key, String label, int count)> items;
  final String value;
  final ValueChanged<String> onChanged;
  @override
  Widget build(BuildContext context) {
    return Wrap(spacing: 6, runSpacing: 6, children: [
      for (final (k, label, n) in items)
        ChoiceChip(
          label: Text('$label $n'),
          selected: value == k,
          visualDensity: VisualDensity.compact,
          onSelected: (_) => onChanged(value == k && k != 'all' ? 'all' : k),
        ),
    ]);
  }
}

/// A small tag (project, kind, built in...).
class Tag extends StatelessWidget {
  const Tag(this.text, {super.key, this.color});
  final String text;
  final Color? color;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = color ?? nx.accent2;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
      decoration: BoxDecoration(color: c.withValues(alpha: 0.12), borderRadius: BorderRadius.circular(6), border: Border.all(color: c.withValues(alpha: 0.35))),
      child: Text(text, style: TextStyle(fontSize: 11, color: c), overflow: TextOverflow.ellipsis, maxLines: 1),
    );
  }
}

/// A short help text.
class Note extends StatelessWidget {
  const Note(this.text, {super.key, this.color, this.padding = const EdgeInsets.symmetric(vertical: 4)});
  final String text;
  final Color? color;
  final EdgeInsets padding;
  @override
  Widget build(BuildContext context) =>
      Padding(padding: padding, child: Text(text, style: TextStyle(color: color ?? Nx.of(context).text2, fontSize: 13)));
}

/// A labelled text field for the forms of these menus.
class Field extends StatelessWidget {
  const Field(this.label, this.controller, {super.key, this.hint, this.number = false, this.lines = 1, this.mono = false, this.obscure = false, this.onChanged, this.enabled = true});
  final String label;
  final TextEditingController controller;
  final String? hint;
  final bool number, mono, obscure, enabled;
  final int lines;
  final ValueChanged<String>? onChanged;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(bottom: 10),
        child: TextField(
          controller: controller,
          enabled: enabled,
          obscureText: obscure,
          keyboardType: number ? TextInputType.number : (lines > 1 ? TextInputType.multiline : TextInputType.text),
          minLines: 1,
          maxLines: obscure ? 1 : lines,
          autocorrect: false,
          enableSuggestions: false,
          onChanged: onChanged,
          style: mono ? const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13) : null,
          decoration: InputDecoration(labelText: label, hintText: hint),
        ),
      );
}

/// A dropdown with a label, full width.
class Pick<T> extends StatelessWidget {
  const Pick(this.label, this.value, this.items, this.onChanged, {super.key});
  final String label;
  final T value;
  final List<(T, String)> items;
  final ValueChanged<T> onChanged;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(bottom: 10),
        child: DropdownButtonFormField<T>(
          key: ValueKey('$label|$value'),
          initialValue: items.any((i) => i.$1 == value) ? value : (items.isEmpty ? null : items.first.$1),
          isExpanded: true,
          decoration: InputDecoration(labelText: label),
          items: [for (final (v, l) in items) DropdownMenuItem(value: v, child: Text(l, overflow: TextOverflow.ellipsis))],
          onChanged: (v) {
            if (v != null) onChanged(v);
          },
        ),
      );
}

/// Two or three fields side by side when there is room, stacked on a phone.
class FieldRow extends StatelessWidget {
  const FieldRow(this.children, {super.key});
  final List<Widget> children;
  @override
  Widget build(BuildContext context) => LayoutBuilder(builder: (context, c) {
        if (c.maxWidth < 440) return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: children);
        return Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          for (var i = 0; i < children.length; i++) ...[if (i > 0) const Gap.h(10), Expanded(child: children[i])],
        ]);
      });
}

/// OK / Cancel at the end of a form.
class FormButtons extends StatelessWidget {
  const FormButtons({super.key, required this.ok, required this.onOk, this.busy = false, this.danger = false});
  final String ok;
  final VoidCallback? onOk;
  final bool busy, danger;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(top: 6),
        child: OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
          TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
          FilledButton(
            style: danger ? FilledButton.styleFrom(backgroundColor: Nx.of(context).bad) : null,
            onPressed: busy ? null : onOk,
            child: busy ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : Text(ok),
          ),
        ]),
      );
}

/// An error line in a form.
class FormError extends StatelessWidget {
  const FormError(this.text, {super.key});
  final String? text;
  @override
  Widget build(BuildContext context) => text == null || text!.isEmpty
      ? const SizedBox.shrink()
      : Padding(padding: const EdgeInsets.only(bottom: 6), child: Text(text!, style: TextStyle(color: Nx.of(context).bad)));
}

/// A page pushed on the menu's navigator (details, a terminal on its own, an editor).
Future<T?> pushPage<T>(BuildContext context, {required String title, String? subtitle, List<PageAction> actions = const [], required Widget body}) {
  return Navigator.of(context).push<T>(MaterialPageRoute(builder: (_) => NxPage(title: title, subtitle: subtitle, actions: actions, body: body)));
}

/// The text of a JSON value, indented.
String prettyJson(Object? v) => const JsonEncoder.withIndent('  ').convert(v);

/// "a, b, c +2"
String shortList(List<String> l, [int n = 3]) => l.take(n).join(', ') + (l.length > n ? ' +${l.length - n}' : '');

/// The width class of the space a list has.
bool isWideBox(BoxConstraints c) => Breakpoint.forWidth(c.maxWidth).isWide;
