# Hotkey global

Pasang sebuah tombol di desktop Anda ke `neximus.AppImage --palette` untuk membuka command palette dari mana saja, juga saat Neximus tersembunyi.

## Cara kerjanya

Hanya satu Neximus yang berjalan per user. Saat Anda menjalankannya untuk kedua kalinya, proses baru menyerahkan
permintaannya ke Neximus yang sudah berjalan lalu langsung keluar:

| Perintah | Yang dilakukan Neximus yang sedang berjalan |
|---|---|
| `neximus.AppImage` atau `neximus.AppImage --show` | Menampilkan jendelanya dan membawanya ke depan. |
| `neximus.AppImage --palette` | Menampilkan jendelanya dan membuka command palette. |
| `neximus.AppImage --open AGENT_ID` | Menampilkan jendelanya, pindah ke Workspace, dan membuka jendela agen itu. |

Kalau Neximus belum berjalan, perintah tersebut menjalankannya; `--palette` lalu juga membuka palette. `--open` hanya
berfungsi kalau Neximus sudah berjalan: kalau belum, Neximus hanya dijalankan.

Wayland tidak memberi aplikasi pintasan global sendiri, jadi tombolnya dipasang di desktop Anda, yang lalu menjalankan
perintah tersebut.

> Pakai path lengkap di pengaturan desktop: `/home/<anda>/.local/bin/neximus.AppImage`. Sebagian desktop tidak
> mengerti `~`.

## Hyprland

1. Buka `~/.config/hypr/hyprland.conf`.
2. Tambahkan:

   ```ini
   bind = SUPER, N, exec, ~/.local/bin/neximus.AppImage --palette
   ```

3. Simpan. Hyprland memuat ulang file-nya sendiri (atau jalankan `hyprctl reload`).
4. Tekan `Super+N`.

*Yang terlihat:* jendela Neximus dengan command palette terbuka.

*Kalau gagal:* periksa di `hyprctl binds` bahwa tombol itu tidak dipasang dua kali, dan bahwa path-nya benar:
jalankan perintahnya di terminal.

Pemasangan lain, misalnya satu agen di `Super+Shift+N` (ganti `AGENT_ID` dengan ID agen, lihat di bawah):

```ini
bind = SUPER SHIFT, N, exec, ~/.local/bin/neximus.AppImage --open AGENT_ID
```

## KDE Plasma 6

1. Buka **System Settings > Keyboard > Shortcuts**.
2. Klik **Add New** lalu pilih **Command or Script…**.
3. Command: `/home/<anda>/.local/bin/neximus.AppImage --palette`. Name: `Neximus palette`.
4. Klik tombol shortcut, tekan tombol yang Anda inginkan (misalnya `Meta+N`), lalu klik **Apply**.
5. Tekan tombolnya.

*Yang terlihat:* jendela Neximus dengan command palette terbuka.

*Kalau gagal:* Plasma memberi tahu kalau tombol itu sudah dipakai pintasan lain: pilih tombol lain.

## GNOME

1. Buka **Settings > Keyboard**.
2. Klik **View and Customize Shortcuts**, lalu **Custom Shortcuts**, lalu **+** (atau **Add Shortcut**).
3. Name: `Neximus palette`. Command: `/home/<anda>/.local/bin/neximus.AppImage --palette`.
4. Klik **Set Shortcut…**, tekan tombolnya (misalnya `Super+N`), lalu klik **Add**.
5. Tekan tombolnya.

*Yang terlihat:* jendela Neximus dengan command palette terbuka.

*Kalau gagal:* GNOME kadang hanya menampilkan pemberitahuan `Neximus Agent Coder is ready` alih-alih memunculkan
jendelanya (GNOME melindungi Anda dari jendela yang merebut fokus). Klik pemberitahuan itu, atau pakai `Super` untuk
berpindah ke jendelanya.

## Menemukan ID agen (untuk --open)

ID-nya ada di variabel `NEXIMUS_AGENT_ID` di terminal milik agen itu:

1. Buka jendela agen.
2. Klik **+** di atas terminal (tab terminal baru).
3. Jalankan:

   ```bash
   echo "$NEXIMUS_AGENT_ID"
   ```

*Yang terlihat:* ID seperti `3f2c8a1e-7b4d-4c1a-9e2f-5a6b7c8d9e0f`.

Atau tampilkan semua agen beserta ID-nya dari database (hanya membaca):

```bash
sqlite3 -readonly ~/.local/share/neximus/neximus.db "SELECT id, json_extract(data, '$.name') FROM items WHERE collection = 'agents';"
```

## Desktop lain

Desktop atau tool apa pun yang bisa menjalankan perintah lewat tombol bekerja dengan cara yang sama: sxhkd, Sway
(`bindsym $mod+n exec ...`), XFCE (**Keyboard > Application Shortcuts**), Cinnamon
(**Keyboard > Shortcuts > Custom Shortcuts**).

Lihat juga: [Command palette](action:help.open:tutorial:palette).
