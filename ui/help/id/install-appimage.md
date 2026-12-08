# Memasang AppImage

Letakkan AppImage Neximus di `~/.local/bin`, tambahkan ke menu aplikasi, lalu atur untuk Hyprland, KDE Plasma, atau GNOME.

## Yang Anda butuhkan

- File `neximus-<version>-x86_64.AppImage` (unduh, atau build sendiri, lihat di bawah).
- Driver Vulkan (Mesa untuk AMD dan Intel, driver NVIDIA untuk NVIDIA). Periksa di pemeriksa dependensi:
  [Vulkan loader](action:help.open:dep:vulkan) dan [driver Vulkan](action:help.open:dep:vulkan-driver).
- FUSE 2, agar AppImage bisa me-mount dirinya sendiri (atau pakai `--appimage-extract-and-run`, lihat di bawah).

## Build sendiri (opsional)

Lewati bagian ini kalau Anda mengunduh AppImage. Di folder sumber Neximus:

```bash
pip install --user cmake ninja        # atau di Arch: sudo pacman -S cmake ninja
bash scripts/build-raven.sh           # sekali saja: build library GUI Raven
bash scripts/build-appimage.sh        # menulis dist/neximus-<version>-x86_64.AppImage
```

*Yang terlihat:* baris terakhir berbunyi `AppImage: .../dist/neximus-<version>-x86_64.AppImage` beserta ukurannya.

*Kalau gagal:* skrip ini butuh Rust (`cargo`), CMake 3.16+, compiler C, dan `appimagetool` atau tool AppImage milik
electron-builder. Baris error menyebutkan apa yang kurang.

## 1. Letakkan AppImage di tempatnya

1. Buat folder untuk program Anda sendiri:

   ```bash
   mkdir -p ~/.local/bin
   ```

2. Salin AppImage ke sana dengan nama tetap (ubah path sumbernya sesuai letak file Anda):

   ```bash
   cp ~/Downloads/neximus-*-x86_64.AppImage ~/.local/bin/neximus.AppImage
   ```

3. Jadikan bisa dieksekusi:

   ```bash
   chmod +x ~/.local/bin/neximus.AppImage
   ```

4. Periksa apakah `~/.local/bin` ada di `PATH` Anda:

   ```bash
   echo "$PATH" | tr ':' '\n' | grep -x "$HOME/.local/bin"
   ```

   *Yang terlihat:* `/home/<anda>/.local/bin`. Sebagian besar distribusi menambahkannya saat login begitu foldernya
   ada, jadi logout lalu login lagi kalau barisnya kosong.

   *Kalau gagal:* tambahkan sendiri. Untuk Bash dan Zsh, tambahkan baris ini ke `~/.profile` (atau `~/.zprofile`):

   ```bash
   export PATH="$HOME/.local/bin:$PATH"
   ```

   Untuk fish: `fish_add_path ~/.local/bin`.

> Dengan nama tetap (`neximus.AppImage`), versi baru cukup mengganti file itu: entri menu, autostart, dan hotkey
> tetap berfungsi.

## 2. Jalankan sekali dari terminal

```bash
~/.local/bin/neximus.AppImage
```

*Yang terlihat:* jendela Neximus dengan Workspace.

*Kalau gagal:*

- `dlopen(): error loading libfuse.so.2` atau `AppImages require FUSE to run`: pasang FUSE 2:

  | Distribusi | Perintah |
  |---|---|
  | Arch, CachyOS, Manjaro | `sudo pacman -S fuse2` |
  | Debian, Ubuntu sampai 23.10, Mint, Pop | `sudo apt install libfuse2` |
  | Ubuntu 24.04 dan lebih baru | `sudo apt install libfuse2t64` |
  | Fedora | `sudo dnf install fuse-libs` |
  | openSUSE | `sudo zypper install libfuse2` |

  Atau jalankan tanpa FUSE (AppImage membongkar dirinya ke folder sementara setiap kali dijalankan, sedikit lebih
  lambat):

  ```bash
  ~/.local/bin/neximus.AppImage --appimage-extract-and-run
  ```

- `neximus: Raven could not start (is a Vulkan driver installed?)`: pasang Vulkan loader dan driver kartu grafis
  Anda: [Vulkan loader](action:help.open:dep:vulkan), [driver Vulkan](action:help.open:dep:vulkan-driver).
  `vulkaninfo --summary` (paket `vulkan-tools`) menampilkan GPU yang terlihat oleh Vulkan.
- `neximus: cannot open the data in ...`: folder data `~/.local/share/neximus` tidak bisa ditulisi. Periksa
  pemiliknya dengan `ls -ld ~/.local/share/neximus`.

## 3. Tambahkan ke menu aplikasi

1. Salin ikonnya. Ambil dari dalam AppImage:

   ```bash
   cd /tmp
   ~/.local/bin/neximus.AppImage --appimage-extract neximus.png
   mkdir -p ~/.local/share/icons/hicolor/512x512/apps
   cp squashfs-root/neximus.png ~/.local/share/icons/hicolor/512x512/apps/neximus.png
   rm -rf squashfs-root
   ```

   atau, di folder sumber, salin `packaging/neximus.png` ke tempat yang sama.

2. Tulis entri menunya. Isinya adalah `packaging/neximus.desktop` dengan path lengkap AppImage (entri menu tidak
   mengerti `~`) dan path ikon:

   ```bash
   mkdir -p ~/.local/share/applications
   cat > ~/.local/share/applications/neximus.desktop <<EOF
   [Desktop Entry]
   Type=Application
   Name=Neximus Agent Coder
   Comment=Dashboard for AI coding agents, servers and databases
   Exec=$HOME/.local/bin/neximus.AppImage %U
   Icon=$HOME/.local/share/icons/hicolor/512x512/apps/neximus.png
   Terminal=false
   Categories=Development;
   StartupWMClass=neximus
   EOF
   ```

   Kalau Anda butuh `--appimage-extract-and-run`, taruh di akhir baris `Exec=`, sebelum `%U`.

3. Minta desktop membacanya lagi:

   ```bash
   update-desktop-database ~/.local/share/applications
   ```

   *Yang terlihat:* tidak ada output. **Neximus Agent Coder** muncul di menu aplikasi di bawah Development (di
   beberapa desktop setelah beberapa detik atau setelah login ulang).

   *Kalau gagal:* `update-desktop-database` ada di paket `desktop-file-utils`; tanpa itu pun menu biasanya tetap
   menemukan entrinya setelah login ulang. `desktop-file-validate ~/.local/share/applications/neximus.desktop`
   menunjukkan kesalahan di file tersebut.

## 4. Desktop Anda

Neximus membuka jendela Wayland native di sesi Wayland, dan jendela X11 di tempat lain. Di desktop Wayland yang tidak
menggambar title bar (GNOME), Neximus butuh `libdecor` untuk jendela Wayland native; tanpa itu Neximus otomatis
memakai XWayland.

Untuk memilih sendiri, jalankan dengan variabel `RAVEN_WINDOW_SYSTEM`:

```bash
RAVEN_WINDOW_SYSTEM=x11 ~/.local/bin/neximus.AppImage       # selalu X11 (XWayland di sesi Wayland)
RAVEN_WINDOW_SYSTEM=wayland ~/.local/bin/neximus.AppImage   # selalu Wayland, juga tanpa libdecor
```

Di entri menu: `Exec=env RAVEN_WINDOW_SYSTEM=x11 /home/<anda>/.local/bin/neximus.AppImage %U`.

### Hyprland

Neximus berjalan sebagai klien Wayland native. App id-nya (class jendela) adalah `neximus`.

1. Jalankan bersama sesi: tambahkan ke `~/.config/hypr/hyprland.conf`:

   ```ini
   exec-once = ~/.local/bin/neximus.AppImage
   ```

   Jendelanya terbuka saat login. Taruh baris ini setelah baris yang menjalankan bar Anda, agar ikon tray menemukan
   bar tersebut.
2. Hotkey global untuk command palette:

   ```ini
   bind = SUPER, N, exec, ~/.local/bin/neximus.AppImage --palette
   ```

   Lihat [Hotkey global](action:help.open:tutorial:hotkey).
3. Ikon tray butuh bar yang punya tray, misalnya modul `tray` di waybar. Notifikasi butuh notification daemon (mako,
   dunst, swaync, ...).
4. Window rule bersifat opsional. Cocokkan class `neximus`; CLI agen yang di-pop-out berjudul `<agen> — Neximus`.
   Sintaks rule bergantung pada versi Hyprland Anda, jadi ikuti wiki-nya.

### KDE Plasma

1. Entri muncul sendiri di application launcher. Untuk mengubahnya, klik kanan launcher lalu pilih
   **Edit Applications…** (KDE Menu Editor).
2. Jalankan bersama sesi: **System Settings > Autostart > Add… > Add Application…**, lalu pilih
   **Neximus Agent Coder**.
3. Ikon tray dan notifikasi langsung berfungsi (system tray Plasma).

### GNOME

1. App grid menemukan file `.desktop` dengan sendirinya: cari **Neximus**.
2. Jalankan bersama sesi: salin entrinya ke folder autostart (ini berfungsi di sebagian besar desktop):

   ```bash
   mkdir -p ~/.config/autostart
   cp ~/.local/share/applications/neximus.desktop ~/.config/autostart/
   ```

3. GNOME tidak menampilkan ikon tray dengan sendirinya. Pasang dan aktifkan ekstensi
   **AppIndicator and KStatusNotifierItem Support** (Ubuntu sudah memilikinya):

   | Distribusi | Perintah |
   |---|---|
   | Arch, CachyOS, Manjaro | `sudo pacman -S gnome-shell-extension-appindicator` |
   | Debian, Ubuntu, Mint, Pop | `sudo apt install gnome-shell-extension-appindicator` |
   | Fedora | `sudo dnf install gnome-shell-extension-appindicator` |
   | openSUSE | `sudo zypper install gnome-shell-extension-appindicator` |

   Lalu logout dan login lagi, dan aktifkan di aplikasi **Extensions** atau dengan:

   ```bash
   gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com
   ```

4. Untuk jendela Wayland native di GNOME, pasang `libdecor` (Arch `libdecor`, Debian/Ubuntu `libdecor-0-0`, Fedora
   `libdecor`, openSUSE `libdecor-0-0`). Tanpa itu Neximus berjalan lewat XWayland, yang juga berfungsi.

## Update ke versi baru

1. Keluar dari Neximus (**Settings > Quit Neximus**, atau **Quit Neximus** di menu tray).
2. Salin AppImage baru di samping yang lama, jadikan bisa dieksekusi, lalu pindahkan menimpa yang lama. Memindahkan
   (bukan menyalin menimpa) membuat file lama tetap utuh bagi program yang masih berjalan darinya, seperti terminal
   daemon:

   ```bash
   cp ~/Downloads/neximus-*-x86_64.AppImage ~/.local/bin/neximus.AppImage.new
   chmod +x ~/.local/bin/neximus.AppImage.new
   mv -f ~/.local/bin/neximus.AppImage.new ~/.local/bin/neximus.AppImage
   ```

3. Jalankan Neximus. Data Anda tetap di `~/.local/share/neximus`.

> Agen yang tetap berjalan di terminal daemon terus berjalan di daemon lama sampai berhenti dan daemon itu keluar.
> Lihat [Agen tetap berjalan](action:help.open:tutorial:keep-running).

## Menghapusnya

```bash
rm ~/.local/bin/neximus.AppImage ~/.local/share/applications/neximus.desktop
rm -f ~/.config/autostart/neximus.desktop ~/.local/share/icons/hicolor/512x512/apps/neximus.png
```

Data Anda tetap ada di `~/.local/share/neximus` dan `~/.config/neximus/secret.key` sampai Anda menghapusnya sendiri.
