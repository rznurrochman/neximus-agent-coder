# Tema, font, dan prompt

Ganti tampilan aplikasi antara Light, Dark, dan System, pilih tema warna dan ukuran terminal, pilih prompt shell agen, dan pasang Nerd Font untuk terminal desktop Anda.

## Light, Dark, atau System

1. Buka **Settings** di rail.
   [Buka Settings](action:nav.settings)
2. Di **Appearance**, klik **Light**, **Dark**, atau **System**.
   *Yang terlihat:* seluruh aplikasi langsung berubah. Tombol yang dipilih disorot.

**System** mengikuti pengaturan terang / gelap desktop Anda. Neximus membacanya dengan
`gsettings get org.gnome.desktop.interface color-scheme` (GNOME, dan desktop lain yang juga mengaturnya). Kalau
pengaturan itu tidak bisa dibaca, System menampilkan tema gelap.

Lebih cepat: tekan `Ctrl+K` lalu pilih **Theme: Light / Dark / System**. Setiap kali dipilih, tema berganti ke
berikutnya (System → Light → Dark → System) dan muncul *Theme: Light*, *Theme: Dark*, atau *Theme: System*.

*Kalau gagal:* System tetap gelap di desktop yang terang: desktop Anda tidak mengatur `color-scheme`. Pilih **Light** langsung.

## Pengaturan terminal

Kartu **Terminal** di **Settings** mengatur semua terminal Neximus (agen, Konsole, task). Ubah yang Anda inginkan,
lalu klik **Save**. **Cancel** mengembalikan yang tersimpan.

### Tema warna

1. Pilih tema di **Colour theme**:

| Tema | |
|---|---|
| **Auto (follow app)** | Warna Neximus, terang atau gelap mengikuti aplikasi (bawaan) |
| **Neximus**, **Neximus Light** | Warna khas aplikasi |
| **One Half Light**, **One Half Dark** | |
| **Dracula** | |
| **Catppuccin Mocha** | |
| **Tokyo Night** | |
| **Campbell (Windows)** | Warna Windows Terminal |

   *Yang terlihat:* **Preview** di bawahnya berubah: 16 warna, satu baris powerline, dan contoh perintah.
2. Klik **Save**.
   *Yang terlihat:* *Settings saved. Prompt changes apply to agents started from now on.* Terminal langsung berubah.

### Font dan ukuran font

- **Font size**: 11 sampai 20 px (bawaan 14 px). Langsung berlaku di semua terminal setelah **Save**.
- **Font**: terminal di aplikasi native selalu digambar dengan **JetBrains Mono** bawaan (versi Nerd Font, jadi
  glyph powerline dan ikon tampil tanpa memasang apa pun). Anda bisa memilih font lain (CaskaydiaCove Nerd Font Mono,
  JetBrainsMono Nerd Font Mono, MesloLGS NF, Cascadia Mono, Fira Code, Hack, DejaVu Sans Mono, ..., atau
  **Other (type a name)…**). Pilihan itu disimpan dan tampil di pratinjau, dan aplikasi Electron memakainya, tetapi
  terminal native untuk sementara tetap memakai JetBrains Mono. Catatan di bawah daftar menyebutkannya.
- Font bertanda *(not on this device)* belum terpasang. Neximus memeriksanya dengan `fc-match`.

Simbol yang tidak ada di font bawaan (misalnya sebagian simbol Claude Code) diambil dari font sistem
*Noto Sans Symbols 2*, *Noto Sans Symbols*, atau *DejaVu Sans*, kalau terpasang. Lihat
[Pemecahan masalah](action:help.open:tutorial:troubleshooting) kalau Anda melihat kotak kosong.

### Open terminal uses

**Open terminal uses (the Terminal button of an agent)** memilih program terminal desktop yang terbuka di jendelanya
sendiri: System default (`xdg-terminal-exec`), Konsole, GNOME Terminal, GNOME Console, Ptyxis, Xfce Terminal, Tilix,
kitty, Alacritty, foot, WezTerm, Ghostty, atau XTerm. Hanya yang terpasang yang muncul.

**Automatic** memakai program yang disebut di `$TERMINAL`, lalu terminal bawaan desktop Anda (Konsole di KDE; GNOME
Console, Ptyxis, atau GNOME Terminal di GNOME; Xfce Terminal di Xfce), lalu yang pertama ditemukan. Daftarnya
menunjukkan yang mana, misalnya *Automatic (Konsole)*.

*Kalau gagal:* *Automatic (none found)* berarti tidak ada terminal yang dikenal terpasang
([Pasang terminal](action:help.open:dep:terminal)).

## Gaya prompt

Prompt adalah yang ditampilkan shell agen sebelum kursor Anda. Pengaturan ini berlaku untuk agen yang dijalankan
setelah Anda mengklik **Save** (matikan dan nyalakan agen untuk melihatnya).

| Gaya | Hasilnya |
|---|---|
| **Neximus powerline (built in)** | Segmen berwarna di bash: agen, folder, branch git, exit code, lalu `❯` di baris berikutnya. Tidak perlu memasang apa pun. `~/.bashrc` Anda tetap dijalankan lebih dulu |
| **Oh My Posh** | Prompt dari [Oh My Posh](https://ohmyposh.dev), di bash. Abu-abu kalau `oh-my-posh` tidak ditemukan |
| **Plain (your own shell profile)** | Apa pun yang diatur `~/.bashrc` Anda sendiri |

Zsh dan fish tetap memakai prompt-nya sendiri di semua gaya.

### Memakai Oh My Posh

1. Pasang Oh My Posh: [Pasang Oh My Posh](action:help.open:dep:oh-my-posh), atau ikuti
   https://ohmyposh.dev/docs/installation/linux.
2. Jalankan ulang Neximus, supaya `oh-my-posh` ditemukan.
3. Di **Settings > Terminal**, pilih **Oh My Posh**.
4. Opsional: di **Oh My Posh theme (optional: theme file path or URL)**, ketik sebuah tema, misalnya
   `~/themes/atomic.omp.json`. Kosong berarti tema bawaan Oh My Posh.
5. Klik **Save**, lalu jalankan sebuah agen.
   *Yang terlihat:* prompt Oh My Posh di terminal agen.
   *Kalau gagal:* pilihannya tetap abu-abu: `oh-my-posh` tidak ada di `PATH` saat Neximus dijalankan. Kalau Anda
   memasangnya di `~/.local/bin`, pastikan folder itu ada di `PATH` di `~/.profile`, lalu logout dan login lagi.

## Nerd Font untuk terminal desktop

Terminal milik Neximus tidak butuh Nerd Font: font bawaannya sudah punya ikon. Pasang Nerd Font kalau Anda memakai
Oh My Posh atau ikon di terminal **desktop** (yang dibuka tombol Terminal), supaya simbolnya tampil sama.

[Pasang Nerd Font](action:help.open:dep:nerd-font)

**Arch, CachyOS, Manjaro:**

```bash
sudo pacman -S ttf-jetbrains-mono-nerd
```

**Debian, Ubuntu, Mint, Pop!_OS, Fedora, openSUSE**, dan lainnya: unduh dari https://www.nerdfonts.com/font-downloads
(misalnya *JetBrainsMono*), lalu:

```bash
mkdir -p ~/.local/share/fonts/JetBrainsMonoNerd
unzip ~/Downloads/JetBrainsMono.zip -d ~/.local/share/fonts/JetBrainsMonoNerd
fc-cache -f
```

Periksa apakah sudah terpasang:

```bash
fc-list | grep -i "JetBrainsMono Nerd"
```

Lalu pilih *JetBrainsMono Nerd Font Mono* di pengaturan terminal desktop Anda sendiri. Pakai varian **Mono**: varian
lain menggambar ikon selebar dua sel, menimpa huruf berikutnya.

`unzip` ada di paket `unzip` di semua distribusi di atas. `fc-cache` dan `fc-list` datang bersama fontconfig
([Pasang fontconfig](action:help.open:dep:fontconfig)).

## Terkait

- [Konsole](action:help.open:tutorial:konsole): tab terminal tanpa agen.
- [Pemecahan masalah](action:help.open:tutorial:troubleshooting): masalah teks dan font.
