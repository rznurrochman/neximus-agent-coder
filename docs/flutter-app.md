# The Android app in Flutter

Decided 2026-12-01: the Rust/Raven port of the desktop UI (0.4.6, docs/mobile-port.md) is replaced by a Flutter app.
The port ran the desktop's logic on the phone with the server as a remote disk (a round trip per file read) and kept
the desktop's dense layout; it is neither light nor mobile friendly. Choices: **Flutter**, **all 32 menus native**
before the release, **Android only**.

## Shape

- **A thin client of the server's API.** The server (the desktop's phone server or `neximus --serve`) already has the
  API of every menu: ~695 HTTP routes under `/api/` and ~25 WebSockets (`/ws/term`, `/ws/ssh`, `/ws/events`,
  `/ws/notify`, `/ws/access/vnc`, `/ws/k8s/*`, `/ws/vms/*`...), used by the web UI (`web/js/*.js`, ~47 000 lines: the
  reference for what each menu calls and shows). A paired phone's `Authorization: Bearer nxd_…` token opens all of
  them (src/server/mod.rs `guard`). One request per screen, data as JSON: no file-by-file work on the phone.
- **Mobile first, not the desktop's layout.** Material 3 with Neximus's colours (the desktop theme's tokens, light /
  dark / system), bottom navigation (Workspace, Konsole, Tasks, Menu), every other menu in the Menu grid and the
  search; lists that open a detail page, swipe and long-press actions, pull to refresh, big touch targets, the
  keyboard never over the field. Tablets: list + detail side by side.
- **Light:** live data by the server's WebSockets (`/ws/events`, `/ws/notify`) instead of polling; polling only on the
  visible screen and stopped in the background; lists paged / lazily built.
- **Same app:** package `id.neximus.agentcoder`, the same signing key (updates 0.4.x in place), Android 7+ (Flutter's
  minimum we keep: API 24), release ABI arm64-v8a. The Kotlin pieces of the current app stay where Flutter has no
  better one: the notification service (background WebSocket, channels, actions), boot receiver, the Vault action
  receiver; reached through a platform channel.
- **Pairing as today:** QR (`mobile_scanner`) or link `neximus://pair?u=…&c=…` → `POST /api/devices/pair`, the token
  in encrypted storage; rescan keeps the device; app lock (`local_auth`); the update offer from `/api/meta`.

## Packages (pub.dev)

`web_socket_channel` / dart:io WebSocket, `http`, `xterm` (terminals: agents, Konsole, SSH, K8s, VMs console, Tools),
`mobile_scanner`, `local_auth`, `flutter_secure_storage`, `fl_chart` (Monitor, Guard, Tasks), `re_editor` (Code,
SQL, Notes, API bodies), `flutter_markdown` (Notes, Help, agent chat), `file_picker` + `share_plus` (Files, shares),
`url_launcher`. VNC (Remote Access, VMs screen): an RFB client in Dart over `/ws/access/vnc` (raw, copyrect, zrle).

## Where

`mobile/flutter/` (the Flutter project; the old Gradle project `mobile/android/` stays until the switch).
`scripts/build-flutter.sh`: debug / release APK, signed as the current one, `dist/neximus-android-<version>.apk` +
.json for the server package. Builds use an isolated Flutter SDK copy and test HOME / PUB_CACHE (never the user's).

## Phases (code first, test on the emulator at the end, as before)

0. **Foundation:** project, theme, API client (HTTP + WS, reconnect, errors), pairing, app shell (navigation, menu
   grid, search), notifications via the Kotlin service, app lock, update offer, settings of the phone.
1. **Agents:** Workspace (agents, start/stop, usage), agent page (chat/terminal, files, git, review), Konsole,
   Accounts, Notes, Background tasks.
2. **Remote:** SSH (+ terminal, SFTP), SSH Keys, Vault (+ requests from agents), Files, Remote Access (VNC / RDP).
3. **Infra:** Docker, Podman, Virtual machines (+ AVD, console, screen), Services (+ K8s), Cron Jobs, Firewall,
   Proxy, Sites, Publish, Monitor (+ Guard).
4. **Dev:** Code, Debug, Git, Quality, SQL, Redis & MongoDB, API, DevToys, Tools.
5. **Settings, Help**, then the full test on the emulator (slow link, 360 dp, light/dark), fixes, release.

## Status

**Code written (2026-12-01), not built yet:** the foundation (lib/core: api, app_state + /ws/events, responsive,
widgets, terminal, theme, native, lock, update, share, prefs, download; lib/shell: adaptive navigation; pairing) and
all 31 menus by 8 parallel agents (lib/features/*, ~81 000 lines of Dart; Kotlin: MainActivity with the
"neximus/native" channel, the old notification service, boot and Vault-action receivers). `dart analyze lib`: no
error, warning or info except Flutter 3.50's "material.dart is deprecated" (kept: the packages use material.dart).
Build script: scripts/build-flutter.sh (debug x86_64 for the emulator; PROFILE=release arm64 signed as the 0.4.x app).

Fixed in core after the agents' reports: a 401 unpairs only when the server refuses the token ("Log in first."),
not an SSH/sudo password prompt (`ApiError.data` keeps the error's fields); the Tasks badge reads
`{running: n, failed: [...]}`.

Integration pass (done): choices kept across restarts (`Prefs`), `Shell.open(…, target:)` (an agent, a Vault
request, a folder of Files; notification taps carry their item), large downloads streamed to a file then saved to
Downloads (MediaStore) or shared, Konsole tab themes, SQL highlighting, "From the Vault" in database connections, Git's
sudo prompt.

Known gaps from the agents (server has no API for them): container stats, compose up/down, desktop Settings > Phone
tunnel controls.

**Emulator test (2026-12-01, nxtest-cam Android 16, paired through a proxy adding 120 ms each way):** pairing by
link; all 31 menus open with the server's data, no crash; a Konsole terminal typed into (`echo` answered); light and
dark; 320 dp phone, 411 dp phone, 800 dp tablet (rail) and 1280 dp landscape (permanent drawer, two panes); the update
from the 0.4.5 Rust app (release key, x86_64) to 0.5.0 keeps the pairing (Prefs of the old app) and opens on
Workspace; 3 min in the background with the screen off: 0.13 s of CPU, back without ANR. Release (AOT): start 1.9 s,
idle 0 % CPU, 115 MB PSS. Found and fixed: re_editor 0.7 does not build with Flutter 3.50 (→ 0.10); Back on the first
page looped in the shell's PopScope (maybePop → the same scope) and froze the app (ANR) → `moveTaskToBack`; Back
skipped the editors' "leave without saving?" (pop → maybePop); a terminal took the keyboard before it answered; the
machine bar of Proxy/Sites did not fill the width; menu tiles with two lines overflowed; segmented buttons broke
words at 320 dp (theme: tighter segments); lists under a floating button kept no room for it; the Menu grid stayed on
wide screens. Not tested end to end: a notification from a long job (the service connects and shows "Connected to …").
`PROFILE=release ABI=x86_64 scripts/build-flutter.sh` signs an emulator release, for the update test.

**0.5.1 (2026-12-01):**
- Bottom bar / rail: **Workspace, Docker, SSH, Menu** (Konsole and Background tasks moved into the Menu; the Menu icon
  shows the Vault requests waiting, else the running / failed tasks).
- **Images into an agent's CLI** (Claude Code, Codex, Gemini, agy, OpenCode): the CLI tab's image button and the
  prompt box's (clipboard, gallery up to 10, camera: image_picker, 2048 px JPEG 85 %), Paste (text, else the
  clipboard's image: Kotlin `clipboardImage`), the keyboard's images (Gboard clipboard, stickers:
  `contentInsertionConfiguration` of the prompt box), and images shared to Neximus ("Paste the images into its CLI").
  The server keeps them in its cache, outside the project, for 7 days: `PUT /api/agents/{id}/paste-image?ext=`
  (src/server/api_workspace/files.rs `paste_image`; an agent running as another user gets them in its folder's
  `.neximus-images/`, which ignores itself in Git). The path is pasted into the CLI as the desktop's "Mention in the
  CLI": `@path` for Claude Code / OpenCode / Gemini, the bare path for the others (Codex attaches a pasted image path).
- **Splash** (lib/shell/splash.dart): logo, name, spinner and "Connecting to host…" over the shell loading behind it,
  until /ws/events is open (8 s at most; "Open anyway" once slow), then a fade; Android 12+ system splash on the
  theme's background (res/values-v31).
- **Loading:** `LoadingView` (spinner + "Loading <menu>…", "the server is taking a while" after 6 s, only the spinner
  in a small box) everywhere data is not there yet; `AsyncView` reloads of shown data: a thin bar at the top
  (`RefreshingBar`), the data stays.
- **Tested on the emulator (nxtest-cam, slow link):** splash (server down → "Still connecting…" + "Open anyway",
  server back → Workspace; light and dark); bottom bar Workspace / Docker / SSH / Menu; "Loading Cron Jobs…";
  images into a (fake, test-only) `claude` CLI from the gallery (Android photo picker), the camera and a share from
  Google Photos: uploaded to the server's cache and `@/…/image-….png` pasted as a bracketed paste. Not tested: the
  clipboard image and Gboard's images (an emulator clipboard cannot hold an image from adb), a real Codex / Claude.
- **Found and fixed:** the pairing link was handled twice (app_links gives the starting link by getInitialLink and by
  the stream): a second pairing page with the used code stayed over the app ("code used"); the splash never showed
  (a `late` field read after initState); the gallery picker turns a PNG into a JPEG still named .png (the server now
  names a pasted image by its bytes; a non-image is refused); forms in a bottom sheet opened from the root (the share
  sheet) had Send under Android's navigation bar. `flutter_deeplinking_enabled=false` (links are app_links').

**0.5.2 (2026-12-02: download and share the Workspace's files):**
- **Where:** Files tab: long-press (Download / Share / Share as a link…, files and folders), the selection bar (Download,
  Share, Link, Delete), the ＋ menu (Download this folder (.zip), Downloads, Download links), the file viewer's
  "Download / share"; Git tab: "Changed files (.zip)" and "Patch (.patch)"; CLI tab: paths of the agent's folder in
  the output are tinted, a long press on one offers Open / Download / Share / Share as a link / Copy path.
- **What goes:** one file as it is; several items or a folder as one .zip made on the server while it downloads
  (deflate, stored for packed types, ZIP64, Unix modes; `files/measure` first shows its size and offers to leave the
  heavy folders inside out: node_modules, .git, target…; unreadable items listed in NEXIMUS-SKIPPED.txt); the changed
  files of the repository (.zip, deleted ones listed) or a patch (`git diff HEAD --binary` + untracked files, applies
  with `git apply`). Server: src/server/api_workspace/files/transfer.rs and zipstream.rs.
- **Downloads in the background** (lib/core/transfers.dart): streamed to the cache, progress in a notification
  (channel "Downloads"), then saved to Downloads/Neximus/<agent>/ (a tap opens the file) or shared (the share sheet
  at once, or when the app is back in front). The Downloads list (header icon of the Files tab, or a tapped
  notification) cancels, retries, opens and shares.
- **Temporary links:** `POST /api/agents/{id}/links` {kind, paths, ttl 1 h / 1 day / 7 days, once}; `/dl/<token>` is
  public (guard `is_download_link`, also on the desktop's phone server): a page with a Download button (a chat app's
  preview does not use a once-only link up; HEAD does not either), `/dl/<token>/file` the download. Once-only: the
  client that used it may ask again for 10 minutes (a browser's download manager). Kept in web-links.json (0600),
  listed and revoked in "Download links". A link built on a local address says it works on that network only.
- **Tested:** server tests (zip read back, ZIP64 end records, heavy folders, CLI path forms, once-only links); curl on a
  test server (zip of the folder and of two items, unzip -t, modes kept, escapes refused, patch applied to a fresh
  clone, link page / HEAD / once / revoke / unknown, /dl public and /api/links 401 without a session); on the emulator
  (nxtest-cam): folder → Download (Downloads/Neximus/demo/dist.zip + notification), folder → Share (share sheet),
  three items → link (QR decodes to the link, page and zip work from the host), Downloads list, Git → .patch saved,
  CLI paths tinted (a deleted file, a version number, a URL and /etc/hostname not), long press → Download, a folder
  → .zip, a plain word → nothing; Download links → Revoke; light and dark. Not tested: a share finishing while the
  app is in the background, a tap on the "saved" notification opening the file, a real Claude Code / Codex screen.

**0.5.3 (2026-12-05: tests, Docker stats and Compose, the PC's tunnel, transfers, APK size,
widget / tile / shortcuts):**
- **Docker / Podman:** live stats of each running container (CPU of its cores, memory without the page cache, network,
  disk, processes; GET `/api/<engine>/<host>/stats`, read every 4 s while the menu is shown: src/server/api_system/
  containers/extra.rs) on its card and as meters on its page. **Compose** tab and a menu on each project header:
  projects from the containers' labels (folder, files, services); Up (`compose up -d`) and Pull run the compose CLI as
  the host is reached (local socket, sudo, ssh in the project's folder: `Host::cli_terminal`) in a session of the
  Sessions tab; Start / Stop / Restart / Down (containers and networks removed, volumes kept) through the engine API,
  without the files; Logs of all its containers merged by time (100–1000 lines, Follow every 5 s).
- **The PC's tunnel** (Settings > Phones, only when paired with a desktop app): switch the desktop's Cloudflare
  Tunnel on / off and Quick Tunnel / own hostname (GET/POST `/api/devices/tunnel` → views/phone.rs `remote_state` /
  `remote_set`); switching off the tunnel this phone talks through asks first.
- **Transfers:** a broken download of a single file goes on from where it stopped (the server sends `Accept-Ranges`
  and an `ETag`, answers `Range` + `If-Range` with 206), by itself up to 5 times (2–30 s apart), then Resume in the
  list; a stalled connection (45 s without a byte) counts as broken. Uploads of files and of a whole folder of the
  phone (the system folder picker: FolderPicker.kt, SAF, no storage permission; each file copied to the cache only
  while it is sent; `PUT …/files/upload?parents=1` makes its subfolders) run in the background in the same list and
  notification, Keep / Replace for files already there, Resume from the first file not sent. CLI paths wrapped onto
  the next terminal row are read whole.
- **Touch in a terminal** (lib/core/terminal.dart): a drag scrolls the scrollback; in a full-screen program that asked
  for the mouse (Claude Code 2.1) it is its wheel, reported as buttons 64 / 65 (`TermMouse`: xterm 4.0.0 reports
  68 / 69, which such programs ignore). A tap is a whole click, sent from the app (xterm's own press had no release
  when the touch became a long press or a scroll). A long press selects a word, a drag from it extends the selection
  to the finger, and a bar offers Copy / Select all / unselect. Tests: test/core/terminal_touch_test.dart.
- **Launcher:** a home-screen widget (agents with their state, Vault requests waiting, refresh), a Quick Settings tile
  ("2 agents running · 1 Vault"), shortcuts Konsole / Vault / Downloads and the last agent opened (AgentsStatus.kt,
  AgentsWidget.kt, StatusTile.kt, ShortcutActivity.kt: a trampoline so a shortcut keeps the running app).
- **APK size:** the other ABIs' native libraries plugins carried (mobile_scanner's ML Kit) left out of a release
  (`packaging.jniLibs.excludes`, from NX_ABI), JetBrains Mono subset (fonts-src/README.md), Dart symbols split out
  (`--split-debug-info`, kept in ~/.cache/neximus-build/flutter/symbols-*).
- **Tests:** see mobile/flutter/test/README.md; server: extra.rs and files.rs tests.
- **Bugs the new tests found, fixed:** a refused WebSocket upgrade (401) never unpaired (`Api.ws` now asks the upgrade
  itself and reads its status); a refused download showed its raw JSON; Services / Cron / Firewall stayed on
  "Loading…" when /api/meta failed; Monitor waited forever without `/ws/events` (now `GET /api/monitor` after 1.5 s);
  the agent card's quick actions overflowed at 320 dp; Debug's empty Logs tab overflowed in landscape. Found on the
  emulator: a notification / widget / shortcut for an agent did nothing while Workspace was shown (`Shell.show`
  applied the target before `open`, whose "same menu" pop closed the page again).
- **Tested (2026-12-05):** server tests 57/57; Flutter tests 349/349 (none skipped); curl on a test server with a fake
  Docker engine (copy of bulk-test's fake_docker.py + stats, logs, compose labels): stats, projects, logs merged,
  stop / start / down (containers + project network gone, volumes kept), up as a session running a fake docker CLI
  (`-H unix://… compose -p shop -f /srv/shop/compose.yml --project-directory /srv/shop up -d`), errors; a 3 MB file
  resumed from 1 MB with Range + If-Range (206, byte-identical), a stale If-Range → 200; `parents=1` uploads, escapes
  refused; the desktop app (offscreen, test env, fake cloudflared): tunnel on → ready with its trycloudflare address,
  off → cloudflared stopped, own hostname refused until set up; a web server answers `available: false`. Emulator
  (nxtest-cam): stats on cards and page, Compose tab, Up in Sessions, Logs, Down with its question; a folder of the
  phone (SAF picker, 3 files incl. a subfolder) uploaded byte-identical and the list refreshed; a 286 MB download cut
  at 17 MB by stopping the server finished after it came back, md5 identical; widget (list, tap an agent, dark),
  Quick Settings tile ("No agents running", tap opens the app), shortcuts Konsole / Downloads / last agent.
- **Not tested end to end:** the PC's tunnel section on a phone paired with a desktop app (the API was); compose on a
  real engine / over ssh / through sudo; uploads on a real phone's storage providers (Google Drive folders etc.).
- **Check on a real phone** (the emulator cannot): a long job's notification; a share finishing in the background
  then opened on return; tapping a "saved" notification opens the file; a clipboard / Gboard image into a CLI; a real
  Claude Code / Codex screen (paths tinted, long press); the widget after a night (30-min refresh) and after the
  server restarts; the tile on the lock screen; a download over mobile data while switching to Wi-Fi.

**0.5.4 (2026-12-07, offline mode: keep the agents' last output, the Vault, Notes and every other
menu on the phone; the Vault full (values too) behind the fingerprint / PIN; direct SSH from the phone for every SSH
menu with the hosts' passwords and keys synced from the server; Notes and Vault editable offline):**
- `lib/offline/`: `Offline` (no answer → offline at once; while offline no call waits on the network; GET /api/meta
  probe every 10 s, at resume and on Retry), the encrypted cache of GET answers (AES-GCM, key in the Keystore; 2 MB
  per answer, 50 MB in all, least recently used out), the `/ws/events` lists kept, the agents' last ~256 KB of CLI
  output, Notes and the Vault offline with a queue synced when the server is back (a conflict keeps both: the
  phone's copy is saved as "<name> (from phone, date)"), the banner "Offline · showing data from …" in the shell.
- `lib/offline/ssh/`: the phone's own SSH (dartssh2) answers the SSH menu, Files (SFTP), Services, Cron, Firewall,
  Docker / Podman and Monitor in the server's shapes (`LocalRoutes` in lib/core/offline_hooks.dart); hosts and
  credentials from `GET /api/offline/ssh` (paired phones only), stored encrypted, unlocked once per offline session.
  Not offline: ProxyJump / ProxyCommand hosts, ssh-agent keys, FTP, "This machine", Monitor history and alerts,
  Docker prune / compose / pull / run.
- Server: `src/server/api_offline.rs` (`GET /api/offline/vault`, `POST /api/offline/vault/sync`) and
  `src/server/api_offline_ssh.rs` (`GET /api/offline/ssh`); each export is logged.
- Settings › Phone: "Keep the Vault on this phone", "Keep SSH hosts and their passwords/keys on this phone" (both on
  by default; off deletes the copy), the size kept, the sync conflicts.
- Tested: 417 Flutter tests (68 new in test/offline), Rust 1006; on the emulator with the test server stopped: the
  banner, the agents list and an agent's last CLI output from the phone, Notes listed and a note created offline that
  reached the server when it came back, the SSH terminal opened by the phone itself to a test sshd (host key trusted
  on first use, shown). Not on the emulator: the Vault offline (fingerprint), Files / Services / Cron / Firewall /
  Docker offline against real hosts (unit tests with recorded outputs and a test sshd only).
