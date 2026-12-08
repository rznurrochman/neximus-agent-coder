# Pemecahan masalah

Yang harus dilakukan saat Neximus tidak mau jalan, jendelanya kosong, CLI agen tidak ditemukan, sudo terus diminta, atau password tidak terbuka, ditambah lokasi data dan log serta cara melaporkan bug.

## Neximus tidak mau jalan, atau jendelanya hitam atau kosong

Neximus menggambar jendelanya dengan Vulkan. Ia butuh Vulkan loader dan driver Vulkan untuk kartu grafis Anda. Kalau
belum ada, menjalankannya dari terminal mencetak:

```text
neximus: Raven could not start (is a Vulkan driver installed?)
```

### 1. Periksa Vulkan

1. Pasang `vulkaninfo` (paket `vulkan-tools` di Arch, Debian/Ubuntu, Fedora, dan openSUSE).
2. Jalankan:

```bash
vulkaninfo --summary
```

   *Yang terlihat:* bagian *Devices* dengan kartu grafis Anda (misalnya *AMD Radeon ...*, *Intel ...*, *NVIDIA ...*).
   *Kalau gagal:* error seperti *Cannot create Vulkan instance* atau *ERROR_INCOMPATIBLE_DRIVER*, atau hanya
   *llvmpipe*, berarti driver untuk kartu Anda belum terpasang. Lanjut ke langkah 2.

Pemeriksa dependensi menampilkan perintah yang tepat untuk sistem Anda: [Vulkan loader](action:help.open:dep:vulkan)
dan [Driver Vulkan](action:help.open:dep:vulkan-driver).

### 2. Pasang drivernya

**Arch, CachyOS, Manjaro** (pilih sesuai kartu Anda):

```bash
sudo pacman -S vulkan-icd-loader vulkan-radeon     # AMD
sudo pacman -S vulkan-icd-loader vulkan-intel      # Intel
sudo pacman -S vulkan-icd-loader nvidia-utils      # NVIDIA (driver proprietary)
```

**Debian, Ubuntu, Mint, Pop!_OS** (AMD dan Intel):

```bash
sudo apt install libvulkan1 mesa-vulkan-drivers
```

**Fedora** (AMD dan Intel):

```bash
sudo dnf install vulkan-loader mesa-vulkan-drivers
```

**openSUSE** (AMD dan Intel):

```bash
sudo zypper install libvulkan1 libvulkan_radeon libvulkan_intel
```

**NVIDIA** di Debian, Ubuntu, Fedora, atau openSUSE: pasang driver NVIDIA dari distribusi Anda (di Ubuntu, misalnya,
lewat *Software & Updates > Additional Drivers*). Driver itu membawa driver Vulkan-nya sendiri.

**Di virtual machine** tanpa kartu grafis: driver Vulkan software dari Mesa bisa dipakai (lebih lambat). Arch:
`vulkan-swrast`; Debian, Ubuntu, dan Fedora: sudah termasuk di `mesa-vulkan-drivers`.

3. Logout lalu login lagi (atau reboot setelah memasang driver NVIDIA baru), lalu jalankan Neximus.

## Wayland atau X11

Neximus membuka jendela Wayland native di sesi Wayland, dan jendela X11 di tempat lain. Di desktop yang tidak
menggambar title bar untuk aplikasi Wayland (GNOME) dan tanpa `libdecor`, Neximus memakai X11 (XWayland) supaya
jendelanya tetap punya title bar.

Untuk memilih sendiri, jalankan dengan `RAVEN_WINDOW_SYSTEM`:

```bash
RAVEN_WINDOW_SYSTEM=x11 ~/.local/bin/neximus.AppImage       # X11 / XWayland
RAVEN_WINDOW_SYSTEM=wayland ~/.local/bin/neximus.AppImage   # Wayland, meskipun tanpa title bar
```

Coba `x11` kalau jendelanya kosong, berkedip, tanpa title bar, atau input keyboard aneh di Wayland. Wayland butuh
`libwayland-client` dan `libxkbcommon`, yang sudah ada di setiap desktop Wayland.

Agar pilihannya tetap, taruh variabel itu di baris `Exec=` file `.desktop` Anda:
`Exec=env RAVEN_WINDOW_SYSTEM=x11 /home/anda/.local/bin/neximus.AppImage`

## Masalah teks atau font terminal

- **Kotak kosong menggantikan simbol** di terminal (misalnya di Claude Code): font terminal bawaan tidak punya simbol
  itu, dan tidak ditemukan font simbol sistem. Neximus mencari *Noto Sans Symbols 2*, *Noto Sans Symbols*, dan
  *DejaVu Sans*. Periksa:

```bash
fc-match "Noto Sans Symbols 2"
fc-match "DejaVu Sans"
```

  Kalau jawabannya menyebut font lain, pasang salah satunya:

```bash
sudo pacman -S noto-fonts ttf-dejavu             # Arch, CachyOS, Manjaro
sudo apt install fonts-noto-core fonts-dejavu-core   # Debian, Ubuntu, Mint, Pop!_OS
sudo dnf install google-noto-sans-symbols-2-fonts dejavu-sans-fonts   # Fedora
sudo zypper install dejavu-fonts                 # openSUSE
```

  Lalu jalankan ulang Neximus.
- **Font yang saya pilih tidak dipakai** di terminal: untuk sementara terminal native selalu memakai JetBrains Mono
  bawaan. Lihat [Tema](action:help.open:tutorial:themes).
- **Ikon rusak di terminal desktop** (yang dibuka tombol Terminal): pasang Nerd Font di sana
  ([Tema](action:help.open:tutorial:themes)). `fc-match` dan `fc-cache` datang bersama
  [fontconfig](action:help.open:dep:fontconfig).

## Docker: permission denied pada /var/run/docker.sock

User Anda tidak boleh membuka socket Docker. Neximus lalu menjangkaunya lewat sudo dan meminta password Anda; itu
berfungsi, tetapi diminta lagi setiap kali Neximus dijalankan. Untuk memperbaikinya seterusnya, tambahkan user Anda ke
grup `docker`:

```bash
sudo usermod -aG docker $USER
```

Lalu logout dan login lagi (atau reboot). Periksa dengan `docker ps` di terminal baru.
[Grup docker](action:help.open:dep:docker-group) · [Service Docker](action:help.open:dep:docker-service)

*Kalau gagal:* *Cannot connect to the Docker daemon* berarti service-nya tidak berjalan:
`sudo systemctl enable --now docker`.

Di server SSH, user SSH juga harus ada di grup `docker` server itu dengan cara yang sama.

## Permintaan sudo

Menu yang butuh root di komputer ini (Services, Cron Jobs, Firewall, Files sebagai root, Docker) meminta password sudo
Anda saat membutuhkannya.

- Neximus memeriksanya sekali dan menyimpannya **hanya di memori**. Password itu tidak pernah ditulis ke disk. Menutup
  Neximus melupakannya.
- **Settings > sudo** menunjukkan apakah password sudah diketahui. **Type it now** memberikannya lebih dulu;
  **Forget it** membuangnya. [Buka Settings](action:nav.settings)
- Di server SSH, Neximus memakai password server yang tersimpan untuk sudo, atau memintanya; password yang diketik di
  sana disimpan sampai koneksi diputus.
- Kartu **sudo** disembunyikan kalau Anda menjalankan Neximus sebagai root atau kalau `sudo` tidak terpasang
  ([Pasang sudo](action:help.open:dep:sudo)).

*Kalau gagal:* *sudo did not accept the password of ...*: password-nya salah, atau user Anda tidak boleh memakai sudo
(tidak ada di grup `wheel` atau `sudo`).

## Agen tidak mau jalan, atau CLI-nya "not found"

Neximus mencari CLI agen seperti **login shell**: ia menjalankan `bash -l` dan menanyakan di mana `claude`, `codex`,
`gemini`, ... berada. Terminal agen juga login shell. Jadi CLI harus ada di `PATH` yang diatur file login Anda.

1. Periksa apa yang ditemukan login shell:

```bash
bash -lc 'command -v claude codex gemini opencode agy node'
```

   *Yang terlihat:* path lengkap untuk setiap CLI yang Anda pasang.
2. Kalau ada yang tidak muncul, tambahkan foldernya ke `PATH` di `~/.profile` (atau `~/.bash_profile` kalau Anda
   punya). Misalnya:

```bash
# ~/.profile
export PATH="$HOME/.local/bin:$PATH"
export NVM_DIR="$HOME/.nvm"
[ -s "$NVM_DIR/nvm.sh" ] && . "$NVM_DIR/nvm.sh"
```

   Baris yang hanya ada di `~/.bashrc` sering dilewati: banyak file `~/.bashrc` langsung berhenti kalau shell-nya
   tidak interaktif. Baris di `config.fish` milik fish tidak dibaca oleh bash.
3. Buka **Settings > Agent CLIs** lalu klik **Check again**.
   *Yang terlihat:* path dan versi setiap CLI.
4. Jalankan agennya lagi.

Pesan lain:

- *Bash was not found on this machine. Choose another shell in Settings or on the agent.*: shell yang dipilih di
  **Settings > Shell** (atau di agen) tidak terpasang. Pilih yang lain.
- CLI jalan lalu meminta login: login sekali di terminalnya ([Login agen](action:help.open:tutorial:agent-logins)).

## Password tersimpan tidak terbuka: neximus --check-secrets

Password tersimpan dienkripsi dengan kunci `~/.config/neximus/secret.key`. Untuk memeriksa berapa yang bisa dibuka
dengan kunci ini, jalankan AppImage dengan `--check-secrets` (bisa dipakai saat Neximus sedang berjalan):

```bash
~/.local/bin/neximus.AppImage --check-secrets
```

Yang dicetak hanya jumlah, tidak pernah password-nya:

```text
secrets: 12 opened, 0 not
```

- *opened*: password yang bisa didekripsi kunci ini.
- *not*: password yang dienkripsi dengan `secret.key` **lain**: data disalin dari komputer lain atau user lain tanpa
  kuncinya, atau file kuncinya diganti. Menu-menu lalu menampilkan *The saved password could not be decrypted here*.

Untuk memperbaiki *not*: kembalikan `secret.key` yang asli (dari komputer lama atau salinannya), atau ketik ulang
password itu di dialog server dan koneksi, atau pulihkan backup yang dibuat dengan passphrase
([Backup dan restore](action:help.open:tutorial:backup)).

## Daemon terminal (agen yang tetap berjalan)

Agen tetap berjalan saat jendela Neximus ditutup, bahkan saat Neximus ditutup sepenuhnya. CLI-nya berjalan di proses
latar belakang kecil, `neximus --pty-daemon`, yang dijalankan Neximus sendiri. Saat Neximus dibuka lagi, setiap
terminal tampil seperti sebelumnya ([Agen tetap berjalan](action:help.open:tutorial:keep-running)).

Lihat apakah daemon berjalan:

```bash
pgrep -af -- --pty-daemon
```

**Menghentikannya dengan rapi:** matikan setiap agen di Workspace, lalu tutup Neximus. Daemon berhenti sendiri kira-kira
dua menit setelah tidak ada yang berjalan di dalamnya dan tidak ada jendela Neximus yang tersambung.

**Menghentikannya seketika** (ini juga mengakhiri setiap CLI agen yang masih berjalan di dalamnya, tanpa menyimpan
pekerjaannya):

```bash
pkill -f -- --pty-daemon
```

**Mematikan fiturnya:** pengaturan `keepAgentsRunning` (bawaan aktif) belum punya sakelar di jendela. Kalau dimatikan,
agen berjalan di dalam Neximus dan berhenti saat Neximus ditutup. Tutup Neximus dulu, lalu:

```bash
sqlite3 ~/.local/share/neximus/neximus.db "INSERT OR REPLACE INTO settings (key, value) VALUES ('keepAgentsRunning', 'false');"
```

Pakai `'true'` untuk menyalakannya lagi. `sqlite3` ada di paket `sqlite` (Arch, Fedora) atau `sqlite3` (Debian,
Ubuntu, openSUSE).

## Mengatur ulang rail menu dan tata letak jendela

**Rail** (bilah menu di kiri): klik kanan logo Neximus di bagian atasnya.

- **Reset order and hidden menus** memunculkan lagi semua menu yang disembunyikan, dengan urutan aslinya.
- **Show ...** memunculkan lagi satu menu yang disembunyikan.
- **Pin the menu open** / **Unpin the menu** menahan rail tetap terbuka dengan labelnya, atau membiarkannya bergeser.

Klik kanan sebuah menu untuk **Move up**, **Move down**, dan **Hide this menu**. Pilihan-pilihan ini adalah pengaturan
`nativeRail`.

**Tata letak jendela** (ukuran jendela dan terminal agen mana yang dilepas ke jendela sendiri) disimpan setiap beberapa
detik sebagai pengaturan `nativeLayout`, dan dipulihkan saat Neximus dijalankan lagi. Untuk mengubahnya, ubah ukuran
jendela dan tutup jendela pop-out; tata letak baru tersimpan sendiri.

Untuk mengatur ulang sepenuhnya (misalnya kalau jendela selalu terbuka terlalu besar, atau selalu membuka jendela
pop-out yang tidak Anda inginkan):

1. Tutup Neximus (**Settings > Quit Neximus**). Tata letak disimpan selama Neximus berjalan, jadi harus ditutup.
2. Jalankan:

```bash
sqlite3 ~/.local/share/neximus/neximus.db "DELETE FROM settings WHERE key = 'nativeLayout';"
```

3. Jalankan Neximus. Jendelanya terbuka dengan ukuran bawaan dan tanpa jendela pop-out.

Perintah yang sama dengan `'nativeRail'` mengatur ulang rail, termasuk pin-nya.

## Lokasi data

| Apa | Di mana |
|---|---|
| Semua yang disimpan (agen, server, flow, catatan, pengaturan, ...) | `~/.local/share/neximus/neximus.db` |
| Riwayat Monitor | `~/.local/share/neximus/monitor.db` |
| Rekaman agen (asciicast v2) | `~/.local/share/neximus/recordings/` |
| Plugin | `~/.local/share/neximus/plugins/` |
| Lampiran catatan, script SQL | `~/.local/share/neximus/notes/`, `~/.local/share/neximus/sql/` |
| Salinan sebelum restore | `~/.local/share/neximus/neximus.db.before-restore-<waktu>` |
| Kunci password tersimpan | `~/.config/neximus/secret.key` |

- `XDG_DATA_HOME` dan `XDG_CONFIG_HOME` memindahkan folder-folder ini, seperti biasa.
- `NEXIMUS_DATA` menyebut sebuah file (`/folder/lain/state.json`); foldernya menjadi folder data. Setiap folder data
  adalah Neximus tersendiri: `NEXIMUS_DATA=/tmp/nx/state.json ~/.local/bin/neximus.AppImage` menjalankan satu Neximus
  terpisah yang masih kosong.
- `NEXIMUS_KEY_FILE` menyebut file kunci lain.

Aplikasi Electron memakai file yang sama. Jangan jalankan keduanya bersamaan.

## Log

Neximus tidak menulis file log. Masalah dicetak ke standard error (baris yang diawali `neximus:` atau `raven:`).
Untuk melihatnya, jalankan dari terminal:

1. Tutup Neximus dulu (**Settings > Quit Neximus**). Hanya satu Neximus yang berjalan per user: selama satu berjalan,
   menjalankan yang kedua hanya membawa yang pertama ke depan dan tidak mencetak apa pun.
2. Jalankan dari terminal dan simpan salinan output-nya:

```bash
~/.local/bin/neximus.AppImage 2>&1 | tee ~/neximus.log
```

3. Lakukan langkah yang bermasalah, lalu tutup Neximus. File `~/neximus.log` berisi pesan-pesannya.

## Melaporkan bug

Neximus Agent Coder dibuat oleh **rznurrochman** di GitHub: https://github.com/rznurrochman (juga di **Settings > About >
GitHub profile**). Cari repository proyeknya di sana dan buka issue.

Sertakan:

- versinya (**Settings > About**, misalnya *Neximus Agent Coder v0.3.0*);
- distribusi dan desktop Anda, serta apakah sesinya Wayland atau X11: `echo $XDG_SESSION_TYPE`;
- kartu grafis Anda dan output `vulkaninfo --summary` untuk masalah jendela;
- apa yang Anda lakukan, apa yang Anda harapkan, dan apa yang terjadi, langkah demi langkah;
- log-nya (lihat di atas), dan untuk masalah password, output `--check-secrets`.

Sebelum mengirim log, baca dan hapus yang bersifat pribadi: nama server, nama user, path, token. Jangan pernah mengirim
`secret.key`, `neximus.db`, atau file backup.
