# SSH dan SSH Keys

Simpan server Anda, buka sesi terminal ke server itu, lalu buat dan pasang kunci SSH supaya bisa masuk tanpa kata sandi.

## Yang Anda perlukan

- OpenSSH client (`ssh`, `ssh-keygen`) di komputer ini:
  [Pasang OpenSSH](action:help.open:dep:ssh). Tanpa program ini, menu SSH menulis *No SSH client was found*: Anda
  tetap bisa menyimpan server, tapi belum bisa terhubung.
- Server yang bisa dijangkau, dengan akun di server itu (kata sandi, atau kunci yang boleh Anda pakai).

Server yang disimpan dipakai bersama oleh banyak menu: **Files** (SFTP / FTP), **Docker**, **Podman**, **Publish**,
**SQL** (tunnel SSH), **Services**, **Cron Jobs**, **Firewall**, **Proxy**, **Sites** dan **Monitor**. Simpan sekali,
pakai di mana saja.

[Buka SSH](action:nav.ssh) · [Buka SSH Keys](action:nav.keys)

## Menu SSH

| Bagian | Isinya |
|---|---|
| **SSH servers** (kiri) | Satu kartu per server: warna, nama, status, `user@host:port`, dan tombol **Connect**, **Files**, **Test**, **Edit**, **Duplicate**, **Delete** |
| Kotak pencarian | Mencari server menurut nama, host, atau user |
| **↻** | Membaca ulang daftar server yang disimpan |
| Tab (kanan) | Satu tab per sesi yang terbuka |
| Kepala sesi | Status, **Connect** / **Disconnect** / **Reconnect**, baris perintah ssh, dan tombol salin, tempel, buka server di **Files**, pisahkan sesi ke jendela sendiri, dan maksimalkan |

Di jendela yang sempit, daftar server dan sesi ditampilkan atas-bawah.

## Menambah server

1. Klik **+ Add server** di bagian atas jendela.
   *Yang terlihat:* dialog **Add server**.
2. Biarkan **Protocol** pada **SSH (terminal + SFTP files)**. (FTP dan FTPS hanya untuk transfer file, lihat
   [Files](action:help.open:tutorial:files).)
3. Opsional: kalau Anda sudah punya entri `Host` di `~/.ssh/config`, pilih di **Fill in from ~/.ssh/config**.
   Kolom-kolomnya terisi sendiri.
4. Ketik **Host**: nama seperti `example.com`, alamat seperti `10.0.0.5`, atau alias dari `~/.ssh/config`.
5. Ketik **Port** kalau bukan `22`.
6. Ketik **Username**, misalnya `root` atau user Anda di server.
7. Pilih cara masuk (lihat bagian berikut): **Password (optional)**, **Private key file**, atau tidak diisi (ssh
   lalu memakai `~/.ssh/id_*` dan ssh-agent).
8. Opsional: **Name** (bawaannya `user@host`) dan warna.
9. Opsional: **Extra ssh options** dan **Remote command** (lihat *Lanjutan* di bawah).
10. Opsional: **Start folder for Files**, folder yang dibuka menu Files di server ini (misalnya `/var/www`).
11. Klik **Save**, atau **Save & connect** untuk langsung membuka sesi.
    *Yang terlihat:* kartu server di daftar.

*Kalau gagal:* untuk memeriksa pengaturan tanpa membuka terminal, klik **Test** di kartu. *It works: ... accepted the
login as ...* berarti host, user, dan kata sandi atau kuncinya benar. Pesan lain menjelaskan masalahnya (kata sandi
salah, host tidak ditemukan, port tertutup).

## Kata sandi atau kunci

### Dengan kata sandi

- Ketik di **Password (optional)**. **Show** menampilkan yang Anda ketik.
- Kata sandi dienkripsi sehingga hanya akun Anda di komputer ini yang bisa membacanya (kunci di
  `~/.config/neximus`).
- Neximus mengetikkannya hanya di prompt login ssh. Prompt lain seperti `sudo` tidak dijawab.
- Kosongkan kolom ini kalau Anda ingin mengetik kata sandi sendiri di terminal setiap kali.
- Saat mengubah server tanpa mengganti kata sandi, biarkan kolomnya kosong (*Saved (empty = keep)*). Centang **Remove
  the saved password** untuk menghapusnya.
- **Copy password** di kartu menyalin kata sandi yang disimpan ke clipboard.

### Dengan kunci (lebih aman)

1. Buat kunci di **SSH Keys** lalu pasang di server (lihat *SSH Keys* di bawah). Pemasangan itu juga bisa langsung
   mengatur kunci untuk server tersebut.
2. Atau pilih kuncinya sendiri di **Private key file**: pilih salah satu kunci Anda di daftar, ketik path seperti
   `~/.ssh/id_ed25519`, atau klik **Browse...**.
3. Kosongkan **Private key file** agar ssh mencoba `~/.ssh/id_ed25519`, `id_ecdsa`, `id_rsa`, dan kunci yang dimuat di
   ssh-agent.

## Terhubung dan memakai terminal

1. Klik **Connect** di kartu server (atau **Save & connect** di dialog).
   *Yang terlihat:* tab dengan nama server dan terminal yang menjalankan `ssh`.
2. Pertama kali, ssh bertanya apakah host key server dipercaya. Ketik `yes` di terminal lalu tekan `Enter`.
3. Masuk (login). Dengan kata sandi tersimpan atau kunci, ini terjadi sendiri; kalau tidak, ketik kata sandi Anda.
   *Yang terlihat:* prompt shell server.
4. Bekerja seperti di terminal biasa. Memilih teks langsung menyalinnya; `Ctrl+Shift+C` / `Ctrl+Shift+V` untuk
   salin dan tempel; `Shift+PageUp` / `Shift+PageDown` untuk menggulir ke belakang.
5. Buka server lain: masing-masing mendapat tab sendiri. Klik tab untuk berpindah.
6. Sesi tetap berjalan saat Anda pindah ke menu lain. Klik **Open** di kartu untuk kembali ke sesinya.
7. Klik **Disconnect** untuk mengakhiri sesi. **Reconnect** membukanya lagi.

Kepala sesi punya tombol lain:
- tombol folder membuka server di menu **Files**;
- tombol pop-out membuka sesi di jendela sendiri (misalnya di monitor lain);
- tombol perbesar memaksimalkan terminal.

*Kalau gagal:*
- *Permission denied*: user salah, kata sandi salah, atau kunci belum terpasang di server. Pakai **Test**, lalu
  **SSH Keys > Install on server**.
- *Connection refused* atau timeout: host atau port salah, server mati, atau firewall memblokir port 22.
- *WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED*: server dipasang ulang, atau ada pihak lain di tengah jalan.
  Kalau Anda tahu alasannya, hapus kunci lama di **SSH Keys > known_hosts** (**Forget host...**) lalu hubungkan lagi.

## Panel Bantuan: perintah, runbook, kesehatan

Tombol **?** di atas terminal (atau **Help** di bar tab, **F1**, **Ctrl+Shift+H**) membuka panel di samping terminal
(di bawahnya kalau jendela sempit) berisi apa yang dibutuhkan untuk merawat server.

- **Perintah**: sekitar 130 perintah dan script siap pakai dalam 9 kelompok (kesehatan sistem, log, service,
  jaringan, keamanan, paket, Docker, backup, script). Cari, atau pilih kelompok, *Favorit*, *Riwayat kirim* atau
  *Punya saya*.
  - **Kirim** mengetik perintah ke terminal **tanpa Enter**: baca dulu, lalu tekan Enter sendiri.
  - Nilai bertanda `{{nama}}` (service, path, port...) ditanyakan dulu lewat form kecil. Centang *Ingat nilai ini*
    atau pakai tombol **Variabel** di atas untuk menyimpan nilai per server; berikutnya terisi otomatis.
  - Perintah **bahaya** (hapus, restart, prune...) ditanya sekali lagi. Kalau server tidak punya program yang
    dibutuhkan (docker, ufw...) atau login tidak bisa menjadi root, kartunya memberi tahu sebelum dikirim.
  - **ⓘ** menjelaskan setiap bagian dan flag; tombol jam menjadwalkannya di **Cron Jobs**; tombol jaringan
    menjalankannya di **banyak server**; **⋮** menyalinnya ke perintah Anda supaya bisa diubah.
- **Distro dideteksi** saat terhubung (Debian/Ubuntu → apt, ufw; RHEL/Rocky/Alma → dnf, firewalld); sebelum itu
  kedua varian ditampilkan.
- **Runbook**: langkah pemeriksaan untuk masalah umum (disk penuh, website mati, CPU tinggi, memori habis, service
  tidak mau jalan, SSL hampir habis, brute force, disk lambat, setelah reboot). Centang langkah yang sudah
  dikerjakan; centangnya disimpan per server.
- **Kesehatan**: sekali klik membaca CPU, memori, swap, disk, inode, service gagal, update tertunda dan reboot di
  belakang layar, ditampilkan sebagai kartu hijau / kuning / merah. *Ke Notes* menyimpan laporannya.
- **Banyak server**: centang server, tulis satu perintah, **Jalankan**: berjalan paralel lewat koneksi masing-masing
  server dan hasilnya tampil berdampingan (salin atau simpan ke Notes).
- **AI**: tulis apa yang dibutuhkan; agen CLI di mesin ini (claude, codex atau gemini) menuliskan perintahnya untuk
  server ini. Tidak ada yang dijalankan otomatis.
- **Punya saya**: **+** menambah perintah sendiri, tombol panah mengimpor dan mengekspornya sebagai JSON untuk tim;
  ikut tersinkron ke mesin lain lewat Settings › Sync.
- Tombol catatan di atas menyimpan baris terakhir terminal ke **Notes** (dengan keterangan pekerjaan), untuk log
  insiden atau maintenance.

## Lanjutan: jump host, tunnel, remote command

- **Extra ssh options** ditambahkan ke baris perintah `ssh`, misalnya:
  - `-J bastion` untuk lewat jump host,
  - `-L 8080:localhost:80` untuk meneruskan port,
  - `-o ServerAliveInterval=30` agar koneksi yang diam tidak terputus.
- **Remote command** dijalankan menggantikan login shell, misalnya `tmux new -A -s main` agar selalu masuk ke sesi
  tmux yang sama.
- Menu lain (Files, Docker, Podman, Publish, tunnel SQL...) tidak memakai **Extra ssh options**. Untuk jump host di
  sana, buat alias `Host` di **SSH Keys > config** dengan **ProxyJump**, lalu ketik alias itu sebagai **Host** server.
  `ProxyCommand` di `~/.ssh/config` (misalnya `cloudflared access ssh --hostname %h`) bekerja dengan cara yang sama.

Contoh alias config dengan jump host:

```bash
Host web
    HostName 10.0.0.12
    User deploy
    ProxyJump bastion
```

## Mengubah, menggandakan, dan menghapus server

- **Edit** membuka dialog yang sama (**Edit server**).
- **Duplicate** membuat salinan bernama *... copy*, berguna untuk user kedua di host yang sama.
- **Delete** menanyakan *Sure?*: klik sekali lagi untuk menghapus server.

## SSH Keys

Menu **SSH Keys** menampilkan folder `~/.ssh` Anda dalam empat tab:

| Tab | Isinya |
|---|---|
| **My keys** | Pasangan kunci Anda: jenis, fingerprint, berpassphrase atau tidak, server dan host config mana yang memakainya |
| **authorized_keys** | Siapa yang boleh masuk ke komputer *ini* dengan kunci |
| **known_hosts** | Server yang dipercaya komputer ini (host key-nya) |
| **config** | Alias `Host` di `~/.ssh/config`, dalam bentuk formulir atau teks (**Edit as text**) |

### Membuat kunci

1. Buka **SSH Keys** dan tetap di **My keys**.
2. Klik **+ New key**.
   *Yang terlihat:* dialog **New SSH key**.
3. Biarkan **Type** pada **ED25519 (recommended)**. Pilih RSA atau ECDSA hanya kalau server lama memerlukannya
   (lalu pilih **Size**).
4. Periksa **File name** (di `~/.ssh`) dan **Comment** (tampil di server, misalnya siapa dan komputer mana).
5. Opsional tapi disarankan: ketik **Passphrase** dua kali. Passphrase melindungi kunci kalau filenya tersalin.
6. Klik **Create key**.
   *Yang terlihat:* kunci baru di **My keys**, beserta fingerprint-nya.

*Kalau gagal:* *ssh-keygen was not found* berarti OpenSSH client belum terpasang:
[Pasang OpenSSH](action:help.open:dep:ssh). *The two passphrases are not the same.*: ketik ulang keduanya.

### Menyalin kunci publik ke server

1. Di kartu kunci, klik **Install on server**.
   *Yang terlihat:* dialog **Install ... on a server**.
2. Pilih **Server** (salah satu server SSH yang disimpan).
3. Biarkan **Also use this key for the server** tercentang, supaya SSH, Files, dan menu lain masuk dengan kunci ini
   mulai sekarang.
4. Klik **Install**.
5. Kalau server meminta kata sandi, dialog menulis *The server needs a password for this login.* Ketik di
   **Password for this login (used once, not saved)** lalu klik **Install** lagi.
   *Yang terlihat:* *... is installed on ...* (atau *... already had ...*). Kunci tidak pernah ditambahkan dua kali.
6. Klik **Test login** di kartu kunci dan pilih servernya. Ini masuk hanya dengan kunci tersebut: tanpa kata sandi
   tersimpan, tanpa ssh-agent, tanpa kunci lain.
   *Yang terlihat:* *It works. ... accepted ...*. *Not accepted ...* berarti kunci belum ada di server: dialog lalu
   menawarkan **Install on ...**.

*Kalau gagal:* *Not installed: the server's host key was not trusted.*: terima host key saat ditanya. *That password
did not work.*: periksa kata sandinya, atau masuk sekali dengan **Connect** untuk memastikan.

Untuk memberikan kunci ke orang lain (atau menempelkannya di panel hosting), klik **Copy public key**: baris `.pub`
akan tersalin.

### Mengimpor kunci

1. Klik **Import key...** di bagian atas **SSH Keys**.
2. Pilih file kuncinya (kunci privat atau `.pub`).
3. Beri **Name in ~/.ssh** lalu klik **Import**.
   *Yang terlihat:* kunci tersebut di **My keys**.

### Aksi lain pada kunci

Tombol **⋯** di kartu kunci berisi **Edit comment**, **Change passphrase** / **Add a passphrase**, **Make .pub**
(kalau bagian publiknya tidak ada), **Show private key...** (setelah peringatan; hanya untuk memindahkannya ke
komputer lain milik Anda) dan **Delete (to the trash)**.

Peringatan di kartu:
- *Others can read it ... ssh refuses such keys*: klik **Fix (600)**.
- *No .pub file*: klik **Make .pub**.

### authorized_keys, known_hosts, dan config

- **authorized_keys:** **+ Add key** mengizinkan sebuah kunci publik masuk ke komputer ini (tempel barisnya, atau
  pilih salah satu kunci Anda). Sakelar di tiap baris mematikannya tanpa menghapus (barisnya diberi komentar).
  **Remove** menghapusnya.
- **known_hosts:** ketik host di kotak pencarian untuk menemukan entrinya (termasuk yang di-hash). **Forget host...**
  menghapus semua entri sebuah host, seperti `ssh-keygen -R`: lakukan ini setelah server dipasang ulang.
- **config:** **+ Add host** membuat alias `Host` dengan **HostName**, **Port**, **User**, **ProxyJump (optional)**,
  **IdentityFile**, dan opsi lain. Setelah itu `ssh web` (dan kolom **Host** server yang disimpan) bisa memakai nama
  pendek itu. **Edit as text** mengedit seluruh file; **Save config** menyimpannya.

## Lihat juga

- [Files: SFTP dan FTP](action:help.open:tutorial:files)
- [Menyiapkan VPS](action:help.open:tutorial:vps-setup)
- [Pemecahan masalah](action:help.open:tutorial:troubleshooting)
