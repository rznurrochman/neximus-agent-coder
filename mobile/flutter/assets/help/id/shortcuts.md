# Shortcut keyboard

Semua shortcut keyboard Neximus dalam satu halaman, menu demi menu.

## Di mana saja

| Tombol | Fungsinya |
|---|---|
| `Ctrl+K` | Command palette: menu, agen, aksi, tutorial ([selengkapnya](action:help.open:tutorial:palette)) |
| `Ctrl+S` | Simpan file yang terbuka di editor jendela agen |
| `Enter` / `Esc` | OK / Cancel di dialog (dialog isian teks dikonfirmasi dengan `Enter`) |
| tahan `Ctrl` | Sesaat kemudian, sebuah kartu menampilkan shortcut menu yang sedang dibuka dan shortcut ini; lepas `Ctrl` untuk menutupnya (matikan di Settings › General › Keyboard) |
| seret menu di rail | Memindahkannya ke atas atau ke bawah di dalam grupnya; klik kanan menu untuk membuka, memindah, atau menyembunyikannya |
| klik kanan sebuah baris | Aksinya (service, cron job, rule firewall, host proxy, site, mesin, proses…) |

Dari luar aplikasi (hotkey desktop, lihat [Hotkey global](action:help.open:tutorial:hotkey)):

| Perintah | Fungsinya |
|---|---|
| `neximus --palette` | Membawa Neximus ke depan dengan command palette terbuka |
| `neximus --show` | Membawa jendela ke depan |
| `neximus --open AGENT_ID` | Membuka jendela sebuah agen |

## Command palette

| Tombol | Fungsinya |
|---|---|
| ketik | Menyaring daftar (cukup huruf-hurufnya berurutan) |
| `↑` / `↓` | Memilih |
| `Enter` | Menjalankan baris yang dipilih |
| `Esc` | Menutup |

## Semua terminal (agen, Konsole, installer, task)

| Tombol | Fungsinya |
|---|---|
| `Ctrl+Shift+C` | Salin teks yang dipilih (memilih dengan mouse juga langsung menyalin) |
| `Ctrl+Shift+V` atau `Shift+Insert` | Tempel |
| `Shift+PageUp` / `Shift+PageDown` | Gulir mundur / maju satu layar |
| roda mouse | Gulir |
| `Ctrl+C` | Dikirim ke program (interrupt), seperti di terminal biasa |
| `Ctrl+Shift+F` | Cari di riwayat terminal: ketik, `Enter` hasil lebih lama, `Shift+Enter` lebih baru, `Esc` tutup |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0`, `Ctrl`+roda mouse | Ukuran teks terminal ini lebih besar / kecil / kembali |
| `Ctrl`+klik | Buka link atau path file di bawah pointer (`src/main.rs:42` membuka file di baris 42) |

## Semua text editor (file, Code, SQL, API, Notes, YAML, log…)

| Tombol | Fungsinya |
|---|---|
| `Ctrl+G` | Pergi ke baris (ketik `42`, atau `42:7` dengan kolom) |
| `Ctrl+Shift+L` | Nomor baris editor ini nyala / mati (sampai Neximus dibuka ulang) |
| klik nomor baris | Memilih baris itu; geser untuk beberapa baris, `Shift`+klik sampai baris itu |
| `Ctrl+Z` / `Ctrl+Y` atau `Ctrl+Shift+Z` | Undo / redo |
| `Ctrl+A` | Pilih semua |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Salin / potong / tempel |
| `Ctrl+/` | Jadikan komentar / batalkan (kode) |
| `Tab` / `Shift+Tab` | Indent / unindent baris yang dipilih |
| `Ctrl+Space` | Saran pelengkap |
| `Ctrl+←` / `Ctrl+→` | Pindah per kata (`Shift` sambil memilih) |
| `Ctrl+Backspace` / `Ctrl+Delete` | Hapus satu kata |
| `Home` / `End`, `Ctrl+Home` / `Ctrl+End` | Awal / akhir baris, awal / akhir teks |
| `Ctrl+↑` / `Ctrl+↓` | Gulir tanpa memindah kursor |
| `Ctrl`+roda mouse, `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Perbesar / perkecil / kembali |
| `Ctrl+S` | Simpan (editor file) |

Settings › General › **Text editor** memilih nomor baris untuk semua editor (On, Relative dari baris kursor, Off)
dan "Ln 12, Col 5" di pojok editor yang sedang aktif.

## Konsole

| Tombol | Fungsinya |
|---|---|
| `Ctrl+Shift+T` atau `Alt+Shift+T` | Tab baru |
| `Ctrl+Shift+W` atau `Alt+Shift+W` | Tutup tab |
| `Ctrl+Shift+→` atau `Ctrl+Tab` | Tab berikutnya |
| `Ctrl+Shift+←` atau `Ctrl+Shift+Tab` | Tab sebelumnya |
| `Alt+1` … `Alt+9` | Ke tab 1 sampai 9 |
| `Ctrl+Shift+D` | Bagi menjadi dua panel / gabungkan lagi |
| `Ctrl+Shift+O` | Pindah ke panel lainnya |
| `Ctrl+Shift+R` | Jalankan ulang program di tab |

## Peta Workspace

| Tombol | Fungsinya |
|---|---|
| roda mouse, atau `Ctrl` + gulir touchpad | Zoom di sekitar pointer |
| dua jari di touchpad | Menggeser peta |
| `+` / `-` | Perbesar / perkecil |
| `0` | Kembali ke tampilan awal |
| tombol panah | Menggeser peta |

## Files (dan file manager Docker / Podman)

| Tombol | Fungsinya |
|---|---|
| `Backspace` | Naik satu folder |
| `Delete` | Hapus file yang dipilih |
| `F2` | Ganti nama |
| `F4` | Edit file (menu Files) |
| `F5` | Muat ulang |
| `Ctrl+A` | Pilih semua |
| `Ctrl+Klik` / `Shift+Klik` | Tambah ke pilihan / pilih satu rentang |
| `Ctrl+S` | Simpan, di editor file |
| `Esc` | Tutup editor file |

## SQL

Editor:

| Tombol | Fungsinya |
|---|---|
| `Ctrl+Enter` | Jalankan statement di posisi kursor (atau teks yang dipilih) |
| `Alt+X` | Jalankan seluruh skrip |
| `Ctrl+Shift+E` | Explain statement di posisi kursor (Shift+klik **Explain**: jalankan dan ukur) |
| `Ctrl+Space` | Lengkapi nama tabel dan kolom |
| `Ctrl+S` | Simpan sebagai skrip |

Pohon koneksi: `F5` memuat ulang node yang dipilih, `Delete` men-drop tabel, view, procedure, function, sequence atau trigger yang dipilih (setelah konfirmasi).

Grid hasil:

| Tombol | Fungsinya |
|---|---|
| tombol panah | Pindah antar sel (`Ctrl` + panah: ke ujung) |
| `Home` / `End` | Kolom pertama / terakhir (`Ctrl`: baris pertama / terakhir) |
| `PageUp` / `PageDown` | Satu halaman ke atas / bawah |
| `Tab` / `Shift+Tab` | Sel berikutnya / sebelumnya |
| `Enter`, `F2`, atau langsung mengetik | Edit sel |
| `Esc` | Batalkan edit |
| `F4` | Buka nilai di penampil yang lebih besar |
| `Delete` | Isi sel dengan NULL (tabel yang bisa diedit) |
| `Ctrl+Delete` | Hapus baris yang dipilih |
| `Ctrl+C` | Salin sel |
| `Ctrl+Shift+C` | Salin beserta nama kolom |
| `Ctrl+E` | Buka baris sebagai form |
| `Ctrl+A` | Pilih semua |

## Git

| Tombol | Fungsinya |
|---|---|
| `Ctrl+Enter` | Commit (di kolom ringkasan atau pesan) |
| `Esc` | Tutup diff atau dialog di atasnya |

## Publish (editor flow)

| Tombol | Fungsinya |
|---|---|
| `Ctrl+Z` | Undo |
| `Ctrl+Y` atau `Ctrl+Shift+Z` | Redo |
| `Ctrl+A` | Pilih semua node |
| `Ctrl+D` | Duplikat pilihan |
| `Delete` | Hapus pilihan |
| `Tab` atau `N` | Tambah node (setelah node yang dipilih) |
| `0` | Tampilkan seluruh flow |
| `Esc` | Kosongkan pilihan |
| roda mouse / seret latar | Zoom / geser |

## Menu System (Services, Cron Jobs, Firewall, Proxy, Sites)

| Tombol | Fungsinya |
|---|---|
| `F5` | Baca ulang daftar dari mesinnya |
| `Ctrl+F` | Cari |
| `Ctrl+N` | Baru (service, job, rule, host, site) |
| `Ctrl+L` | Log cron (Cron Jobs) |

## Monitor, Settings, Help

| Tombol | Fungsinya |
|---|---|
| `Esc` | Monitor: kembali ke semua mesin |
| `Ctrl+F` | Monitor: saring proses · Help: cari |
| `Alt+1` / `Alt+2` | Monitor: tab Machines / tab Guard |
| `Ctrl+S` | Settings: simpan pengaturan terminal |
| `F5` | Help: periksa ulang dependency |
