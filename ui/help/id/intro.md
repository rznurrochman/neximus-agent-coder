# Selamat datang di Neximus

Neximus Agent Coder adalah aplikasi desktop Linux untuk agen AI coding, terminal, server, container, dan database.

## Apa itu Neximus

Neximus menjalankan CLI AI coding (Claude Code, Codex CLI, Gemini CLI, OpenCode, agy, shell biasa, atau perintah Anda
sendiri) di komputer Anda sendiri. Setiap **agen** adalah sebuah folder proyek beserta CLI yang bekerja di dalamnya.
Sekilas Anda bisa melihat agen mana yang sedang bekerja, mana yang menunggu jawaban Anda, dan mana yang sudah
berhenti. Terminal langsung, file, editor, todo, catatan, dan Git setiap agen terbuka dalam satu jendela.

Selain agen, Neximus juga mengelola server SSH, file, Docker dan Podman, repositori Git, database, service systemd,
cron job, firewall, reverse proxy, dan website.

Neximus adalah satu aplikasi native (Rust), dikemas dalam satu AppImage berukuran beberapa megabyte. Aplikasi ini
butuh driver Vulkan untuk menggambar jendelanya.

## Rail

Rail adalah kolom ikon di sebelah kiri. Lebarnya 64 px; letakkan pointer di atasnya dan rail akan melebar dengan nama
setiap menu. Menunya dikelompokkan:

### Agents

- **Workspace**: agen Anda sebagai kartu dan sebagai jaringan langsung, jendela setiap agen, penghitung (running,
  working, your turn), dan pemakaian token. [Buka Workspace](action:nav.agents)
- **Konsole**: terminal tanpa agen: shell, CLI agen, REPL, dan perintah Anda sendiri, dalam tab dan panel terbagi.
  [Buka Konsole](action:nav.konsole)
- **Accounts**: beberapa login untuk setiap CLI agen, dan pergantian otomatis saat batas pemakaian tercapai.
  [Buka Accounts](action:nav.accounts)
- **Notes**: semua catatan (catatan global dan catatan setiap agen) dengan editor Markdown dan pratinjau.
  [Buka Notes](action:nav.notes)

### Remote

- **SSH**: server tersimpan dan sesi terminalnya dalam tab. [Buka SSH](action:nav.ssh)
- **SSH Keys**: isi `~/.ssh` Anda: pasangan kunci, `authorized_keys`, `known_hosts`, dan `config`.
  [Buka SSH Keys](action:nav.keys)
- **Files**: pengelola file dua panel, komputer ini di kiri dan server (SFTP, FTP, FTPS) di kanan.
  [Buka Files](action:nav.files)

### Containers

- **Docker** dan **Podman**: container, image, volume, terminal, log, dan file, di komputer ini atau di server
  tersimpan. [Buka Docker](action:nav.docker) · [Buka Podman](action:nav.podman)
- **VMs**: mesin virtual. [Buka VMs](action:nav.vms)
- **Kubernetes**: sedang dibangun ulang di aplikasi native.

### Dev

- **Git**: repositori seperti GitKraken: grafik commit, branch, perubahan, diff, riwayat, dan blame.
  [Buka Git](action:nav.git)
- **Publish**: flow (build, deploy, rilis) yang digambar sebagai grafik node, dengan run dan riwayatnya.
  [Buka Publish](action:nav.publish)
- **SQL**: koneksi database, navigator, editor SQL, tabel, dan diagram ER. [Buka SQL](action:nav.sql)
- **Tools**: port dan proses, tugas proyek (test, build), klien HTTP, dan pengelola `.env`.
  [Buka Tools](action:nav.tools)
- **API**: request dan koleksi seperti Postman, environment, tes, mock server, penangkap webhook, dan uji beban.
  [Buka API](action:nav.api)
- **Code**: cari dan ganti di proyek, diff dan merge, snippet, dan language server di editor.
  [Buka Code](action:nav.code)
- **DevToys**: konverter, encoder, generator, penguji, alat jaringan, dan pencatat waktu.
  [Buka DevToys](action:nav.devtoys)
- **Redis & Mongo**, **Debug**, dan **Quality**: sedang dibangun ulang di aplikasi native.

### System

- **Services**: service dan timer systemd di komputer ini atau di server. [Buka Services](action:nav.services)
- **Cron Jobs**: crontab dan `/etc/cron.d`, dengan pembuat jadwal. [Buka Cron Jobs](action:nav.cron)
- **Firewall**: ufw, firewalld, atau iptables, dengan jaring pengaman. [Buka Firewall](action:nav.firewall)
- **Proxy**: host reverse proxy di nginx atau Nginx Proxy Manager. [Buka Proxy](action:nav.proxy)
- **Sites**: website statis dan PHP dengan rilis dan rollback. [Buka Sites](action:nav.sites)
- **Monitor**: CPU, memori, disk, GPU, jaringan, dan proses komputer ini dan server Anda, dengan alert.
  [Buka Monitor](action:nav.monitor)

### Di bagian bawah

- **Help**: tutorial ini dan pemeriksa dependensi.
- **Theme**: berganti antara Light, Dark, dan System.
- **Settings**: shell, terminal, Agent CLIs, sudo, backup, dan Quit. [Buka Settings](action:nav.settings)
- Bilah paling bawah menunjukkan CPU dan memori komputer ini.

### Mengatur rail

- Klik logo **NEXIMUS** untuk kembali ke Workspace.
- Klik kanan sebuah menu: **Move up**, **Move down**, atau **Hide this menu**.
- Klik kanan logo: **Pin the menu open**, **Show** untuk menu yang disembunyikan, atau
  **Reset order and hidden menus**.
- Badge kecil di samping menu menunjukkan jumlah, misalnya agen yang bekerja atau menunggu Anda.

## Bilah atas

- Judul menu yang sedang terbuka, dan selama jendela agen terbuka, `Workspace › nama agen`.
- **Search…  Ctrl+K** membuka command palette. Lihat [Command palette](action:help.open:tutorial:palette).
- Tombol utama menu, misalnya **+ Add agent** di Workspace atau **+ Add server** di SSH.

## Mulai dari mana

1. Pasang Neximus dan tambahkan ke menu aplikasi:
   [Memasang AppImage](action:help.open:tutorial:install-appimage).
2. Pindah dari versi Electron? Baca dulu [Pindah dari aplikasi Electron](action:help.open:tutorial:migrate-electron):
   keduanya memakai data yang sama.
3. Periksa apa yang ada di komputer ini: [driver Vulkan](action:help.open:dep:vulkan-driver),
   [Git](action:help.open:dep:git), [Node.js dan npm](action:help.open:dep:node) (untuk Codex CLI dan Gemini CLI),
   dan [terminal desktop](action:help.open:dep:terminal).
4. Pasang sebuah CLI agen, misalnya [Claude Code](action:help.open:dep:claude), [Codex CLI](action:help.open:dep:codex),
   [Gemini CLI](action:help.open:dep:gemini), [OpenCode](action:help.open:dep:opencode), atau [agy](action:help.open:dep:agy).
5. Login ke CLI tersebut: [Login ke CLI agen](action:help.open:tutorial:agent-logins).
6. Tambahkan agen pertama Anda: [Agen pertama Anda](action:help.open:tutorial:first-agent).
7. Pelajari jendela agen: [Jendela agen](action:help.open:tutorial:agent-window).

### Lebih lanjut tentang agen

- [Beberapa akun per CLI](action:help.open:tutorial:accounts)
- [Agen tetap berjalan saat Neximus ditutup](action:help.open:tutorial:keep-running)
- [Ikon tray dan notifikasi](action:help.open:tutorial:tray)
- [Command palette](action:help.open:tutorial:palette)
- [Hotkey global](action:help.open:tutorial:hotkey)
- [Virtual pet](action:help.open:tutorial:pet)

### Kalau ada yang tidak berfungsi

- [Pemecahan masalah](action:help.open:tutorial:troubleshooting)
- [Tanya jawab](action:help.open:tutorial:faq)
- [Pintasan keyboard](action:help.open:tutorial:shortcuts)
