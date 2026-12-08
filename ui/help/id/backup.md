# Backup dan restore

Simpan semua yang disimpan Neximus ke satu file .nxbackup, pulihkan lagi, dan pindahkan pengaturan Anda ke komputer baru beserta password tersimpan.

## Isi sebuah backup

**Settings > Backup & restore** menulis satu file `.nxbackup`. Formatnya sama dengan milik aplikasi Electron, jadi
backup dari satu aplikasi bisa dipulihkan di aplikasi lainnya, dua arah.

Backup berisi:

- agen, server (SSH / SFTP / FTP), flow Publish, koneksi SQL, todo, tab dan favorit Konsole, akun CLI;
- pengaturan;
- catatan, beserta lampiran dan riwayatnya (selalu);
- dengan **Include the history**: riwayat run flow, serta script tersimpan dan riwayat query menu SQL;
- dengan passphrase: password tersimpan dan teks catatan yang dikunci.

Backup **tidak** berisi:

- rekaman agen (`recordings/`), riwayat Monitor (`monitor.db`), dan plugin Anda (`plugins/`);
- vault terenkripsi, request HTTP tersimpan, dan riwayat task di menu Tools;
- password sudo (tidak pernah disimpan di mana pun);
- folder proyek dan file kunci SSH Anda: hanya path-nya yang disimpan.

Filenya berupa JSON yang di-gzip (`"format": "neximus-backup"`, `"version": 2`).

## Password dan passphrase

Neximus mengenkripsi password tersimpan dengan kunci `~/.config/neximus/secret.key`, yang hanya ada di komputer ini.
Karena itu backup tidak bisa sekadar menyalinnya:

- **Dengan passphrase** (minimal 8 karakter), Neximus mendekripsi password lalu mengenkripsinya lagi dengan kunci yang
  dibuat dari passphrase (scrypt, lalu AES-256-GCM). Backup itu bisa dipulihkan di komputer mana pun, asal Anda tahu passphrase-nya.
- **Tanpa passphrase**, password dan teks catatan terkunci tidak disertakan. Selebihnya tetap ada di backup.

Passphrase tidak disimpan di mana pun. Tanpanya, password di dalam backup tidak bisa dipulihkan. Catat di password
manager Anda.

## Membuat backup

1. Buka **Settings** di rail dan gulir ke **Backup & restore**.
   [Buka Settings](action:nav.settings)
   *Yang terlihat:* *Saved now:* dengan jumlah agen, server, flow, ... dan password tersimpan.
2. Ketik passphrase di **Passphrase (to include saved passwords and locked notes)**, dan sekali lagi di
   **Repeat passphrase**. Kosongkan keduanya untuk backup tanpa password.
3. Biarkan **Include the history** tercentang, atau hilangkan centangnya untuk file yang lebih kecil.
4. Klik **Save backup…**.
5. Pilih folder dan pakai nama yang disarankan (misalnya `neximus-backup-2026-11-16-0930.nxbackup`), lalu simpan.
   *Yang terlihat:* *Backup saved as ... Keep the passphrase: it cannot be recovered.*
   *Kalau gagal:*
   - *The two passphrases are not the same.*: ketik keduanya lagi.
   - *Use a passphrase of at least 8 characters, or leave it empty*: passphrase-nya terlalu pendek.
   - *gzip could not start (package gzip)*: pasang gzip ([Pasang gzip](action:help.open:dep:gzip)).

Simpan filenya di tempat aman (disk lain, folder cloud). Siapa pun yang punya file dan passphrase-nya bisa mendapatkan
password Anda.

## Memulihkan backup

1. Di **Settings > Backup & restore**, di bawah **Restore**, klik **Choose a backup file…** lalu pilih file `.nxbackup`.
   *Yang terlihat:* isi file (berapa banyak masing-masing), kapan dan di mana dibuat, dan apakah ada password-nya.
   Belum ada yang berubah.
2. Kalau ada password, ketik passphrase-nya di **Passphrase of the backup**. Kosongkan untuk memulihkan tanpa password.
3. Pilih caranya:
   - **Merge**: menambah isi backup. Item dengan id yang sama diganti dengan milik backup; selebihnya tetap.
   - **Replace everything**: agen, server, flow, koneksi SQL, dan pengaturan menjadi persis seperti isi backup. Agen
     yang tidak ada di backup dihentikan dan dihapus. Neximus meminta konfirmasi.
4. Klik **Restore**.
   *Yang terlihat:* *Restored: now ...*, dengan jumlah password yang dipulihkan.
   *Kalau gagal:* *Wrong passphrase for this backup.* berarti passphrase-nya bukan yang dipakai saat membuat backup.
   Tidak ada yang diubah. Coba lagi, atau kosongkan untuk memulihkan tanpa password.

Sebelum memulihkan, Neximus menyimpan salinan database apa adanya di sebelahnya:
`~/.local/share/neximus/neximus.db.before-restore-<waktu>`. Kalau pemulihan itu ternyata keliru:

1. Tutup Neximus: **Settings > Quit Neximus**, atau **Quit Neximus (agents keep running)** di menu ikon tray.
2. Pindahkan database yang sekarang beserta dua file pendampingnya, lalu taruh salinannya di tempatnya:

```bash
cd ~/.local/share/neximus
mkdir -p undo && mv neximus.db neximus.db-wal neximus.db-shm undo/ 2>/dev/null
cp neximus.db.before-restore-<waktu> neximus.db
```

3. Jalankan Neximus lagi.

Backup dari sistem lain tetap berfungsi sebisa mungkin: shell yang tidak ada di sini kembali ke bawaan, dan folder
atau file kunci yang tidak ada harus diatur ulang.

## Pindah ke komputer baru

Ada dua cara. Pilih salah satu.

### A. Dengan backup (disarankan)

1. Di komputer lama, buat backup **dengan passphrase** (lihat di atas).
2. Salin file `.nxbackup` ke komputer baru.
3. Di komputer baru, pasang Neximus ([Memasang AppImage](action:help.open:tutorial:install-appimage)) dan jalankan sekali.
4. Pulihkan backup dengan **Replace everything** dan passphrase-nya.
5. Periksa folder agen-agen Anda: kalau proyek Anda berada di tempat lain di komputer baru, edit setiap agen.
6. Salin sendiri file kunci SSH Anda (misalnya `~/.ssh/id_ed25519`): backup hanya menyimpan path-nya.

### B. Dengan menyalin folder data

1. Tutup Neximus di kedua komputer (**Settings > Quit Neximus**).
2. Salin seluruh folder `~/.local/share/neximus` ke tempat yang sama di komputer baru.
3. Salin juga `~/.config/neximus/secret.key`, dan pastikan hanya Anda yang bisa membacanya:

```bash
ssh komputerbaru 'mkdir -p ~/.config/neximus'
scp ~/.config/neximus/secret.key komputerbaru:~/.config/neximus/secret.key
ssh komputerbaru 'chmod 600 ~/.config/neximus/secret.key'
```

4. Jalankan Neximus di komputer baru.
5. Periksa apakah password-nya bisa dibuka (pakai path AppImage Anda):

```bash
~/.local/bin/neximus.AppImage --check-secrets
```

   *Yang terlihat:* `secrets: 12 opened, 0 not`.
   *Kalau gagal:* angka selain 0 sebelum *not* berarti password itu dienkripsi dengan `secret.key` lain. Salin kunci
   yang benar, ketik ulang password-nya, atau pakai cara A.

Tanpa `secret.key` yang lama, data yang disalin tetap berfungsi tetapi semua password tersimpan tidak bisa dibaca. Itu
memang disengaja: salinan folder data saja tidak membocorkan password.

## Terkait

- [Pindah dari aplikasi Electron](action:help.open:tutorial:migrate-electron)
- [Pemecahan masalah: lokasi data](action:help.open:tutorial:troubleshooting)
