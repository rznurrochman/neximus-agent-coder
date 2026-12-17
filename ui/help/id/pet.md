# Virtual pet

Seekor kera berkacamata di antara dua kurung kurawal, yang menunjukkan keadaan agen Anda dan memberi tahu saat ada yang selesai.

## Arti tingkahnya

| Pet | Artinya |
|---|---|
| Melihat-lihat, berkedip, berjalan sebentar | Tidak ada yang berlangsung |
| Melihat ke bawah dan kurungnya bergerak | Ada agen yang bekerja |
| Bergembira, dengan gelembung `NAMA: your turn` | Agen selesai dan giliran Anda (setelah bekerja minimal 5 detik) |
| Alis terangkat dan tanda `?` | Ada agen yang menunggu Anda |
| Mata silang, dengan gelembung `NAMA exited` | CLI sebuah agen berakhir |
| Tidur (`z z z`) | Sepi selama 3 menit |

Pet tidak memberi tahu soal agen yang sedang Anda lihat.

## Yang bisa Anda lakukan

- **Seret** ke mana saja. Setiap monitor mengingat posisinya sendiri.
- **Klik**: membuka agen di gelembung; kalau tidak ada, agen yang menunggu Anda; kalau tidak ada juga, agen yang
  sedang bekerja. Kalau tidak ada yang bisa dibuka, pet hanya senang.
- **Klik kanan**: membuka Settings.

Klik di samping pet diteruskan ke jendela di bawahnya, dan pet tidak pernah mengambil keyboard.

## Settings > Virtual pet

- **Show the pet** menampilkan atau menyembunyikannya.
- **Float over the desktop**: kalau dimatikan, pet tetap di dalam jendela Neximus.
- **Corner** menaruhnya di salah satu dari empat sudut; **Size** dan **monitor** ada di dekatnya.
- **Walks around** dan **Message bubbles** mematikan jalan-jalan dan gelembung pesan.

## Di mana pet melayang

| Desktop | Tempat |
|---|---|
| niri, Hyprland, Sway, KDE Plasma (Wayland) | Di atas desktop dan jendela lain, juga saat jendela Neximus ditutup ke tray. Jendela layar penuh menutupinya. |
| GNOME, X11 | Di dalam jendela Neximus: desktop ini tidak mengizinkan aplikasi menaruh jendela seperti itu. |

## Di aplikasi Android

Pet yang sama melayang di atas semua menu aplikasi (tidak di atas aplikasi lain) dan mengikuti agen di Neximus yang
dipasangkan. Seret ke mana saja; ketuk untuk membuka agennya. Pet menyingkir saat keyboard terbuka. Pengaturannya di
**Settings > This phone > Virtual pet**.

*Kalau tidak muncul:* periksa **Show the pet**, lalu pilih sebuah sudut: pet akan kembali terlihat.

Lihat juga: [Ikon tray dan notifikasi](action:help.open:tutorial:tray).
