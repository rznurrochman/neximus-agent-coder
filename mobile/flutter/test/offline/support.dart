// Shared setup of the offline mode's tests: the app paired with a fake server through AppState.paired (so the
// offline mode is attached to it, as in the app), waiting helpers, and the local_auth mock.
import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/core/offline_hooks.dart';
import 'package:neximus/offline/offline.dart';
import 'package:neximus/offline/offline_mode.dart';

import '../support/fake_server.dart';

/// Pairs the app with [server] the way the app does (the offline mode follows), and waits for its stores.
Future<void> pairOffline(FakeServer server) async {
  if (server.isDown) await server.up();
  LocalRoutes.http = null;
  LocalRoutes.ws = null;
  Offline.instance.probeEvery = const Duration(hours: 1);
  await AppState.instance.paired(Server(url: server.url, token: 'nxd_offline', deviceId: 'dev1', name: 'test'));
  await OfflineMode.ready;
}

/// Unpairs (the offline data are wiped) and stops the probes.
Future<void> unpairOffline() async {
  Offline.instance.stopProbes();
  await AppState.instance.unpaired();
}

/// Waits (real time) until [ok] holds, up to [max].
Future<void> until(FutureOr<bool> Function() ok, {Duration max = const Duration(seconds: 5)}) async {
  final end = DateTime.now().add(max);
  while (!await ok()) {
    if (DateTime.now().isAfter(end)) fail('timed out waiting');
    await Future<void>.delayed(const Duration(milliseconds: 10));
  }
}

/// The ApiError a call throws.
Future<ApiError> fails(Future<dynamic> f) async {
  try {
    await f;
  } on ApiError catch (e) {
    return e;
  }
  fail('no ApiError');
}

/// The system's fingerprint / PIN prompt (local_auth): [answer] says whether the user confirms; the calls are counted.
class FakeAuth {
  int asked = 0;
  bool answer = true;
  bool supported = true;

  void install() {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(const MethodChannel('plugins.flutter.io/local_auth'), (call) async {
      switch (call.method) {
        case 'isDeviceSupported':
          return supported;
        case 'authenticate':
          asked++;
          return answer;
        case 'stopAuthentication':
          return true;
        case 'getAvailableBiometrics':
        case 'getEnrolledBiometrics':
          return <String>[];
      }
      return null;
    });
  }
}
