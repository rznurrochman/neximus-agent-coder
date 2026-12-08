# Files: SFTP, FTP, dan file lokal

Pengelola file dua panel: komputer ini di kiri, server yang disimpan di kanan, lengkap dengan upload, download, dan editor teks.

## Yang Anda perlukan

- Server yang disimpan di menu **SSH** ([Tutorial SSH](action:help.open:tutorial:ssh)). **Protocol**-nya menentukan
  cara Files menjangkaunya:
  - **SSH (terminal + SFTP files)**: file lewat SFTP, dengan login yang sama seperti terminal (kata sandi, file
    kunci, alias `~/.ssh/config`, ssh-agent, ProxyJump / ProxyCommand dari alias);
  - **FTP**, **FTPS (explicit TLS)** atau **FTPS (implicit TLS, port 990)**: hanya file, tanpa terminal.
- Untuk SFTP tidak ada yang perlu dipasang di server: subsistem SFTP dari server SSH sudah cukup (aktif secara bawaan
  di OpenSSH).

[Buka Files](action:nav.files)

## Bagian layar

| Bagian | Isinya |
|---|---|
| Pemilih server (atas) | Server-server Anda, dengan **Connect** / **Disconnect** |
| **This machine** (panel kiri) | File lokal Anda. **root: off** beralih ke mode root |
| **Server** (panel kanan) | File di server yang terhubung |
| Bilah tiap panel | Naik satu folder, folder home / folder awal, kotak path, refresh, **+ Folder** |
| Tombol tiap panel | **Upload ▶** (kiri) atau **◀ Download** (kanan), **Edit**, **Rename**, **Chmod**, **Delete** |
| **Transfers** (bawah) | Setiap transfer dengan progresnya, total kecepatan **▲** upload dan **▼** download, serta **Clear finished** |

Di jendela yang sempit, kedua panel ditampilkan atas-bawah.

## Terhubung ke server

1. Buka menu **Files**.
   *Yang terlihat:* folder home lokal Anda di kiri. Panel kanan meminta Anda terhubung.
2. Pilih server di pemilih di bagian atas.
3. Klik **Connect**. (Tombol **Files** di kartu server pada menu SSH melakukan hal yang sama.)
4. Pertama kali, Neximus menampilkan fingerprint host key server (*Trust this server?*). Periksa lalu klik **Trust
   and connect**. Kunci yang sudah ada di `~/.ssh/known_hosts` langsung dipercaya tanpa bertanya.
   *Yang terlihat:* *Connected to ...* dan file server di panel kanan, di **Start folder for Files** atau folder
   login Anda.

*Kalau gagal:*
- *No saved servers. Add one in the SSH menu (SSH, FTP or FTPS).*: tambahkan server dulu.
- *Host key changed*: server dipasang ulang, atau ada pihak lain di tengah jalan. Klik **Trust the new key** hanya
  kalau Anda tahu alasannya.
- Kesalahan login: klik **Test** di kartu server pada menu SSH untuk melihat masalahnya (kata sandi, kunci, host,
  port).
- Untuk FTPS dengan sertifikat self-signed, centang **Accept a self-signed TLS certificate** di pengaturan server.

Sesi Files tertutup sendiri setelah 20 menit tidak dipakai (tidak pernah saat ada transfer).

## Berpindah folder

- Klik dua kali sebuah folder untuk membukanya.
- Ketik path di kotak path lalu tekan `Enter`.
- `Backspace` atau tombol panah atas naik satu folder.
- Tombol **~** ke folder home Anda (kiri) atau folder awal server (kanan).
- `F5` atau tombol refresh memuat ulang panel.
- Klik untuk memilih, `Ctrl`+klik dan `Shift`+klik untuk memilih beberapa, `Ctrl+A` memilih semua.
- Klik kanan sebuah item untuk menu: **Open** / **Edit**, **Upload** / **Download**, **Rename...**, **Chmod...**,
  **Delete**, **Copy path**, **New folder...**, **Select all**, **Refresh**. Di panel lokal juga ada **Open with
  default app**, **Show in file manager** dan **Open terminal here**.

## Upload dan download

1. Di kiri, buka folder lokal yang berisi file Anda.
2. Di kanan, buka folder tujuan di server.
3. Pilih file atau folder di kiri.
4. Klik **Upload ▶**.
   *Yang terlihat:* *Sending N items to ...* dan satu baris per file di **Transfers**.
5. Untuk download, pilih item di kanan lalu klik **◀ Download**. Item masuk ke folder lokal yang sedang terbuka.

Cara lain untuk transfer:
- klik dua kali sebuah file: file pindah ke sisi lain (file lokal di-upload, file server di-download);
- seret item ke panel lain, atau ke sebuah folder di panel itu;
- jatuhkan (drop) file dari pengelola file desktop Anda ke panel server.

Folder disalin lengkap dengan seluruh isinya.

Kalau nama yang sama sudah ada di sisi lain, dialog **Already there** bertanya: **Overwrite** atau **Skip those**.

### Daftar Transfers

- Setiap transfer menampilkan arah, progres, ukuran, kecepatan, dan sisa waktu. **✕** membatalkannya.
- Paling banyak 2 transfer berjalan bersamaan per server; sisanya menunggu di antrean.
- Strip di atas daftar menggambar setiap transfer sebagai truk kecil yang membawa kotak berwarna server: upload
  melaju ke server, download kembali. **✓** berarti selesai, **!** merah berarti gagal.
- **Clear finished** menghapus baris yang sudah selesai.

*Kalau gagal:* *Connect to a server first.* atau *Open a folder on the server first.*: hubungkan server dan buka
folder di kedua sisi. Transfer yang berhenti dengan **!** menampilkan kesalahannya di barisnya (ruang penuh, izin
ditolak...).

## Ganti nama, folder baru, izin, hapus

1. Pilih satu item lalu klik **Rename** (atau tekan `F2`). Ketik nama baru lalu klik **Rename**.
2. Klik **+ Folder** untuk membuat folder di folder yang terbuka. Ketik namanya lalu klik **Create**.
3. Pilih item lalu klik **Chmod**. Ketik **Mode** sebagai 3 atau 4 digit oktal, misalnya `755` atau `644`, lalu
   klik **Apply**.
4. Pilih item lalu klik **Delete** (atau tekan `Delete`).
   - Di komputer ini, item masuk ke **Trash** desktop (*Move to Trash*).
   - Di server, penghapusan bersifat permanen: dialog bertanya dulu (*This cannot be undone.*).

*Kalau gagal:* *Mode must be 3 or 4 octal digits, e.g. 755.*: perbaiki mode-nya. *Permission denied* di server: user
SSH tidak boleh mengubah file itu; masuk sebagai user yang boleh, atau pakai root (lihat di bawah untuk file lokal).

## Mengedit file teks

1. Pilih satu file teks, di sisi mana pun.
2. Klik **Edit** (atau tekan `F4`, atau klik kanan > **Edit**).
   *Yang terlihat:* jendela editor dengan nomor baris dan pewarnaan sesuai jenis file.
3. Ubah teksnya.
4. Tekan `Ctrl+S` atau klik **Save (Ctrl+S)**.
   *Yang terlihat:* *Saved ...*. File aslinya yang ditulis, jadi pemilik dan izinnya tetap.
5. Tekan `Esc` atau klik **Close** untuk menutup editor. Kalau ada perubahan yang belum disimpan, editor bertanya
   *Close ... without saving?*.

Editor membuka file teks UTF-8 sampai 5 MB.

*Kalau gagal:* *... is too big to edit here (limit 5 MB).*, *... looks like a binary file.* atau *... is not UTF-8
text...*: dialog **Cannot edit here** menawarkan **Download** untuk file server; buka dengan program lain.

## Bekerja sebagai root di komputer ini

Beberapa file lokal (di `/etc`, `/var`, home user lain) memerlukan root.

1. Klik **root: off** di atas panel lokal.
2. Ketik kata sandi sudo Anda saat diminta. Neximus hanya menyimpannya di memori.
   *Yang terlihat:* tombolnya menyala, dan tooltip-nya menulis *Working as root on this machine (through sudo)*.
3. Jelajahi, edit, ganti nama, chmod, dan hapus seperti biasa.
4. Klik tombol itu lagi untuk kembali ke user Anda sendiri.

Sebagai root, tidak ada yang masuk ke Trash: penghapusan bersifat permanen. Transfer sebagai root juga memerlukan
kata sandi sudo.

*Kalau gagal:* *sudo* harus terpasang dan user Anda harus diizinkan memakainya:
[Pasang sudo](action:help.open:dep:sudo). Pengaturan sudo ada di **Settings**.

## Tombol

| Tombol | Fungsi |
|---|---|
| `Backspace` | Naik satu folder |
| Klik dua kali | Buka folder, atau kirim file ke sisi lain |
| `F2` | Ganti nama |
| `F4` | Edit |
| `F5` | Refresh |
| `Delete` | Hapus |
| `Ctrl+A` | Pilih semua |
| `Ctrl+S` | Simpan (di editor) |
| `Esc` | Tutup editor |

## Lihat juga

- [SSH dan SSH Keys](action:help.open:tutorial:ssh)
- [Container: file di dalam container](action:help.open:tutorial:containers)
- [Pemecahan masalah](action:help.open:tutorial:troubleshooting)
