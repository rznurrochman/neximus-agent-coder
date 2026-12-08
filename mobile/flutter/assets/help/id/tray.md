# Ikon tray dan notifikasi

Neximus menampilkan ikon di samping jam berisi agen yang bekerja atau menunggu Anda, dan notifikasi desktop saat ada agen yang membutuhkan Anda.

## Ikon tray

Ikonnya adalah ◈ biru dari logo Neximus.

- **Arahkan pointer**: tooltip menulis `Neximus Agent Coder`, atau `Neximus: 2 working, 1 waiting for you` saat ada
  agen yang sibuk.
- **Klik**: jendela Neximus kembali ke depan.
- **Menunya** (klik kanan, atau klik biasa di panel yang membuka menu):

| Entri | Fungsinya |
|---|---|
| **Show Neximus** | Menampilkan jendela. |
| **Your turn** | Agen yang sudah selesai dan menunggu jawaban Anda. Klik salah satu untuk membuka jendelanya. |
| **Working** | Agen yang sedang bekerja. Klik salah satu untuk membuka jendelanya. |
| **Quit Neximus (agents keep running)** | Mengakhiri aplikasi. Agen di terminal daemon tetap berjalan. |

## Menutup jendela

1. Klik ✕ di jendela (atau tutup dengan pintasan desktop Anda).

*Yang terlihat:* jendela menghilang dan sebuah pesan menulis `Neximus keeps running in the tray`. Agen, tab Konsole,
dan sesi SSH tetap berjalan.

2. Klik ikon tray (atau jalankan Neximus lagi dari menu, atau jalankan `neximus.AppImage --show`) untuk
   memunculkannya kembali.

Kalau desktop tidak punya tray, menutup jendela justru mengeluarkan Neximus. Agen di terminal daemon tetap berjalan
(lihat [Agen tetap berjalan](action:help.open:tutorial:keep-running)).

## Keluar

- **Quit Neximus (agents keep running)** di menu tray, atau
- **Settings > Quit Neximus** di bagian bawah Settings, yang bertanya dulu. [Buka Settings](action:nav.settings)

Keduanya mengakhiri aplikasi: tab Konsole dan sesi SSH berhenti; CLI agen dan tab terminalnya tetap berjalan di
terminal daemon. Untuk ikut mengakhiri agen, hentikan agen sebelum keluar.

## Notifikasi

Neximus memunculkan notifikasi desktop saat:

- sebuah agen berubah dari bekerja menjadi menunggu Anda sementara jendela Neximus tidak sedang fokus:
  `<nama> is waiting for you`, `It finished working and waits for your answer.`
- CLI sebuah agen berakhir dengan sendirinya: `<nama> stopped`, `Its CLI exited.`

Notifikasi dikirim ke layanan notifikasi desktop Anda (`org.freedesktop.Notifications`). KDE Plasma dan GNOME sudah
punya; di Hyprland dan compositor lain, jalankan notification daemon seperti mako, dunst, atau swaync.

## Desktop Anda

### KDE Plasma, XFCE, Cinnamon, LXQt

Ikon muncul di system tray. Di Plasma, kalau ikonnya tersembunyi, buka panah system tray dan atur
**Neximus Agent Coder** menjadi **Always shown** di pengaturannya.

### GNOME

GNOME tidak menampilkan ikon tray dengan sendirinya. Pasang ekstensi
**AppIndicator and KStatusNotifierItem Support** (Ubuntu sudah memilikinya):

| Distribusi | Perintah |
|---|---|
| Arch, CachyOS, Manjaro | `sudo pacman -S gnome-shell-extension-appindicator` |
| Debian, Ubuntu, Mint, Pop | `sudo apt install gnome-shell-extension-appindicator` |
| Fedora | `sudo dnf install gnome-shell-extension-appindicator` |
| openSUSE | `sudo zypper install gnome-shell-extension-appindicator` |

Logout dan login lagi, lalu aktifkan di aplikasi **Extensions** atau dengan:

```bash
gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com
```

Lalu keluar dari Neximus dan jalankan lagi.

### Hyprland, Sway, dan compositor lain

Pakai bar yang punya tray, misalnya waybar dengan modul `tray` di `modules-right`. Jalankan bar sebelum Neximus
(taruh `exec-once = waybar` sebelum baris Neximus).

## Kalau ikonnya tidak ada

Neximus mencari tray saat dijalankan. Kalau tray (atau ekstensi GNOME, atau bar) baru muncul belakangan:

1. Keluar dari Neximus (**Settings > Quit Neximus**).
2. Jalankan lagi.

*Yang terlihat:* ikon ◈ di samping jam.

*Kalau gagal:* desktop tidak punya tray StatusNotifierItem. Neximus tetap berfungsi: menutup jendela akan mengeluarkan
aplikasi, dan agen tetap berjalan di terminal daemon.
