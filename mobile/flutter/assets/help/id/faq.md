# FAQ

Jawaban singkat untuk pertanyaan umum: internet, password, X11, aplikasi Electron, pembaruan, uninstall, dan privasi.

## Apakah Neximus butuh internet?

Neximus sendiri tidak. Ia berjalan di komputer Anda, dan menu-menunya bekerja di komputer ini dan di server Anda lewat
SSH. Yang butuh internet adalah yang Anda pakai lewat Neximus: CLI agen berkomunikasi dengan layanan AI-nya, installer
mengunduh paket, sertifikat Let's Encrypt dan git pull menjangkau server masing-masing.

## Apakah Neximus mengirim data saya ke suatu tempat?

Neximus tidak punya telemetri dan tidak memeriksa pembaruan. Ia hanya tersambung ke tempat yang Anda minta: server
SSH, database, host Docker, URL di tab HTTP, dan installer yang Anda jalankan. Angka **Usage** agen dibaca dari log yang
disimpan CLI di komputer ini. CLI agen sendiri mengirim prompt Anda ke layanannya masing-masing, sama seperti di luar Neximus.

## Di mana password saya disimpan?

Di `~/.local/share/neximus/neximus.db`, terenkripsi (AES-256-GCM) dengan kunci yang disimpan terpisah dari data, di
`~/.config/neximus/secret.key`. Salinan folder data saja tidak membocorkan password. Password sudo tidak pernah
disimpan: hanya ada di memori. Lihat [Backup dan restore](action:help.open:tutorial:backup) untuk memindahkan password
ke komputer lain.

## Apakah bisa jalan di X11?

Bisa. Neximus membuka jendela Wayland native di sesi Wayland dan jendela X11 di tempat lain. Anda bisa memaksa salah
satunya dengan `RAVEN_WINDOW_SYSTEM=x11` atau `RAVEN_WINDOW_SYSTEM=wayland`
([Pemecahan masalah](action:help.open:tutorial:troubleshooting)).

## Apa yang dibutuhkan di komputer saya?

Driver Vulkan (Mesa atau NVIDIA) untuk menggambar jendela. Selebihnya tergantung menu yang Anda pakai: `git`, `ssh`,
Docker, CLI agen, ... Pemeriksa dependensi di menu Help menunjukkan yang sudah terpasang dan perintah untuk yang belum.
Lihat [Memasang AppImage](action:help.open:tutorial:install-appimage).

## Apakah bisa jalan di Windows atau macOS?

Aplikasi native ini untuk Linux. Versi Electron (di folder `legacy/` proyek) juga berjalan di Windows.

## Bisakah aplikasi Electron dan aplikasi native dijalankan bersamaan?

Tidak. Keduanya membaca dan menulis data yang sama (`neximus.db`, `secret.key`), tetapi masing-masing menyimpan
keadaannya sendiri di memori. Tutup yang satu sebelum menjalankan yang lain. Berganti-ganti tidak masalah: agen,
catatan, server, dan pengaturan ikut terbawa ([Pindah dari aplikasi Electron](action:help.open:tutorial:migrate-electron)).

## Bisakah saya membuka dua jendela Neximus?

Hanya satu Neximus yang berjalan per user. Menjalankannya lagi (dari menu, terminal, atau hotkey) membawa yang sedang
berjalan ke depan. `--palette` membuka command palette-nya dan `--open AGENT_ID` membuka jendela sebuah agen
([Hotkey global](action:help.open:tutorial:hotkey)).

## Apakah menutup jendela menghentikan agen saya?

Tidak. Menutup jendela membuat Neximus tetap ada di tray. Bahkan setelah Neximus ditutup sepenuhnya, agen tetap berjalan
di proses latar belakang kecil dan tampil lagi saat Neximus dijalankan berikutnya
([Agen tetap berjalan](action:help.open:tutorial:keep-running)). Matikan agen untuk menghentikannya.

## Bagaimana memperbarui AppImage?

Belum ada pembaruan otomatis. Untuk memperbarui:

1. Dapatkan file AppImage yang baru.
2. Tutup Neximus (**Settings > Quit Neximus**).
3. Ganti file lama dengan yang baru, misalnya:

```bash
mv ~/Downloads/neximus-*-x86_64.AppImage ~/.local/bin/neximus.AppImage
chmod +x ~/.local/bin/neximus.AppImage
```

4. Jalankan Neximus. **Settings > About** menunjukkan versi baru.

Data Anda tidak ada di dalam AppImage, jadi tetap seperti semula. Agen yang berjalan di latar belakang dijalankan dari
file lama: supaya pembaruan paling bersih, matikan agen-agen itu sebelum langkah 2.

## Bagaimana cara uninstall?

1. Matikan agen-agen Anda, lalu tutup Neximus (**Settings > Quit Neximus**).
2. Hapus file AppImage, beserta file `.desktop` atau hotkey yang Anda buat untuknya.
3. Untuk ikut menghapus data Anda (agen, server, catatan, password tersimpan: ini tidak bisa dibatalkan, dan aplikasi
   Electron memakai data yang sama):

```bash
rm -r ~/.local/share/neximus ~/.config/neximus
```

Buat backup dulu kalau mungkin Anda ingin memakainya lagi ([Backup dan restore](action:help.open:tutorial:backup)).

## Apakah saya butuh Nerd Font?

Tidak untuk Neximus: terminalnya punya font bawaan dengan glyph powerline dan ikon. Pasang hanya untuk terminal desktop
Anda ([Tema](action:help.open:tutorial:themes)).

## Beberapa menu bertuliskan sedang dibangun ulang. Kenapa?

Aplikasi native dibangun menu demi menu. **Debug**, **Quality**, **Kubernetes**, dan **Redis & MongoDB** belum
selesai: masing-masing menampilkan *This menu is being rebuilt in the native app.* Menu-menu
itu akan berfungsi di versi berikutnya.

## Di mana file dan log saya?

Lihat *Lokasi data* dan *Log* di [Pemecahan masalah](action:help.open:tutorial:troubleshooting).
