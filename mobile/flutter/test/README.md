# Tests of the Flutter app

## Run

```sh
source ~/.cache/nx-ports/flutter-test/env.sh      # the isolated SDK / HOME / pub cache (never the system flutter)
cd mobile/flutter
flutter test                                       # everything, ~1.5 min (add -j 2 to keep RAM low)
flutter test test/core                             # only the unit tests, a few seconds
flutter test test/smoke/menus_smoke_test.dart --plain-name "phone dark"   # one size / theme
flutter analyze test
```

No device, emulator, Gradle or network is used: the "server" is a `dart:io` HttpServer on 127.0.0.1 (a random
port) inside the test process, and every platform channel the app touches is mocked. Nothing in `lib/` was changed
for the tests.

## Layout

| Folder | What |
| --- | --- |
| `support/fake_server.dart` | The fake Neximus server: canned JSON per route (exact or regex), `404 {"error":"Not found"}` for the rest, WebSocket upgrades kept open (`/ws/events` sends its lists on connect), every request logged with its body. |
| `support/fixtures.dart` | The canned answers, shaped like the Rust handlers of `src/server/` (`/api/meta`, the `/ws/events` lists, a few agents, a server, notes, a folder listing; most other endpoints empty but valid). |
| `support/harness.dart` | Platform mocks (`neximus/native`, flutter_secure_storage, path_provider, shared_preferences, share_plus), the app's real fonts (so overflow checks measure real text), `pairWith(server)`, `appFrame()`, `pumpIo()` (lets real socket I/O run inside `testWidgets`' fake time), `unmount()`. |
| `support/smoke.dart` | `openMenu()`: pumps one menu, waits for the loading view to go, asserts content (no error view), then taps every tab. |
| `core/` | Unit tests of `lib/core`: `api_test` (URLs, JSON, error messages, `refusesToken`, 401 that unpairs vs a handler's 401, offline, timeout, bytes, upload, ws, pairing calls), `transfers_test` (running → done / failed / cancelled, save vs share, share on return to the app, retry, remove, clear), `prefs_test` (per-server keys, JSON), `pure_helpers_test` (`humanBytes`, `ago`, `Breakpoint`, `Server` JSON, Native prefs, `parsePairLink`, `menuOfNotification`, the menu list), `update_test` (the app's update, manual only: a fake GitHub release, semver with `-beta`, SHA256SUMS, 404, 403/429 rate limit, GitHub unreachable → the server's `/api/meta` offer, download into `<cache>/updates` checked by SHA-256 (match, mismatch, missing, cancelled), `installApk`, the Settings panel, "Check server update"), `widgets_test` (AsyncView loading/error/Retry/empty/poll, NxPage action folding, ListDetail, AdaptiveGrid, KV, StatusChip, the Downloads sheet). |
| `features/` | `cli_paths_test` (`pathTokens`: which words of a CLI line are paths, cells after wide chars and emoji), `linux_hosts_test` (the machine list of Services / Cron / Firewall), `sdk_manager_test` (Help › Dependencies › Android SDK Manager: rows of both tabs, checkbox cycles, Apply → plan → licence → job, canManage false, Settings, at 320 / 411 / 1280 dp; listing in `support/sdk_fixtures.dart`, ASCII only as the fake server writes latin-1). |
| `app/` | `pairing_test` (the pairing page at 320 / 411 / 1280 dp, code, password, `neximus://pair` link, a revoked token unpairing, a handler's 401 not unpairing), `shell_test` (bottom bar + Menu grid search, rail, drawer, every menu opened through `Shell.show` at 3 sizes, no automatic update check). |
| `offline/` | The offline mode (lib/offline/, its use in lib/core): `offline_core_test` (no answer → offline at once, GETs from the encrypted cache, changes read-only, downloads/WebSockets fail at once, LocalRoutes.http first and its errors, rawCall, HTTP errors vs a tunnel's bad gateway, the probe back online, the cache's encryption / size caps / LRU / held-back rewrites, the /ws/events lists kept and read back, unpairing wipes), `notes_offline_test` (kept online, read / search / add / change / delete offline, sync, conflicts keep both, a delete of a changed note not done), `vault_offline_test` (the copy encrypted with its own key, nothing before the unlock, the server's shapes offline, the sync's conflicts, the setting that deletes the copy, the fingerprint gate each time the menu is shown: local_auth mocked), `sdk_manager_offline_test` (the SDK Manager's kept listing offline, Apply / Save refused with a clear message), `offline_ui_test` (the banner at 320 / 411 / 1280 dp light and dark, Retry, conflicts list, the shell offline, an agent's kept output read-only and live again, LocalRoutes.ws). `support.dart`: pairing through AppState.paired (the offline mode follows), `until`, `FakeAuth`. The fake server's `down()` / `up()` make it unreachable and back on the same port. |
| `smoke/` | `menus_smoke_test`: all 31 menus × phone 411×891 / tablet 1280×800 × dark / light, plus a 320 dp phone and a landscape phone — content shown, no exception, no overflow, every tab opened. `menus_404_test`: every menu when every endpoint answers 404 (an error view, never a crash or an endless spinner) and Retry. `no_live_lists_test`: every menu when `/ws/events` never sends its lists. |

## Known bugs (skipped tests)

None. A test that finds a bug in `lib/` is kept with `skip:` and the reason (in the test's name for `testWidgets`,
whose `skip` is a bool) until it is fixed. The six these tests found first were fixed in 0.5.3: a refused WebSocket
upgrade (401) now unpairs (`Api.ws` reads the upgrade's status), a refused download shows the server's words, not
its JSON, `LinuxHosts.loadMeta` notifies on failure too, Monitor reads `GET /api/monitor` when `/ws/events` does not
bring its list, the agent card's quick actions scroll at 320 dp, Debug's empty Logs tab scrolls in landscape. Also
`cli_paths_test` checks a path wrapped onto the next terminal rows (`wrappedPathTokens`).

## Adding to it

- A new menu: add it to `lib/shell/menus.dart`; the smoke tests pick it up. If its first screen calls an endpoint
  that `fixtures.dart` does not answer, the smoke test fails with the list of paths it asked: add the answer there,
  shaped like the Rust handler (read `src/server/`).
- A test that talks to the server inside `testWidgets` must let the I/O run: `pumpIo(tester, done: ...)` (or
  `tester.runAsync`), and end with `unmount(tester)` (the HttpClients' 30 s idle timers otherwise stay pending).
- Statics carry over between tests of one file (`AppState.instance`, `Transfers.instance`, `LinuxHosts.instance`,
  `AppUpdate`'s last check); each file runs in its own isolate. `resetPrefs()` in `setUp` forgets remembered tabs.
