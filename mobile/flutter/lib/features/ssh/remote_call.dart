// Calls of the Remote menus (SSH, SSH Keys, Files, Vault...) whose failures carry more than a message: a 409 with the
// server's `hostKey` to confirm, a 401 `needsPassword` (an SSH login, not this phone's token), a 400
// `needsPassphrase`, a 409 `exists` (upload clash). `Api` keeps only the message (and treats every 401 as "unpaired"),
// so these go through `rawCall`, which keeps the reply's fields and unpairs only when the server refused the token.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../offline/local_api.dart';
import '../../offline/offline.dart';

/// A failed call with the reply's fields (`data`: hostKey, needsPassword, needsPassphrase, exists, offset...).
class RemoteError implements Exception {
  RemoteError(this.message, {this.status = 0, this.data = const {}});
  final String message;
  final int status;
  final Map<String, dynamic> data;
  bool get needsPassword => data['needsPassword'] == true;
  bool get needsPassphrase => data['needsPassphrase'] == true;
  Map<String, dynamic>? get hostKey => data['hostKey'] is Map ? (data['hostKey'] as Map).cast<String, dynamic>() : null;
  @override
  String toString() => message;
}

/// The user declined a host key or a password prompt.
class RemoteCancelled implements Exception {
  const RemoteCancelled();
  @override
  String toString() => 'Cancelled';
}

final HttpClient _client = HttpClient()
  ..connectionTimeout = const Duration(seconds: 15)
  ..idleTimeout = const Duration(seconds: 30);

/// A JSON call that keeps the error reply's fields (throws [RemoteError]). A 401 only unpairs the phone when it is
/// not an SSH/sudo login asking for a password.
///
/// Offline (lib/offline/): the phone answers itself (its own SSH / SFTP connections, through LocalRoutes.http), else
/// the last answer kept of a GET, else the offline error at once.
Future<dynamic> rawCall(String method, String path, {Object? body, Map<String, dynamic>? query, Duration timeout = const Duration(seconds: 90)}) async {
  final api = AppState.instance.api;
  if (api == null) throw RemoteError('Not paired with a server');
  final off = Offline.instance;
  if (off.isOffline(api.baseUrl)) return _offlineCall(method, path, query, body);
  try {
    final v = await _serverCall(api, method, path, body: body, query: query, timeout: timeout);
    if (off.covers(api.baseUrl)) {
      off.answered(api.baseUrl);
      OfflineApi.observe(method, path, query, body, v);
    }
    return v;
  } on _NoAnswer {
    if (!off.covers(api.baseUrl)) rethrow;
    off.noAnswer(api.baseUrl);
    return _offlineCall(method, path, query, body);
  }
}

Future<dynamic> _offlineCall(String method, String path, Map<String, dynamic>? query, Object? body) async {
  final a = await OfflineApi.local(method, path, query, body);
  if (a == null) {
    throw RemoteError(method == 'GET' ? 'Offline: the server cannot be reached, and this was not kept on the phone.' : Api.readOnlyError().message);
  }
  if (a.status >= 400) {
    final data = a.data is Map ? (a.data as Map).cast<String, dynamic>() : <String, dynamic>{};
    throw RemoteError('${data['error'] ?? data['message'] ?? 'Failed (${a.status})'}', status: a.status, data: data);
  }
  return a.data;
}

/// No answer at all (the server is not there): a [RemoteError] the offline path can tell apart.
class _NoAnswer extends RemoteError {
  _NoAnswer(super.message);
}

Future<dynamic> _serverCall(Api api, String method, String path, {Object? body, Map<String, dynamic>? query, required Duration timeout}) async {
  HttpClientResponse r;
  try {
    final req = await _client.openUrl(method, api.uri(path, query));
    api.headers.forEach(req.headers.set);
    if (body != null) {
      final data = utf8.encode(body is String ? body : jsonEncode(body));
      req.headers.contentType = ContentType.json;
      req.contentLength = data.length;
      req.add(data);
    }
    r = await req.close().timeout(timeout);
  } on TimeoutException {
    throw RemoteError('The server did not answer in time');
  } on SocketException catch (e) {
    throw _NoAnswer('Cannot reach the server (${e.osError?.message ?? e.message})');
  } on HandshakeException catch (e) {
    throw _NoAnswer('Secure connection failed: ${e.message}');
  } on HttpException catch (e) {
    throw _NoAnswer(e.message);
  }
  final text = await r.transform(utf8.decoder).join();
  dynamic v;
  try {
    v = text.isEmpty ? null : jsonDecode(text);
  } catch (_) {
    v = text;
  }
  if (r.statusCode >= 400) {
    final data = v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
    final msg = '${data['error'] ?? data['message'] ?? (text.trim().isEmpty ? 'The server answered ${r.statusCode}' : text.trim())}';
    if (r.statusCode == 401 && data['needsPassword'] != true && msg != 'Wrong password.' && !msg.toLowerCase().contains('password')) {
      Api.onUnauthorized?.call();
    }
    throw RemoteError(msg, status: r.statusCode, data: data);
  }
  return v;
}

/// Asks whether to trust a server's host key (`{host, port, type, fingerprint, changed}`), as the web's
/// confirmHostKey.
Future<bool> confirmHostKey(BuildContext context, Map<String, dynamic> key) async {
  final changed = key['changed'] == true;
  final nx = Nx.of(context);
  final r = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      icon: Icon(changed ? Icons.warning_amber_rounded : Icons.verified_user_outlined, color: changed ? nx.bad : nx.accent),
      title: Text(changed ? 'Host key changed' : 'Trust this server?'),
      content: SingleChildScrollView(
        child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
          Text(
            changed
                ? 'WARNING: the host key of ${key['host']} has changed. Someone could be intercepting the connection, or the server was reinstalled. Only continue if you know why it changed.'
                : 'This is the first connection to ${key['host']}:${key['port']} from Neximus. Check that the fingerprint matches the server\'s before trusting it.',
            style: TextStyle(color: changed ? nx.bad : nx.text2),
          ),
          const Gap(12),
          Text('${key['type'] ?? ''}', style: TextStyle(color: nx.muted, fontSize: 12)),
          SelectableText('${key['fingerprint'] ?? ''}', style: const TextStyle(fontFamily: mono, fontSize: 12.5)),
        ]),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
        FilledButton(
          style: changed ? FilledButton.styleFrom(backgroundColor: nx.bad) : null,
          onPressed: () => Navigator.pop(ctx, true),
          child: Text(changed ? 'Trust the new key' : 'Trust and connect'),
        ),
      ],
    ),
  );
  return r == true;
}

/// A call that logs in to a saved server: an unknown/changed host key is confirmed (then the call is sent again
/// with `trustHostKey`), and with [askPassword] a refused login asks a one-time `password`. Throws [RemoteError],
/// or [RemoteCancelled] when the user declines.
Future<dynamic> callTrusting(BuildContext context, String method, String path,
    {Map<String, dynamic>? body, bool askPassword = false, String passwordTitle = 'Password for this login'}) async {
  final b = <String, dynamic>{...?body};
  for (var i = 0; i < 4; i++) {
    try {
      return await rawCall(method, path, body: b);
    } on RemoteError catch (e) {
      final hk = e.hostKey;
      if (e.status == 409 && hk != null) {
        if (!context.mounted || !await confirmHostKey(context, hk)) throw const RemoteCancelled();
        b['trustHostKey'] = '${hk['fingerprint']}';
        continue;
      }
      if (askPassword && e.needsPassword) {
        if (!context.mounted) rethrow;
        final pw = await prompt(context, passwordTitle, hint: e.message, obscure: true, ok: 'Log in');
        if (pw == null || pw.isEmpty) throw const RemoteCancelled();
        b['password'] = pw;
        continue;
      }
      rethrow;
    }
  }
  throw RemoteError('Could not log in');
}

/// Runs a [callTrusting]/[rawCall] action with the error as a toast (cancel is silent). Returns null on failure.
Future<T?> runRemote<T>(BuildContext context, Future<T> Function() action, {String? done}) async {
  try {
    final r = await action();
    if (done != null && context.mounted) toast(context, done);
    return r;
  } on RemoteCancelled {
    return null;
  } catch (e) {
    if (context.mounted) toast(context, '$e', error: true);
    return null;
  }
}
