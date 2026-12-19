# Memasang Neximus Agent Coder lewat skrip

Panduan ini membahas dua skrip pemasangan:

- **Desktop (AppImage):** `scripts/install.sh`. Memasang untuk akun Anda sendiri, tanpa sudo.
- **Server (versi web, systemd):** `install.sh` di dalam paket server. Memasang untuk satu server dan butuh sudo.

Aplikasi Android dipasang dari file APK (lihat bagian terakhir).

File pemasangan ada di halaman [Releases](https://github.com/rznurrochman/neximus-agent-coder/releases):

| File | Untuk |
|---|---|
| `neximus-<versi>-x86_64.AppImage` | Desktop Linux |
| `neximus-server-<versi>-x86_64.tar.gz` | Server Linux (versi web) |
| `neximus-android-<versi>.apk` | HP Android |
| `SHA256SUMS` | Checksum ketiga file di atas |

Cek unduhan sebelum memasang. Jalankan dari folder tempat file-file itu diunduh:

```bash
sha256sum -c SHA256SUMS --ignore-missing
```

---

## 1. Desktop: `scripts/install.sh`

### Kebutuhan

- Linux x86_64 dengan sesi desktop Wayland atau X11.
- Driver Vulkan (Mesa, NVIDIA, …).
- `bash`, `tar`, `coreutils`.
- Opsional:
  - `sqlite3`: snapshot database jadi lebih aman saat ada tulisan yang sedang berjalan.
  - `zstd`: backup lebih kecil. Tanpa `zstd`, backup memakai gzip.
- Tidak perlu sudo.

### Cara pakai

Dari folder proyek (hasil `git clone` atau unduhan sumber):

```bash
# AppImage terbaru di dist/ (hasil scripts/build-appimage.sh)
bash scripts/install.sh

# atau AppImage yang Anda unduh dari Releases
bash scripts/install.sh ~/Downloads/neximus-0.5.6-x86_64.AppImage
```

Skrip ini juga dipakai untuk **update**: jalankan lagi dengan AppImage yang lebih baru.

Di dalam AppImage juga ada salinan skrip ini (`usr/share/neximus/install.sh`). Tombol **Settings › Version › Check for updates › Update now** di aplikasi memakai salinan itu, dengan langkah yang sama persis seperti di bawah.

### Pilihan

| Pilihan | Fungsi |
|---|---|
| `--no-launch` | Tidak membuka Neximus setelah selesai |
| `--no-backup` | Tidak membuat backup data (tidak disarankan) |
| `--restart-daemon` | Ikut menghentikan *terminal daemon*: **semua agent yang sedang jalan ikut berhenti**. Pakai hanya bila catatan rilis memintanya |
| `--dry-run` | Hanya menampilkan apa yang akan dilakukan, tanpa mengubah apa pun |
| `-h`, `--help` | Bantuan |

Variabel lingkungan:

- `NEXIMUS_BACKUPS`: folder backup. Default-nya `~/DATA/Backups`, dan kalau folder itu tidak bisa dibuat, `~/.local/share/neximus-backups`.
- `XDG_DATA_HOME`: lokasi data. Default-nya `~/.local/share`.

### Yang dilakukan, berurutan

1. **Memeriksa AppImage.** File harus berupa AppImage Neximus 0.3 atau yang lebih baru. Versinya dibaca dari file `.desktop` di dalamnya, tanpa menjalankannya. Versi lama → versi baru ditampilkan.
2. **Menutup Neximus yang sedang jalan dengan rapi** (`neximus --quit`).
   - *Terminal daemon* **tetap jalan**, jadi agent Anda tidak berhenti dan terminalnya muncul lagi seperti semula saat Neximus dibuka.
   - Proses yang tidak ikut ditutup: helper Guard dan job SQL terjadwal.
   - Kalau Neximus tidak mau tertutup dalam ±20 detik, skrip berhenti tanpa mengubah apa pun.
3. **Backup data** `~/.local/share/neximus`.
   - Pertama dibuat snapshot di `~/.cache/neximus-install.*`. Database SQLite disalin dengan `.backup`, jadi aman walau ada tulisan yang sedang berjalan.
   - Snapshot dikemas ke `~/DATA/Backups/neximus-data-<lama>-to-<baru>-<waktu>.tar.zst`.
4. **Mengecek bahwa versi baru bisa membaca data Anda**, pada *salinan* snapshot, bukan data asli.
   - Agent, pengaturan, dan password tersimpan harus terbuka.
   - Kalau gagal, **tidak ada yang diganti** dan data Anda tetap utuh.
5. **Mengganti** `~/.local/bin/neximus.AppImage`. File ditulis di sebelahnya lalu di-rename, jadi salinan yang masih jalan tidak rusak. Salinan lama `*.AppImage.bak` / `*.AppImage.old` dihapus.
6. **Memasang**:
   - entri menu aplikasi (dengan aksi *Command palette*);
   - ikon;
   - perintah `neximus` (`~/.local/bin/neximus`).
7. **Membuka Neximus lagi** kalau ada sesi desktop, kecuali dengan `--no-launch`.

### Lokasi file

| Apa | Di mana |
|---|---|
| Program | `~/.local/bin/neximus.AppImage` (+ tautan `~/.local/bin/neximus`) |
| Entri menu, ikon | `~/.local/share/applications/neximus.desktop`, `~/.local/share/icons/hicolor/512x512/apps/neximus.png` |
| Data (agent, catatan, koneksi, pengaturan) | `~/.local/share/neximus` |
| Kunci password tersimpan | `~/.config/neximus/secret.key` |
| Backup tiap pemasangan | `~/DATA/Backups/neximus-data-*.tar.zst` |

Kalau `~/.local/bin` belum ada di `PATH`, tambahkan supaya perintah `neximus` bisa dipakai. Di fish: `fish_add_path ~/.local/bin`. Di bash/zsh: tambahkan `export PATH="$HOME/.local/bin:$PATH"` ke file rc.

Hotkey global untuk command palette (Wayland tidak memberi aplikasi hotkey global, jadi dipasang di desktop Anda). Contoh Hyprland:

```
bind = SUPER, N, exec, neximus --palette
```

Di niri, `scripts/install.sh` menawarkan untuk menambahkan bind-nya sendiri (bertanya dulu, membackup `config.kdl` dan
menjalankan `niri validate`). Secara manual: file `~/.config/niri/neximus.kdl` berisi
`binds { Mod+N { spawn "/home/<anda>/.local/bin/neximus" "--palette"; } }` dan `include "neximus.kdl"` di akhir
`config.kdl` (niri 25.11+). Detailnya di Help > A global hotkey.

### Memulihkan backup

```bash
neximus --quit                                    # tutup Neximus dulu
mv ~/.local/share/neximus ~/.local/share/neximus.rusak
tar --zstd -xf ~/DATA/Backups/neximus-data-<...>.tar.zst -C ~/.local/share
```

Lalu pasang lagi AppImage versi yang cocok dengan backup itu (versi lama ada di nama file backup).

### Menghapus

```bash
neximus --quit
rm -f ~/.local/bin/neximus.AppImage ~/.local/bin/neximus \
      ~/.local/share/applications/neximus.desktop \
      ~/.local/share/icons/hicolor/512x512/apps/neximus.png
# data (opsional, permanen):  rm -rf ~/.local/share/neximus ~/.config/neximus
```

Terminal daemon yang masih jalan bisa dihentikan dengan `pkill -f 'neximus.* --pty-daemon'`. Ini ikut menghentikan semua agent.

### Masalah yang sering muncul

| Pesan | Artinya / solusi |
|---|---|
| `is not a Neximus 0.3+ AppImage` | File bukan AppImage Neximus atau unduhannya rusak: cek dengan `sha256sum -c SHA256SUMS` |
| `Neximus (PID …) did not quit` | Tutup Neximus sendiri (tray › Quit), lalu jalankan skrip lagi |
| `The new version could not open the data` | Versi baru tidak dipasang, data tidak berubah. Laporkan pesan di atasnya |
| `Some secrets did not open with the new version` | Password tersimpan yang tidak terbuka dibiarkan apa adanya. Cek `~/.config/neximus/secret.key` |
| `… is not in PATH` | Tambahkan `~/.local/bin` ke `PATH` (lihat di atas) |
| Jendela tidak muncul / error Vulkan | Pasang driver Vulkan (mis. `vulkan-radeon`, `vulkan-intel`, `nvidia-utils`) |

---

## 2. Server (versi web): `install.sh` di paket server

Untuk server Linux dengan systemd. Neximus jalan sebagai layanan `neximus.service` dan hanya mendengarkan di `127.0.0.1`. Akses dari luar lewat Cloudflare Tunnel atau reverse proxy Anda sendiri.

```bash
tar -xzf neximus-server-0.5.6-x86_64.tar.gz
sudo bash neximus-server-0.5.6/install.sh
```

### Pilihan

| Pilihan | Fungsi |
|---|---|
| `--user NAMA` | Akun tempat Neximus dan agent berjalan. Default `neximus`, dibuat kalau belum ada |
| `--port N` | Port di `127.0.0.1`. Default `4777` |
| `--projects SPEC` | Folder proyek, mis. `"work=/srv/work;home=/srv/home"` atau satu folder. Default `/srv/neximus/projects`. Bisa diubah nanti di Settings › Projects folders |
| `--tunnel-token TOKEN` | Menyambungkan Cloudflare Tunnel yang dibuat di dashboard Cloudflare (Zero Trust › Networks › Tunnels) |
| `--password-file FILE` | Password admin dibaca dari file. Tanpa ini, password ditanyakan kalau belum ada |
| `--no-deps` | Tidak memasang paket yang dibutuhkan (libX11, git, ssh, tar, zstd, rsync, curl) |
| `--uninstall` | Menghentikan dan menghapus layanan dan program. Data dan folder proyek tetap ada |
| `-h`, `--help` | Bantuan |

### Yang dilakukan

1. Memasang paket yang dibutuhkan (kecuali dengan `--no-deps`).
2. Membuat akun `--user` kalau belum ada.
3. Memasang program ke `/opt/neximus` dan `/usr/local/bin/neximus`.
4. Membuat layanan systemd `neximus.service` (`NEXIMUS_BIND=127.0.0.1`, `NEXIMUS_PORT`, `NEXIMUS_PROJECTS`).
5. Menanyakan atau menyetel password admin kalau belum ada.
6. Mengatur folder proyek.
7. Menyalakan (atau me-restart) layanan dan, kalau `--tunnel-token` diberikan, Cloudflare Tunnel.
8. Mengecek bahwa Neximus menjawab di `http://127.0.0.1:<port>/login`.

**Update:** ekstrak paket yang lebih baru, lalu jalankan `install.sh`-nya dengan cara yang sama. Program diganti, layanan di-restart, data tetap, dan agent tetap jalan.

Dari aplikasi HP, **Settings › Server › Check server update** menampilkan perintah update yang tinggal disalin.

### Setelah terpasang

| Apa | Perintah / lokasi |
|---|---|
| Log | `journalctl -u neximus -f` |
| Ganti password admin | `sudo -u neximus neximus --set-password` |
| Data | `~neximus/.local/share/neximus` |
| Status layanan | `systemctl status neximus` |
| Hapus | `sudo bash neximus-server-<versi>/install.sh --uninstall` |

---

## 3. Android

Pasang `neximus-android-<versi>.apk`. Mungkin Android meminta izin "Instal aplikasi tidak dikenal" untuk browser atau file manager. Versi baru memakai kunci tanda tangan yang sama, jadi langsung meng-update aplikasi yang sudah terpasang tanpa kehilangan data.

Lalu pasangkan HP ke desktop (Settings › Phone › Pair phone, pindai QR) atau ke server.

Update berikutnya: **Settings › Check for updates** di aplikasi HP. APK diunduh dari GitHub dan dicek SHA-256-nya sebelum diserahkan ke installer Android.
