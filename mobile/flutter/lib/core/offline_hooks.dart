// What the phone answers itself while the server cannot be reached (offline mode): the contract between the API
// (lib/core/api.dart, lib/core/terminal.dart, which ask here first when the server is offline) and the parts that
// answer (lib/offline/: the direct SSH connections of the phone, the offline Notes and Vault).
//
// Answers have the shapes of the server's own (src/server/...), so the menus stay as they are.

/// An answer given on the phone: an HTTP status and a decoded JSON body (as the server's would be).
class LocalAnswer {
  const LocalAnswer(this.status, this.data);
  final int status;
  final dynamic data;
  bool get ok => status >= 200 && status < 300;
}

/// A terminal that is not one of the server's WebSockets (an SSH shell the phone opened itself). It speaks the
/// server's terminal protocol (src/server/ws.rs `terminal`): what it gives is `{t:"out"|"replay", d}` and
/// `{t:"exit", code}` (JSON text); what it takes is `{t:"in", d}` and `{t:"resize", cols, rows}`.
abstract class TermLink {
  Stream<dynamic> get stream;
  void add(String message);
  Future<void> close();
  /// like WebSocket.closeCode once the stream is done (4404: no such terminal)
  int? get closeCode;
}

/// The handlers, registered at start by lib/offline/ (null: none).
class LocalRoutes {
  /// An API call the phone can answer itself while the server is offline; null when it cannot (then the cached
  /// answer of a GET is used, or the call fails as offline).
  static Future<LocalAnswer?> Function(String method, String path, Map<String, dynamic>? query, Object? body)? http;

  /// A terminal WebSocket path the phone can open itself while the server is offline (e.g. `/ws/ssh`), else null.
  static Future<TermLink?> Function(String path, Map<String, dynamic>? query)? ws;
}
