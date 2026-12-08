# Agen tetap berjalan

CLI agen berjalan di sebuah proses latar kecil, terminal daemon, sehingga tetap bekerja saat Anda menutup atau keluar dari Neximus.

## Cara kerjanya

1. Saat Neximus dijalankan, Neximus terhubung ke terminal daemon, salinan kedua dirinya yang dijalankan sebagai
   `neximus --pty-daemon` (dari AppImage: `neximus.AppImage --pty-daemon`). Kalau belum ada daemon yang berjalan,
   Neximus menjalankannya.
2. Setiap CLI agen yang Anda jalankan, dan setiap tab terminal tambahan milik agen, berjalan di dalam daemon.
3. Anda menutup jendela, atau keluar dari Neximus: daemon tetap berjalan, begitu juga CLI-nya. Agen bisa
   menyelesaikan tugas panjang selama Neximus tertutup.
4. Anda membuka Neximus lagi: Neximus terhubung kembali, mengambil output terbaru setiap terminal (512 KB terakhir),
   dan menggambar setiap terminal seperti semula. Kartu agen menunjukkan keadaan yang sebenarnya.
5. Kalau tidak ada program yang berjalan di daemon dan tidak ada Neximus yang terhubung selama sekitar dua menit,
   daemon keluar dengan sendirinya.

Daemon ini milik user Anda: ia mendengarkan di socket yang hanya bisa dibuka oleh Anda
(`$XDG_RUNTIME_DIR/neximus-pty.sock`).

Yang **tidak** berjalan di daemon: tab Konsole, sesi SSH, terminal login di menu Accounts, dan installer di
**Settings > Agent CLIs**. Semuanya berakhir saat Neximus keluar.

## Melihat apa yang berjalan

```bash
pgrep -af pty-daemon
```

*Yang terlihat:* satu baris berisi `--pty-daemon` selama daemon berjalan, kosong kalau tidak.

## Menghentikan agen

Cara normal, satu agen per satu:

1. Klik ■ di kartu agen, atau **Stop** di jendelanya (atau `Ctrl+K` > `Stop <nama>`).
2. Tutup tab terminal tambahan milik agen dengan **✕** (masing-masing menjalankan shell di daemon).

Begitu tidak ada yang berjalan di sana dan Neximus tertutup, daemon keluar setelah sekitar dua menit.

> **Settings > Quit Neximus** bertanya "Stop every agent, Konsole tab and SSH session, and quit?". Dengan daemon
> aktif (bawaan), CLI agen dan tab terminalnya tetap berjalan di daemon setelah itu. Tab Konsole dan sesi SSH memang
> berhenti. Hentikan agen lebih dulu kalau Anda ingin agen ikut berakhir.

## Menghentikan daemon (pilihan terakhir)

Ini mengakhiri **semua** CLI agen dan tab terminal agen sekaligus, seperti menutup terminalnya. Pekerjaan yang belum
disimpan oleh CLI akan hilang; chat yang disimpan CLI sendiri bisa dilanjutkan nanti.

1. Keluar dari Neximus.
2. Hentikan daemon:

   ```bash
   pkill -f 'neximus.*--pty-daemon'
   ```

3. Pastikan sudah hilang:

   ```bash
   pgrep -af pty-daemon
   ```

   *Yang terlihat:* tidak ada output.

   *Kalau gagal:* kalau barisnya masih ada, `pkill -KILL -f 'neximus.*--pty-daemon'` menghentikannya seketika. Program
   yang mengabaikan sinyal hang-up bisa tetap hidup setelah daemon berhenti: cari dengan `pgrep -af claude` (atau nama
   CLI-nya) lalu akhiri dengan `kill <pid>`.

## Mematikan fitur ini

Pengaturannya adalah `keepAgentsRunning` (aktif secara bawaan). Aplikasi native belum punya tombol untuk ini di
**Settings**. Kalau dimatikan, CLI berjalan di dalam Neximus sendiri dan berhenti saat Neximus keluar.

1. Hentikan agen Anda dan keluar dari Neximus.
2. Hentikan daemon (lihat di atas).
3. Backup database dulu (**Settings > Backup & restore**, atau salin `~/.local/share/neximus/neximus.db`).
4. Atur nilainya dengan `sqlite3` (paket `sqlite` di Arch dan Fedora, `sqlite3` di Debian, Ubuntu, dan openSUSE):

   ```bash
   sqlite3 ~/.local/share/neximus/neximus.db "INSERT INTO settings (key, value) VALUES ('keepAgentsRunning', 'false') ON CONFLICT (key) DO UPDATE SET value = excluded.value;"
   ```

5. Jalankan Neximus.

*Yang terlihat:* `pgrep -af pty-daemon` tidak mencetak apa pun, juga saat agen berjalan.

Untuk mengaktifkannya lagi, jalankan perintah yang sama dengan `'true'` sebagai ganti `'false'`, atau hapus barisnya:

```bash
sqlite3 ~/.local/share/neximus/neximus.db "DELETE FROM settings WHERE key = 'keepAgentsRunning';"
```

## Menutup, keluar, dan tray

- **Menutup jendela** (✕ di jendela): kalau ada ikon tray, Neximus bersembunyi di sana dan menulis
  `Neximus keeps running in the tray`. Semuanya tetap berjalan. Lihat [Ikon tray](action:help.open:tutorial:tray).
- **Quit Neximus** (menu tray atau **Settings**): aplikasi berakhir; agen di daemon tetap berjalan.
- **Mematikan atau me-restart komputer**: daemon dan programnya berakhir. Setelah **logout**, daemon mungkin tetap
  berjalan, tergantung pengaturan sistem: hentikan agen lebih dulu kalau Anda ingin agen ikut berakhir.

## Kalau ada masalah

- **Agen menunjukkan `exited` dengan tulisan `[neximus] ...` berwarna merah.** Daemon tidak bisa menjalankan
  programnya; tulisan itu menjelaskan sebabnya.
- **Agen berhenti saat Neximus keluar padahal pengaturannya aktif.** Daemon tidak bisa dijalankan. Kalau Anda
  menjalankan AppImage dengan `--appimage-extract-and-run`, daemon juga dijalankan dari file AppImage, yang butuh FUSE:
  pasang FUSE 2 (lihat [Memasang AppImage](action:help.open:tutorial:install-appimage)).
- **Setelah update**, daemon lama tetap menjalankan versi lama sampai ia keluar. Hentikan agen dan biarkan daemon
  keluar (atau hentikan daemon) untuk memakai versi baru.
