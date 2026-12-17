//! The texts of the Help menu in English and Indonesian, and the steps of the quick tour.

/// (key, English, Indonesian). `{x}` marks are filled by `fill`.
const TEXTS: &[(&str, &str, &str)] = &[
    ("tab.start", "Start", "Mulai"),
    ("tab.deps", "Dependencies", "Dependensi"),
    ("tab.guide", "Tutorials", "Tutorial"),
    ("search", "Search all topics…", "Cari di semua topik…"),
    ("tour", "\u{f04b}  Start the tour", "\u{f04b}  Mulai tur"),
    ("lang.tip", "Language of Help", "Bahasa Help"),
    ("welcome.title", "Welcome to Neximus Agent Coder", "Selamat datang di Neximus Agent Coder"),
    (
        "welcome.text",
        "Neximus runs your AI coding agents (Claude Code, Codex, Gemini CLI, OpenCode, agy, a shell or your own command) side by side, each in its own folder and terminal, and keeps your servers, containers, virtual machines, databases, Git repositories and notes one click away. Help checks what this machine has, installs what is missing in a terminal inside Neximus, and explains every menu step by step.",
        "Neximus menjalankan agen AI coding Anda (Claude Code, Codex, Gemini CLI, OpenCode, agy, shell atau perintah Anda sendiri) berdampingan, masing-masing dengan folder dan terminalnya sendiri, dan menaruh server, kontainer, mesin virtual, database, repositori Git dan catatan Anda sejauh satu klik. Help memeriksa apa yang ada di mesin ini, memasang yang kurang lewat terminal di dalam Neximus, dan menjelaskan setiap menu langkah demi langkah.",
    ),
    ("welcome.critical", "Critical checks", "Pemeriksaan penting"),
    ("welcome.critical.note", "Neximus needs these to work well. Missing ones can be installed right here (you type your sudo password in the terminal that opens).", "Neximus membutuhkan ini agar berjalan baik. Yang belum ada bisa dipasang di sini (ketik password sudo Anda di terminal yang terbuka)."),
    ("welcome.allgood", "\u{2713} Everything critical is installed.", "\u{2713} Semua yang penting sudah terpasang."),
    ("welcome.missing", "{n} critical item(s) missing.", "{n} item penting belum ada."),
    ("welcome.dontshow", "Don't show again", "Jangan tampilkan lagi"),
    ("welcome.hidden", "The welcome screen will not open by itself any more (it still does while a critical item is missing).", "Layar sambutan tidak akan terbuka sendiri lagi (kecuali ada item penting yang belum terpasang)."),
    ("start.next", "Where to go next", "Langkah berikutnya"),
    ("start.deps", "\u{f0ae}  Check dependencies", "\u{f0ae}  Cek dependensi"),
    ("start.guide", "\u{f02d}  Read the tutorials", "\u{f02d}  Baca tutorial"),
    ("start.first", "\u{f067}  Add your first agent", "\u{f067}  Tambah agen pertama"),
    ("start.trouble", "\u{f0ad}  Troubleshooting", "\u{f0ad}  Mengatasi masalah"),
    ("start.keys", "\u{f11c}  Keyboard shortcuts", "\u{f11c}  Shortcut keyboard"),
    ("start.vps", "\u{f233}  VPS setup", "\u{f233}  Setup VPS"),
    ("deps.title", "What Neximus can use on this machine", "Apa yang bisa dipakai Neximus di mesin ini"),
    ("deps.again", "\u{f021}  Check again", "\u{f021}  Cek lagi"),
    ("deps.checking", "Checking…", "Memeriksa…"),
    ("deps.missing-only", "Only what is missing", "Hanya yang belum ada"),
    ("deps.machine", "This machine: {pretty} · {family} · {manager}", "Mesin ini: {pretty} · {family} · {manager}"),
    ("deps.aur", "AUR helper: {h}", "AUR helper: {h}"),
    ("deps.noaur", "no AUR helper (yay / paru)", "tanpa AUR helper (yay / paru)"),
    ("deps.unknown", "This distro is not one Help knows (Arch, Debian / Ubuntu, Fedora, openSUSE): the package names are shown instead of commands.", "Distro ini belum dikenal Help (Arch, Debian / Ubuntu, Fedora, openSUSE): nama paket ditampilkan sebagai ganti perintah."),
    ("deps.summary", "{ok} found · {missing} missing · {warn} to finish", "{ok} ada · {missing} belum ada · {warn} perlu diselesaikan"),
    ("deps.headless", "Not checked in the headless test.", "Tidak diperiksa saat tes headless."),
    ("dep.ok", "installed", "terpasang"),
    ("dep.missing", "not installed", "belum terpasang"),
    ("dep.missing.service", "not running", "tidak berjalan"),
    ("dep.missing.group", "not in the group", "belum masuk grup"),
    ("dep.relogin", "added: log out and in to apply", "sudah ditambahkan: logout lalu login agar berlaku"),
    ("dep.nokvm", "/dev/kvm does not exist: enable virtualization in the BIOS / UEFI", "/dev/kvm tidak ada: aktifkan virtualisasi di BIOS / UEFI"),
    ("dep.noaccess", "no permission on /dev/kvm", "tidak punya izin ke /dev/kvm"),
    ("dep.unknown", "checking…", "memeriksa…"),
    ("dep.menus", "Used by: {m}", "Dipakai oleh: {m}"),
    ("dep.after", "After installing: {t}", "Setelah dipasang: {t}"),
    ("dep.nocmd", "No install command for this distro. Packages: {p}", "Tidak ada perintah instalasi untuk distro ini. Paket: {p}"),
    ("dep.nocmd.none", "No install command for this distro: install it with your package manager.", "Tidak ada perintah instalasi untuk distro ini: pasang dengan package manager Anda."),
    ("dep.found-at", "Found: {p}", "Ditemukan: {p}"),
    ("dep.lts", "Version: {t}", "Versi: {t}"),
    ("dep.incomplete", "incomplete: platform-tools (adb) is missing", "belum lengkap: platform-tools (adb) belum ada"),
    ("dep.noavd", "installed, but no virtual device (AVD) yet", "terpasang, tetapi belum ada perangkat virtual (AVD)"),
    ("dep.nosdk", "the dotnet host is there, but no SDK", "host dotnet ada, tetapi belum ada SDK"),
    ("dep.wine.incomplete", "Python for Windows is there, but PyInstaller or build-exe is missing", "Python untuk Windows ada, tetapi PyInstaller atau build-exe belum ada"),
    ("dep.select", "Tick it for “Install the selected”", "Centang untuk “Pasang yang dipilih”"),
    ("dep.script", "\u{f121}  Script", "\u{f121}  Skrip"),
    ("dep.script.hide", "\u{f121}  Hide the script", "\u{f121}  Sembunyikan skrip"),
    ("deps.presets", "Tick:", "Centang:"),
    ("deps.clear", "\u{f00d}  Clear", "\u{f00d}  Kosongkan"),
    ("deps.bulk", "\u{f019}  Install the selected ({n})", "\u{f019}  Pasang yang dipilih ({n})"),
    ("deps.bulk.running", "\u{f120}  The installer is running: show it", "\u{f120}  Installer sedang berjalan: lihat"),
    ("deps.ticked", "{p}: {n} item(s) ticked", "{p}: {n} item dicentang"),
    ("deps.ticked.none", "{p}: everything is already installed", "{p}: semuanya sudah terpasang"),
    ("deps.group", "{ok} installed · {missing} missing", "{ok} terpasang · {missing} belum ada"),
    ("deps.dry", "Dry run (NEXIMUS_DEPS_DRY_RUN): installers only print what they would download and run.", "Dry run (NEXIMUS_DEPS_DRY_RUN): installer hanya menampilkan apa yang akan diunduh dan dijalankan."),
    ("ext.title", "{label}: the ticked ones are installed with PHP", "{label}: yang dicentang ikut dipasang bersama PHP"),
    ("ext.title.php", "{label} (\u{2713} = installed, from php -m: {n} of {all})", "{label} (\u{2713} = terpasang, dari php -m: {n} dari {all})"),
    ("ext.add", "\u{f067}  Add extensions ({n})", "\u{f067}  Tambah ekstensi ({n})"),
    ("ext.installed", "installed", "terpasang"),
    ("ext.adds", "Extensions to add: {l}", "Ekstensi yang ditambahkan: {l}"),
    ("plan.title", "Install {n} item(s)", "Pasang {n} item"),
    ("plan.title.ext", "Add PHP extensions", "Tambah ekstensi PHP"),
    ("plan.order", "These steps run in this order, in one terminal inside Neximus:", "Langkah ini berjalan dengan urutan ini, di satu terminal di dalam Neximus:"),
    ("plan.added", "needed by {d}", "dibutuhkan {d}"),
    ("plan.skipped", "Already installed, skipped: {l}", "Sudah terpasang, dilewati: {l}"),
    ("plan.unavailable", "No installer for this distro: {l} (the steps that need it are skipped)", "Tidak ada installer untuk distro ini: {l} (langkah yang membutuhkannya dilewati)"),
    ("plan.unknown", "Unknown items: {l}", "Item tidak dikenal: {l}"),
    ("plan.sudo", "Some steps need root: sudo asks for your password once, at the start, in the terminal.", "Beberapa langkah butuh root: sudo meminta password Anda sekali saja, di awal, di terminal."),
    ("plan.nosudo", "No step needs sudo.", "Tidak ada langkah yang butuh sudo."),
    ("plan.nothing", "Nothing to install.", "Tidak ada yang perlu dipasang."),
    ("plan.after", "A failed step skips only the steps that need it; a summary ends the run, then everything is checked again.", "Langkah yang gagal hanya melewati langkah yang membutuhkannya; ringkasan menutup proses, lalu semuanya diperiksa lagi."),
    ("plan.script", "Show the script", "Lihat skrip"),
    ("plan.cancel", "Cancel", "Batal"),
    ("btn.copy-script", "\u{f0c5}  Copy the script", "\u{f0c5}  Salin skrip"),
    ("inst.title.n", "Installing {n} item(s)", "Memasang {n} item"),
    ("inst.ok.n", "{ok} of {n} item(s) installed \u{2713}", "{ok} dari {n} item terpasang \u{2713}"),
    ("inst.still.n", "Still missing: {l}", "Masih belum ada: {l}"),
    ("btn.install", "\u{f019}  Install", "\u{f019}  Pasang"),
    ("btn.run", "\u{f04b}  Run", "\u{f04b}  Jalankan"),
    ("btn.copy", "\u{f0c5}  Copy", "\u{f0c5}  Salin"),
    ("btn.show", "Show", "Lihat"),
    ("btn.log", "Log", "Log"),
    ("btn.stop", "\u{f04d}  Stop", "\u{f04d}  Stop"),
    ("btn.close", "Close", "Tutup"),
    ("btn.guide", "\u{f02d}  Tutorial", "\u{f02d}  Tutorial"),
    ("copied", "Command copied", "Perintah disalin"),
    ("copied.script", "Script copied", "Skrip disalin"),
    ("inst.title", "Installing {label}", "Memasang {label}"),
    ("inst.note", "Type your password here when sudo asks for it. Everything is checked again when the installer ends.", "Ketik password Anda di sini saat sudo memintanya. Semuanya diperiksa lagi saat installer selesai."),
    ("inst.running", "running…", "berjalan…"),
    ("inst.done", "finished", "selesai"),
    ("inst.failed", "ended with code {code}", "berhenti dengan kode {code}"),
    ("inst.ok", "{label}: installed \u{2713}", "{label}: terpasang \u{2713}"),
    ("inst.still", "{label} is still not found: see the steps after installing.", "{label} masih belum ditemukan: lihat langkah setelah instalasi."),
    ("inst.nobash", "bash was not found.", "bash tidak ditemukan."),
    ("inst.error", "Could not start the installer: {e}", "Installer tidak bisa dijalankan: {e}"),
    ("guide.contents", "Contents", "Daftar isi"),
    ("guide.back", "\u{f060}  Contents", "\u{f060}  Daftar isi"),
    ("guide.results", "{n} result(s) for “{q}”", "{n} hasil untuk “{q}”"),
    ("guide.noresults", "Nothing found for “{q}”.", "Tidak ditemukan untuk “{q}”."),
    ("guide.clear", "Clear the search", "Hapus pencarian"),
    ("guide.notwritten", "This page is not written yet.", "Halaman ini belum ditulis."),
    ("guide.fallback", "This page is not translated yet: it is shown in English.", "Halaman ini belum diterjemahkan: ditampilkan dalam bahasa Inggris."),
    ("guide.fallback.en", "This page is only in Indonesian for now.", "Halaman ini baru tersedia dalam bahasa Indonesia."),
    ("tour.next", "Next  \u{f061}", "Lanjut  \u{f061}"),
    ("tour.back", "\u{f060}  Back", "\u{f060}  Kembali"),
    ("tour.skip", "Skip", "Lewati"),
    ("tour.finish", "Finish", "Selesai"),
    ("tour.step", "Tour {i} / {n}", "Tur {i} / {n}"),
    ("hint.missing", "{label} is not installed", "{label} belum terpasang"),
    ("hint.how", "How to install", "Cara memasang"),
    ("pal.tutorial", "Tutorial: {t}", "Tutorial: {t}"),
    ("pal.install", "Install {label}", "Pasang {label}"),
    ("pal.deps", "Help: check dependencies", "Help: cek dependensi"),
    ("pal.tour", "Help: start the tour", "Help: mulai tur"),
    ("pal.welcome", "Help: welcome screen", "Help: layar sambutan"),
    ("pal.sdk", "Help: Android SDK Manager", "Help: Android SDK Manager"),
    // the Android SDK Manager (src/views/help_sdk.rs, ui/help_sdk.xml)
    ("sdk.open", "\u{f17b}  Android SDK Manager", "\u{f17b}  Android SDK Manager"),
    ("sdk.open.tip", "Install, update and remove SDK platforms, system images, build-tools, NDK, CMake and the other SDK packages", "Pasang, perbarui dan hapus SDK platform, system image, build-tools, NDK, CMake dan paket SDK lainnya"),
    ("sdk.title", "Android SDK Manager", "Android SDK Manager"),
    ("sdk.back", "\u{f060}  Dependencies", "\u{f060}  Dependensi"),
    ("sdk.tab.platforms", "SDK Platforms", "SDK Platforms"),
    ("sdk.tab.tools", "SDK Tools", "SDK Tools"),
    ("sdk.tab.updates", "Updates", "Pembaruan"),
    ("sdk.tab.updates.n", "Updates ({n})", "Pembaruan ({n})"),
    ("sdk.tab.licences", "Licences", "Lisensi"),
    ("sdk.tab.settings", "Settings", "Pengaturan"),
    ("sdk.search", "Search packages…", "Cari paket…"),
    ("sdk.details", "Show package details", "Tampilkan detail paket"),
    ("sdk.hide-obsolete", "Hide obsolete", "Sembunyikan yang usang"),
    ("sdk.reload", "\u{f021}  Reload", "\u{f021}  Muat ulang"),
    ("sdk.reload.tip", "Ask sdkmanager for the packages again (the list is kept for a day)", "Minta daftar paket lagi ke sdkmanager (daftar disimpan sehari)"),
    ("sdk.loading", "Asking sdkmanager…", "Meminta ke sdkmanager…"),
    ("sdk.install-sdk", "\u{f019}  Install the Android SDK", "\u{f019}  Pasang Android SDK"),
    ("sdk.open-settings", "\u{f07c}  SDK location", "\u{f07c}  Lokasi SDK"),
    ("sdk.where", "SDK: {p}", "SDK: {p}"),
    ("sdk.listed", "package list from {t}", "daftar paket dari {t}"),
    ("sdk.listed.none", "installed packages only", "hanya paket yang terpasang"),
    ("sdk.age.now", "just now", "baru saja"),
    ("sdk.age.min", "{n} min ago", "{n} menit lalu"),
    ("sdk.age.h", "{n} h ago", "{n} jam lalu"),
    ("sdk.updates.chip", "{n} update(s)", "{n} pembaruan"),
    ("sdk.api", "API {a}", "API {a}"),
    ("sdk.st.installed", "Installed", "Terpasang"),
    ("sdk.st.not", "Not installed", "Belum terpasang"),
    ("sdk.st.update", "Update: {a} \u{2192} {b}", "Pembaruan: {a} \u{2192} {b}"),
    ("sdk.st.partly", "{n} of {m} installed", "{n} dari {m} terpasang"),
    ("sdk.st.others", "{v} installed", "{v} terpasang"),
    ("sdk.obsolete", "obsolete", "usang"),
    ("sdk.rev", "rev. {r}", "rev. {r}"),
    ("sdk.update-to", "Update to {v}", "Perbarui ke {v}"),
    ("sdk.tick.tip", "Ticked = installed: tick to install, untick to remove", "Dicentang = terpasang: centang untuk memasang, hapus centang untuk menghapus"),
    ("sdk.versions", "{n} versions", "{n} versi"),
    ("sdk.more", "{n} more: search to narrow the list.", "{n} lagi: cari untuk mempersempit daftar."),
    ("sdk.none", "No package matches.", "Tidak ada paket yang cocok."),
    ("sdk.empty", "No package is known yet: Reload asks sdkmanager.", "Belum ada paket yang diketahui: Muat ulang meminta ke sdkmanager."),
    ("sdk.bar.install", "{n} to install (~{s})", "{n} akan dipasang (~{s})"),
    ("sdk.bar.remove", "{m} to remove (frees {f})", "{m} akan dihapus (membebaskan {f})"),
    ("sdk.bar.none", "Tick packages to install, untick installed ones to remove.", "Centang paket untuk memasang, hapus centang paket terpasang untuk menghapus."),
    ("sdk.reset", "Reset", "Reset"),
    ("sdk.apply", "\u{f00c}  Apply", "\u{f00c}  Terapkan"),
    ("sdk.update-all", "\u{f021}  Update all ({n})", "\u{f021}  Perbarui semua ({n})"),
    ("sdk.tick-all", "Tick all", "Centang semua"),
    ("sdk.uptodate", "\u{2713} Everything installed is up to date.", "\u{2713} Semua yang terpasang sudah versi terbaru."),
    ("sdk.updates.note", "Tick the packages to update, then Apply, or update all of them at once.", "Centang paket yang ingin diperbarui lalu Terapkan, atau perbarui semuanya sekaligus."),
    ("sdk.lic.accepted", "accepted", "diterima"),
    ("sdk.lic.pending", "not accepted yet", "belum diterima"),
    ("sdk.lic.text", "Show the text", "Lihat teks"),
    ("sdk.lic.notext", "The text is not known yet: sdkmanager shows it when a package that needs it is installed.", "Teksnya belum diketahui: sdkmanager menampilkannya saat paket yang membutuhkannya dipasang."),
    ("sdk.lic.accept-all", "\u{f00c}  Accept all licences", "\u{f00c}  Terima semua lisensi"),
    ("sdk.lic.note", "A package installs only once its licence is accepted: Apply asks for the ones it needs.", "Paket hanya bisa dipasang setelah lisensinya diterima: Terapkan menanyakan lisensi yang dibutuhkan."),
    ("sdk.lic.used", "used by {n} package(s)", "dipakai {n} paket"),
    ("sdk.lic.none", "No licence is known yet.", "Belum ada lisensi yang diketahui."),
    ("sdk.lic.all-ok", "\u{2713} Every licence is accepted.", "\u{2713} Semua lisensi sudah diterima."),
    ("sdk.plan.title", "Apply changes to the Android SDK", "Terapkan perubahan ke Android SDK"),
    ("sdk.plan.update-title", "Update the Android SDK", "Perbarui Android SDK"),
    ("sdk.plan.lic-title", "Accept the Android SDK licences", "Terima lisensi Android SDK"),
    ("sdk.plan.install", "Install ({n})", "Dipasang ({n})"),
    ("sdk.plan.also", "Also installed, needed by the ones above ({n})", "Ikut dipasang, dibutuhkan paket di atas ({n})"),
    ("sdk.plan.remove", "Remove ({n})", "Dihapus ({n})"),
    ("sdk.plan.download", "Download: {s}", "Unduhan: {s}"),
    ("sdk.plan.unknown", "{n} package(s) of unknown size", "{n} paket tanpa info ukuran"),
    ("sdk.plan.frees", "Frees: {s}", "Membebaskan: {s}"),
    ("sdk.plan.licences", "These licences must be accepted first:", "Lisensi ini harus diterima dulu:"),
    ("sdk.plan.accept", "I accept these licence terms", "Saya menerima ketentuan lisensi ini"),
    ("sdk.plan.job", "sdkmanager does it as one job: its progress and Cancel are shown above the list.", "sdkmanager menjalankannya sebagai satu job: progres dan tombol Batal tampil di atas daftar."),
    ("sdk.job.done", "{t}: done", "{t}: selesai"),
    ("sdk.job.cancelled", "{t}: cancelled", "{t}: dibatalkan"),
    ("sdk.job.close", "Close", "Tutup"),
    ("sdk.set.path", "SDK location", "Lokasi SDK"),
    ("sdk.set.path.hint", "Empty: $ANDROID_HOME, $ANDROID_SDK_ROOT or ~/Android/Sdk. In use now: {p}", "Kosong: $ANDROID_HOME, $ANDROID_SDK_ROOT atau ~/Android/Sdk. Yang dipakai sekarang: {p}"),
    ("sdk.set.choose", "\u{f07c}  Choose…", "\u{f07c}  Pilih…"),
    ("sdk.set.channel", "Update channel", "Kanal pembaruan"),
    ("sdk.set.channel.hint", "Beta, Dev and Canary also offer preview packages.", "Beta, Dev dan Canary juga menawarkan paket pratinjau."),
    ("sdk.set.proxy", "Proxy", "Proxy"),
    ("sdk.set.proxy.none", "No proxy", "Tanpa proxy"),
    ("sdk.set.host", "Host", "Host"),
    ("sdk.set.port", "Port", "Port"),
    ("sdk.set.nohttps", "Download over plain HTTP (no HTTPS)", "Unduh lewat HTTP biasa (tanpa HTTPS)"),
    ("sdk.set.save", "\u{f0c7}  Save", "\u{f0c7}  Simpan"),
    ("sdk.set.saved", "SDK Manager settings saved", "Pengaturan SDK Manager disimpan"),
    ("sdk.set.badport", "The port is a number from 1 to 65535.", "Port berupa angka dari 1 sampai 65535."),
    ("sdk.set.nofolder", "The folder of the SDK location does not exist.", "Folder lokasi SDK tidak ada."),
    ("sdk.set.pick", "Android SDK location", "Lokasi Android SDK"),
];

pub fn t(lang: &str, key: &str) -> &'static str {
    match TEXTS.iter().find(|x| x.0 == key) {
        Some((_, en, id)) => {
            if lang == "id" {
                id
            } else {
                en
            }
        }
        None => "",
    }
}

/// `text` with each `{name}` replaced.
pub fn fill(text: &str, values: &[(&str, &str)]) -> String {
    let mut s = text.to_string();
    for (k, v) in values {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

pub struct TourStep {
    /// the menu shown during the step
    pub view: &'static str,
    pub title: [&'static str; 2],
    pub text: [&'static str; 2],
}

pub const TOUR: &[TourStep] = &[
    TourStep {
        view: "agents",
        title: ["The rail", "Rail menu"],
        text: [
            "On the left is the **rail**: one icon per menu, grouped (Agents, Remote, Containers, Dev, System). Rest the pointer on it to read the names, or click the pin to keep it open. Right-click a menu to hide it or move it; right-click the logo to show hidden menus again. Help, the theme and Settings are at the bottom.",
            "Di kiri ada **rail**: satu ikon per menu, dikelompokkan (Agents, Remote, Containers, Dev, System). Arahkan pointer ke rail untuk membaca namanya, atau klik pin agar tetap terbuka. Klik kanan menu untuk menyembunyikan atau memindahkannya; klik kanan logo untuk menampilkan lagi menu yang disembunyikan. Help, tema dan Settings ada di bawah.",
        ],
    },
    TourStep {
        view: "agents",
        title: ["Workspace and agents", "Workspace dan agen"],
        text: [
            "The **Workspace** shows your agents, with their list on the right and counters in the top bar (running, working, your turn). **+ Add agent** (top right) creates one: a name, a folder and a CLI (Claude Code, Codex, Gemini CLI, OpenCode, agy, a shell or your own command).",
            "**Workspace** menampilkan agen Anda, dengan daftarnya di kanan dan penghitung di bar atas (running, working, your turn). **+ Add agent** (kanan atas) membuat agen baru: nama, folder dan CLI (Claude Code, Codex, Gemini CLI, OpenCode, agy, shell atau perintah Anda sendiri).",
        ],
    },
    TourStep {
        view: "agents",
        title: ["The agent window", "Jendela agen"],
        text: [
            "Click an agent to open its **window**: its CLI in a terminal, the files and an editor, terminal tabs, todos, notes, Git and **Review changes**. Right-click an agent for more: a parallel agent in a git worktree, its history and recordings, VS Code, a pop-out window.",
            "Klik sebuah agen untuk membuka **jendelanya**: CLI di terminal, file dan editor, tab terminal, todo, catatan, Git dan **Review changes**. Klik kanan agen untuk pilihan lain: agen paralel di git worktree, riwayat dan rekaman, VS Code, jendela pop-out.",
        ],
    },
    TourStep {
        view: "konsole",
        title: ["Terminal tabs: Konsole", "Tab terminal: Konsole"],
        text: [
            "**Konsole** is a terminal with tabs and split panes for any program: shells, language REPLs, database clients, btop, lazygit… `Ctrl+Shift+T` opens a tab, `Ctrl+Shift+D` splits, `Ctrl+Shift+C` / `Ctrl+Shift+V` copy and paste.",
            "**Konsole** adalah terminal dengan tab dan panel terbagi untuk program apa saja: shell, REPL bahasa, klien database, btop, lazygit… `Ctrl+Shift+T` membuka tab, `Ctrl+Shift+D` membagi panel, `Ctrl+Shift+C` / `Ctrl+Shift+V` untuk salin dan tempel.",
        ],
    },
    TourStep {
        view: "agents",
        title: ["The command palette", "Command palette"],
        text: [
            "`Ctrl+K` (or **Search…** in the top bar) finds any menu, agent or action: start or stop an agent, open its todos, install a dependency, open a tutorial. Bind `neximus --palette` to a desktop hotkey to open it from anywhere ([how](action:help.open:tutorial:hotkey)).",
            "`Ctrl+K` (atau **Search…** di bar atas) mencari menu, agen atau aksi apa pun: menyalakan atau mematikan agen, membuka todo, memasang dependensi, membuka tutorial. Pasang `neximus --palette` ke hotkey desktop agar bisa dibuka dari mana saja ([caranya](action:help.open:tutorial:hotkey)).",
        ],
    },
    TourStep {
        view: "agents",
        title: ["Tray, notifications, agents that keep running", "Tray, notifikasi, agen yang tetap berjalan"],
        text: [
            "Closing the window keeps Neximus in the **tray**: its icon lists the agents that work or wait for you, and an agent that waits for your answer raises a **notification**. The agents' CLIs keep running even when Neximus is closed, and come back as they were when you open it again.",
            "Menutup jendela membuat Neximus tetap di **tray**: ikonnya menampilkan agen yang bekerja atau menunggu Anda, dan agen yang menunggu jawaban memunculkan **notifikasi**. CLI agen tetap berjalan walau Neximus ditutup, dan kembali seperti semula saat dibuka lagi.",
        ],
    },
    TourStep {
        view: "settings",
        title: ["Settings", "Settings"],
        text: [
            "**Settings** installs and updates the agent CLIs, sets the theme, the terminal colours, font and prompt, the desktop terminal, remembers the sudo password for this session, and backs up or restores all your data. **Quit** (at the bottom) stops everything.",
            "**Settings** memasang dan memperbarui CLI agen, mengatur tema, warna, font dan prompt terminal, terminal desktop, menyimpan password sudo untuk sesi ini, dan membuat atau memulihkan backup semua data. **Quit** (di bawah) menghentikan semuanya.",
        ],
    },
    TourStep {
        view: "help",
        title: ["Help", "Help"],
        text: [
            "**Help** (the **?** at the bottom of the rail) checks what this machine has and installs what is missing, with step-by-step tutorials for every menu, troubleshooting and all the shortcuts. Search at the top; **ID / EN** switches the language. Have fun!",
            "**Help** (tanda **?** di bawah rail) memeriksa isi mesin ini dan memasang yang kurang, dengan tutorial langkah demi langkah untuk setiap menu, cara mengatasi masalah dan semua shortcut. Cari di bagian atas; **ID / EN** mengganti bahasa. Selamat mencoba!",
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        assert_eq!(t("id", "tab.start"), "Mulai");
        assert_eq!(t("en", "tab.start"), "Start");
        assert_eq!(fill(t("en", "welcome.missing"), &[("n", "2")]), "2 critical item(s) missing.");
        let mut keys: Vec<&str> = TEXTS.iter().map(|x| x.0).collect();
        keys.sort();
        let n = keys.len();
        keys.dedup();
        assert_eq!(n, keys.len());
        assert!((6..=8).contains(&TOUR.len()));
        for s in TOUR {
            assert!(crate::VIEWS.iter().any(|v| v.0 == s.view));
        }
    }
}
