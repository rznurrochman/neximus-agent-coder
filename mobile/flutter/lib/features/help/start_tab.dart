// Help > Start: the welcome (src/help/text.rs), where to go next, and how the app works on a phone.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import 'help_common.dart';

class StartTab extends StatelessWidget {
  const StartTab({super.key});

  // (the language can change while it is shown)
  @override
  Widget build(BuildContext context) => ValueListenableBuilder<String>(valueListenable: HelpLang.value, builder: (context, _, _) => _build(context));

  Widget _build(BuildContext context) {
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    final next = <(IconData, String, VoidCallback)>[
      (Icons.checklist, tr('Check dependencies', 'Cek dependensi'), () => HelpNav.openDeps()),
      (Icons.menu_book_outlined, tr('Read the tutorials', 'Baca tutorial'), () => HelpNav.tab.value = 2),
      (Icons.add_circle_outline, tr('Add your first agent', 'Tambah agen pertama'), () => Shell.open(context, 'agents')),
      (Icons.build_circle_outlined, tr('Troubleshooting', 'Mengatasi masalah'), () => HelpNav.openTopic('troubleshooting')),
      (Icons.dns_outlined, tr('VPS setup', 'Setup VPS'), () => HelpNav.openTopic('vps-setup')),
      (Icons.settings_outlined, tr('Settings of this phone', 'Pengaturan ponsel ini'), () => Shell.open(context, 'settings')),
    ];
    final tips = <(IconData, String, String)>[
      (
        Icons.space_dashboard_outlined,
        tr('Finding your way', 'Navigasi'),
        tr('Workspace, Konsole and Background tasks are in the bar at the bottom; every other menu is under Menu, with a search. On a tablet the menus are always on the left.',
            'Workspace, Konsole dan Background tasks ada di bilah bawah; menu lainnya ada di Menu, dengan pencarian. Di tablet semua menu selalu ada di kiri.'),
      ),
      (
        Icons.touch_app_outlined,
        tr('Lists', 'Daftar'),
        tr('Tap an item to open it, press and hold (or ⋮) for its actions, pull down to refresh. Actions that do not fit the bar are in its ⋮ menu.',
            'Ketuk item untuk membukanya, tekan lama (atau ⋮) untuk aksinya, tarik ke bawah untuk memuat ulang. Aksi yang tidak muat di bilah ada di menu ⋮.'),
      ),
      (
        Icons.notifications_active_outlined,
        tr('Notifications', 'Notifikasi'),
        tr('The app keeps a connection to your server and shows when an agent waits for you, stops, hits a limit, or asks the Vault (Allow / Deny right in the notification). Choose which in Settings > This phone.',
            'Aplikasi menjaga koneksi ke server Anda dan memberi tahu saat agen menunggu Anda, berhenti, mencapai batas, atau meminta Vault (Izinkan / Tolak langsung dari notifikasi). Pilih jenisnya di Settings > This phone.'),
      ),
      (
        Icons.share_outlined,
        tr('Share to Neximus', 'Bagikan ke Neximus'),
        tr('Share text, links, photos or files from any app to Neximus: they go to an agent (typed into its CLI, files into its folder) or into a note.',
            'Bagikan teks, tautan, foto atau file dari aplikasi mana pun ke Neximus: masuk ke agen (diketik ke CLI-nya, file ke foldernya) atau ke catatan.'),
      ),
      (
        Icons.lock_outline,
        tr('App lock', 'Kunci aplikasi'),
        tr('Turn on the app lock in Settings > This phone: fingerprint, face or the phone\'s PIN to open the app, and before Vault values.',
            'Aktifkan kunci aplikasi di Settings > This phone: sidik jari, wajah atau PIN ponsel untuk membuka aplikasi, dan sebelum nilai Vault.'),
      ),
      (
        Icons.qr_code_scanner,
        tr('Another address', 'Alamat lain'),
        tr('When the server gets a new address (another tunnel, another Wi-Fi), scan its new QR code in Settings > This phone: the phone stays paired.',
            'Saat server punya alamat baru (tunnel lain, Wi-Fi lain), pindai QR barunya di Settings > This phone: ponsel tetap terpasang.'),
      ),
    ];
    return ListView(
      padding: EdgeInsets.fromLTRB(pad, pad, pad, pad + 24),
      children: [
        MaxWidth(
          max: 820,
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Section(children: [
              Row(children: [
                Icon(Icons.hub, color: nx.accent, size: 32),
                const SizedBox(width: 12),
                Expanded(
                  child: Text(tr('Welcome to Neximus Agent Coder', 'Selamat datang di Neximus Agent Coder'),
                      style: TextStyle(fontFamily: display, fontSize: 20, fontWeight: FontWeight.w600, color: nx.text)),
                ),
              ]),
              const Gap(10),
              Text(
                tr('Neximus runs your AI coding agents (Claude Code, Codex, Gemini CLI, OpenCode, agy, a shell or your own command) side by side, each in its own folder and terminal, and keeps your servers, containers, virtual machines, databases, Git repositories and notes one click away. Help checks what the server has, installs what is missing in a terminal of the server, and explains every menu step by step.',
                    'Neximus menjalankan agen AI coding Anda (Claude Code, Codex, Gemini CLI, OpenCode, agy, shell atau perintah Anda sendiri) berdampingan, masing-masing dengan folder dan terminalnya sendiri, dan menaruh server, kontainer, mesin virtual, database, repositori Git dan catatan Anda sejauh satu klik. Help memeriksa apa yang ada di server, memasang yang kurang lewat terminal di server, dan menjelaskan setiap menu langkah demi langkah.'),
                style: TextStyle(color: nx.text2, height: 1.4),
              ),
            ]),
            const Gap(12),
            Section(title: tr('Where to go next', 'Langkah berikutnya'), children: [
              Wrap(spacing: 8, runSpacing: 8, children: [
                for (final n in next) ActionChip(avatar: Icon(n.$1, size: 18), label: Text(n.$2), onPressed: n.$3),
              ]),
            ]),
            const Gap(12),
            Section(title: tr('Neximus on the phone', 'Neximus di ponsel'), children: [
              for (final t in tips)
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  leading: Icon(t.$1, color: nx.accent),
                  title: Text(t.$2, style: const TextStyle(fontWeight: FontWeight.w600)),
                  subtitle: Padding(padding: const EdgeInsets.only(top: 2), child: Text(t.$3, style: TextStyle(color: nx.text2))),
                ),
            ]),
          ]),
        ),
      ],
    );
  }
}
