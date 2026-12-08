# Pindah dari aplikasi Electron

Neximus native membaca data yang sama dengan versi Electron, jadi agen, server, catatan, dan pengaturan Anda ikut pindah begitu aplikasi lama benar-benar berhenti.

## Apa yang dipakai bersama

Kedua aplikasi memakai file yang sama:

| Apa | Di mana |
|---|---|
| Database: agen, todo, catatan, server, koneksi, flow, akun, pengaturan | `~/.local/share/neximus/neximus.db` |
| Kunci yang mengenkripsi password tersimpan | `~/.config/neximus/secret.key` |

Ini berlaku untuk **AppImage** Electron. Kalau Anda menjalankan aplikasi Electron **dari folder sumbernya**
(`npm start`, `npm run desktop`, atau service systemd buatan `install.sh`), datanya ada di `data/neximus.db` di dalam
folder itu: pindahkan dengan backup (langkah 4).

> **Jangan pernah menjalankan kedua aplikasi bersamaan.** Masing-masing menyimpan keadaannya sendiri di memori lalu
> menuliskannya kembali: perubahan di satu aplikasi bisa hilang atau tertimpa oleh yang lain.

## 1. Backup dulu

1. Di aplikasi Electron, buka **Settings > Backup & restore...**.
2. Ketik passphrase (8 karakter atau lebih) agar backup juga memuat password tersimpan dan catatan terkunci.
3. Simpan file `.nxbackup` di tempat yang aman.

*Yang terlihat:* file bernama seperti `neximus-backup-2026-11-15-2331.nxbackup`.

Aplikasi native membaca format `.nxbackup` yang sama, di **Settings > Backup & restore**. Lihat
[Backup dan restore](action:help.open:tutorial:backup).

## 2. Hentikan aplikasi Electron sepenuhnya

Menutup jendelanya saja tidak cukup: aplikasi itu tetap berjalan di tray, dan service tetap menjalankan servernya.

1. **Aplikasi desktop (AppImage atau `npm run desktop`):** pilih **Quit** di menu ikon tray-nya, atau tekan `Ctrl+Q`
   di jendelanya. Ini menghentikan server dan agennya.
2. **Server di browser (`npm start`):** pakai **Settings > Shut down server**, atau di foldernya:

   ```bash
   npm stop
   ```

3. **Service systemd** (dari `bash install.sh`, lihat "Linux: run as a systemd service" di README lama). Hentikan dan
   cegah agar tidak jalan lagi:

   ```bash
   systemctl --user disable --now neximus        # service user (bawaan)
   sudo systemctl disable --now neximus          # atau: service system (install.sh --system)
   ```

   Atau hapus service dengan skrip aplikasi lama (data Anda tetap ada): `bash uninstall.sh` di foldernya.
   Setelah crash, systemd menjalankan service lagi, jadi jangan lewatkan `disable`.

4. Pastikan tidak ada yang mendengarkan di port-nya (4777 kalau tidak Anda ubah):

   ```bash
   ss -ltn | grep 4777
   ```

   *Yang terlihat:* tidak ada output.

   *Kalau gagal:* baris berisi `:4777` berarti masih ada server yang berjalan. Ulangi langkah di atas, atau lihat
   program apa itu dengan `ss -ltnp | grep 4777`.

## 3. Pasang aplikasi native

Ikuti [Memasang AppImage](action:help.open:tutorial:install-appimage).

Installer Electron (`desktop/install.sh`) memakai tempat yang sama: `~/.local/bin/neximus.AppImage` dan
`~/.local/share/applications/neximus.desktop`. AppImage native menggantikan keduanya. Untuk menyimpan yang lama
sementara waktu, ganti namanya dulu:

```bash
mv ~/.local/bin/neximus.AppImage ~/.local/bin/neximus-electron.AppImage
```

## 4. Hanya jika data Anda ada di folder sumber: restore backup

1. Jalankan Neximus native.
2. Buka **Settings > Backup & restore**. [Buka Settings](action:nav.settings)
3. Klik **Choose a backup file…** dan pilih file `.nxbackup` dari langkah 1.
4. Ketik passphrase-nya di **Passphrase of the backup**.
5. Pilih **Merge** (menambahkan isi backup) atau **Replace everything**.
6. Klik **Restore**.

*Yang terlihat:* agen Anda ada di Workspace.

## 5. Periksa password tersimpan

Password tersimpan (server SSH, koneksi SQL, akun, catatan terkunci, tab Konsole, flow) dibuka dengan kunci di
`~/.config/neximus/secret.key`. Saat Neximus tertutup, jalankan:

```bash
~/.local/bin/neximus.AppImage --check-secrets
```

*Yang terlihat:* `secrets: 12 opened, 0 not` (angka Anda sendiri). Perintah ini hanya mencetak jumlah, tidak pernah
password.

*Kalau gagal:* angka setelah `opened, ` yang bukan 0 berarti sebagian password dibuat dengan kunci lain (komputer atau
user lain, atau `secret.key` yang terhapus). Restore backup yang dibuat dengan passphrase, atau ketik ulang password
tersebut.

## Yang ikut pindah

- Agen beserta folder, CLI, command, argumen, shell, Run as, opsi resume dan start, dan tampilannya.
- Todo dan catatan (dengan lampiran dan riwayat), server SSH, koneksi dan skrip SQL, flow Publish, tab dan profil
  Konsole, repositori Git, akun, mesin dan aturan alert Monitor, serta pengaturan.
- Chat milik CLI tidak disimpan di Neximus, melainkan di folder CLI (`~/.claude`, `~/.codex`, ...): dengan
  **Resume the previous chat** aktif, agen melanjutkan chat terakhirnya.

## Yang tidak ikut pindah

- Program yang sedang berjalan: aplikasi Electron menghentikan agennya saat keluar. Jalankan lagi di aplikasi native.
- Output terminal aplikasi lama ("Last output"). Aplikasi native merekam setiap sesi mulai sekarang (lihat
  [Jendela agen](action:help.open:tutorial:agent-window)).
- Pilihan terang / gelap: aplikasi Electron menyimpannya di browser; aplikasi native punya pilihannya sendiri (tombol
  **Theme** di bagian bawah rail).

## Kembali ke versi lama

Keluar dari aplikasi native (dan hentikan agennya, lihat [Agen tetap berjalan](action:help.open:tutorial:keep-running)),
lalu jalankan lagi aplikasi Electron. Aplikasi itu membaca database yang sama, jadi perubahan Anda di aplikasi native
juga ada di sana.
