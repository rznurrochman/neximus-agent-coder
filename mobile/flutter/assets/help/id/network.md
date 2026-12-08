# Firewall, Proxy, dan Sites

Kelola firewall (ufw, firewalld, atau iptables), host reverse proxy nginx dengan sertifikat, dan situs statis atau PHP, di komputer ini atau server Linux lewat SSH.

## Tempat menu ini bekerja

Menu **Firewall**, **Proxy**, dan **Sites** bekerja di **This machine** atau di server **SSH** tersimpan yang
menjalankan Linux. Ketiganya berbagi server yang dipilih di bar-nya dan satu koneksi per server.

- Tambahkan server dulu di menu SSH: [Tutorial SSH](action:help.open:tutorial:ssh).
- Sebagian besar pekerjaan menu ini butuh root. Kalau user SSH bukan root, Neximus menjalankannya dengan `sudo`:
  memakai password server yang tersimpan, atau password yang Anda ketik (disimpan di memori sampai koneksi diputus,
  tidak pernah disimpan ke disk). Di This machine, Neximus meminta password sudo Anda sendiri.

### Menyambung

1. Buka **Firewall**, **Proxy**, atau **Sites** di rail.
2. Pilih **This machine** atau sebuah server di daftar pada bar.
3. Klik **Connect**.
   *Yang terlihat:* pada koneksi pertama, *Trust this server?* dengan fingerprint-nya. Klik **Trust and connect**
   kalau cocok.
   *Kalau gagal:*
   - *No SSH servers yet*: klik **Open the SSH menu** dan tambahkan server dengan **+ Add server**.
   - *Host key changed*: klik **Trust the new key** hanya kalau Anda tahu kenapa kuncinya berubah.
   - *The saved password could not be decrypted here*: password disimpan oleh user lain atau di komputer lain. Simpan
     lagi di menu SSH, atau pulihkan backup dengan passphrase-nya.
4. Saat Neximus meminta password sudo, ketikkan.
   *Kalau gagal:* *Cancelled: this needs root.* berarti dialognya Anda tutup. Klik **sudo** di bar lalu ketik password-nya.

## Firewall

[Buka Firewall](action:nav.firewall)

Menu ini menampilkan satu tab untuk setiap alat firewall yang ada di server: **ufw**, **firewalld**, dan **iptables**
(IPv4 `iptables` dan IPv6 `ip6tables`). Server yang hanya punya `nft` (nftables) tidak dikelola di sini: menu akan
memberitahukannya.

### Jaring pengaman: Undo if I get locked out

**Undo if I get locked out** aktif secara bawaan. Sebelum setiap perubahan, Neximus menyimpan aturan yang berlaku di
server dan menyalakan timer di sana. Setelah perubahan, Neximus membuka login SSH *baru*. Kalau berhasil, timer
dibatalkan. Kalau gagal, aturan lama dikembalikan, paling lambat setelah 45 detik. Biarkan tetap aktif, kecuali Anda
benar-benar tahu yang Anda lakukan.

### ufw

1. Buka tab **ufw**.
   *Yang terlihat:* aturan sesuai urutannya, serta status dan kebijakan bawaan ufw.
2. Klik **+ Add rule**.
3. Isi form-nya: **Action** (allow, deny, reject, limit), **Direction**, **Port(s)** (`22`, `80,443`, atau
   `6000:6007`), **Protocol**, atau profil aplikasi (misalnya `OpenSSH`), **From**, **To**, **Interface**, **Comment**,
   dan **Position** (kosong: di akhir).
   *Yang terlihat:* perintah ufw di kotak terakhir. Anda juga bisa mengetik aturannya sendiri di sana.
4. Klik **Save**.
   *Yang terlihat:* aturan baru di daftar.
   *Kalau gagal:* *Not changed* dengan pesan ufw. Tidak ada yang diubah.

`limit` mengizinkan koneksi tetapi memblokir alamat yang membuka 6 koneksi atau lebih dalam 30 detik: cocok untuk SSH.

Menyalakan ufw saat belum ada aturan yang mengizinkan SSH akan bertanya **Allow SSH first?** Klik
**Allow 22/tcp, then enable** (atau port SSH Anda). **Enable anyway** akan mengunci Anda dari server jarak jauh.

### firewalld

1. Buka tab **firewalld** dan pilih sebuah zone.
   *Yang terlihat:* service, port, source, dan item lain di zone itu, serta catatan tentang target dan interface-nya.
2. Klik **+ Add rule** untuk menambah item ke zone. Setiap perubahan langsung berlaku dan disimpan (permanent).
3. Pakai kontrolnya: **Make default** (zone bawaan), **Masquerade (NAT)**, **Reload** (kembali ke pengaturan
   tersimpan), **Stop firewalld** / **Start firewalld**.

### iptables

1. Buka tab **iptables**. Pilih **IPv4 (iptables)** atau **IPv6 (ip6tables)** dan tabelnya (filter, nat, ...).
   *Yang terlihat:* setiap chain dengan policy dan aturannya.
2. **+ Add rule** punya form untuk chain, posisi, protokol, source, destination, port, interface, connection state,
   target, dan komentar.
3. **Save** menulis aturan yang berlaku ke file tersimpan (misalnya `/etc/iptables/rules.v4`). Tanda `*` pada **Save**
   berarti ada perubahan yang belum disimpan. **Reload** memuat file tersimpan lagi.

Mengubah policy chain bawaan menjadi DROP akan ditanyakan dulu: pastikan ada aturan yang menerima SSH sebelumnya.
Kalau tidak ada yang memuat file tersimpan saat boot, catatannya memberitahu: pasang `iptables-persistent`
(Debian/Ubuntu) atau `iptables-services` (keluarga RHEL).

## Proxy (seperti Nginx Proxy Manager)

[Buka Proxy](action:nav.proxy)

Arahkan domain ke aplikasi yang berjalan di server (misalnya `app.example.com` ke `127.0.0.1:3000`), dengan
sertifikat HTTPS dari Let's Encrypt.

### Menyiapkan server (sekali saja)

1. Sambungkan, lalu buka tab **Setup**.
   *Yang terlihat:* *How this server is managed* dengan dua pilihan.
2. Pilih salah satu:
   - **Native nginx**: Neximus menulis file nginx-nya sendiri (hanya file itu), mengujinya dengan `nginx -t`, lalu
     me-reload. Sertifikat dengan certbot.
   - **Nginx Proxy Manager**: container `jc21/nginx-proxy-manager` (Docker), dikendalikan lewat API-nya. Port admin-nya
     tetap di server; Neximus menjangkaunya lewat SSH.
3. Untuk native nginx, ikuti baris-baris di tab Setup: **Install nginx** kalau belum ada, lalu **Set up** (Neximus
   menambah satu baris include dan foldernya sendiri `/etc/nginx/neximus`), lalu **Install certbot** untuk Let's Encrypt.
   Setiap tombol install menampilkan perintah persisnya dulu. Klik **Run** untuk menjalankannya sebagai root di server.
   *Yang terlihat:* tanda hijau di setiap baris.
4. Untuk Nginx Proxy Manager: **Install Docker** kalau perlu, lalu **Deploy** container-nya dan **Log in** (pertama
   kali, kosongkan e-mail dan password lalu isi **New e-mail** dan **New password** minimal 8 karakter).
5. Di **Certificates**, ketik **Let's Encrypt e-mail** Anda (untuk pemberitahuan kedaluwarsa). Untuk sertifikat
   wildcard, tempel juga **Cloudflare API token** (disimpan terenkripsi).

Tab lain tetap abu-abu (*Finish the Setup tab first*) sampai server selesai disiapkan.

### Menambah proxy host

1. Pastikan DNS domain sudah mengarah ke server.
2. Buka tab **Proxy hosts** dan klik **+ Proxy host**.
3. Di **Details**, ketik **Domain names** (`example.com, www.example.com`), **Scheme**, **Forward host / IP**
   (`127.0.0.1`), dan **Forward port** (`3000`). Biarkan **Block common exploits** aktif.
4. Opsional: **Access list**, **Custom locations** (misalnya `/api/` ke port lain), dan di **SSL**: **Certificate**,
   **Force HTTPS**, HSTS. **Request a new certificate for these domains** membuat sertifikatnya.
5. Klik **Save**.
   *Yang terlihat:* host di daftar, dengan sakelar **ON**. Klik domainnya untuk membukanya di browser.
   *Kalau gagal:* *Not changed* dengan pesan nginx: `nginx -t` gagal, dan tidak ada yang diubah.

### Tab lainnya

| Tab | Isinya |
|---|---|
| **Redirections** | Domain yang mengalihkan (301 / 302 / 307 / 308) ke alamat lain, dengan atau tanpa path |
| **404 hosts** | Domain yang menjawab *404 Not Found* |
| **Streams** | Penerusan TCP / UDP mentah (database, server game). Port-nya harus terbuka di firewall. Native nginx butuh **Switch streams on** sekali |
| **Access lists** | User basic-auth dan aturan izin / tolak IP, dipakai oleh host dan situs |
| **Certificates** | **Let's Encrypt (HTTP)** (port 80 harus bisa dijangkau), **Let's Encrypt (Cloudflare DNS)** (wildcard), atau **Upload my own**. Tanggal kedaluwarsa, status perpanjangan |
| **Log** | Log error dan akses nginx, log setiap host, `nginx -t`, log certbot |

Setiap tab punya tombol tambahnya sendiri (**+ Redirection**, **+ 404 host**, **+ Stream**, **+ Access list**,
**+ Certificate**). Setiap item bisa dinyalakan dan dimatikan, dan dihapus (klik tempat sampah, lalu *Sure?*). Satu
domain hanya bisa dipakai sekali, di semua jenis dan juga di menu Sites.

## Sites (situs statis dan PHP)

[Buka Sites](action:nav.sites)

Sebuah situs adalah folder di `/var/www/<name>` yang dilayani oleh native nginx yang sama dengan menu Proxy. Situs
memakai bersama sertifikat dan access list-nya.

### Sebelum situs pertama

1. Di menu **Proxy**, siapkan native nginx (lihat di atas).
2. Di **Sites**, buka tab **Setup**.
   *Yang terlihat:* nginx, *Neximus in nginx*, Brotli, PHP-FPM per versi, composer, dan MariaDB / MySQL.
3. Pasang yang dibutuhkan situs Anda (untuk PHP: **Install PHP 8.x**; untuk Laravel: **Install composer**; untuk
   database: **Install MariaDB**). Setiap tombol menampilkan perintahnya dulu.

### Membuat dan men-deploy situs

1. Klik **+ Site**.
2. Ketik **Name** (membuat folder `/var/www/<name>` dan user sistem `nx-<name>`) lalu pilih **Type**:
   **Static site**, **Single-page app (React, Vue, ...)**, **Plain PHP**, **Laravel**, atau **WordPress**.
3. Ketik **Domain names**.
4. Pilih sumbernya:
   - **Folder on this PC**: sebuah folder (misalnya proyek agen). **Build folder** opsional, misalnya `dist`.
   - **Git (cloned on the server)**: **Repository** dan **Branch**. Repository privat butuh deploy key milik situs.
   - **Upload a ZIP each time**: `.zip`, `.tar.gz`, `.tgz`, atau `.tar` di setiap deploy.
5. Opsional: **Build commands** (dijalankan di server sebagai user situs), **Commands after deploy**, **Shared paths**,
   serta tab **PHP**, **Performance**, **Access**, dan **Advanced**.
6. Klik **Create**.
7. Klik **Deploy** di baris situs, lalu **Deploy** di dialognya.
   *Yang terlihat:* output-nya secara langsung. Rilis baru dibuat di samping yang sedang aktif dan baru aktif dalam
   satu langkah, hanya kalau semuanya berhasil. Deploy tetap berjalan meskipun dialognya ditutup.
   *Kalau gagal:* rilis baru dihapus dan rilis yang aktif tetap melayani. Baca output-nya.

### Setelah itu

- **Releases**: aktifkan lagi rilis lama (seketika). File bersama dan database tidak ikut dikembalikan.
- **⋯**: **Maintenance on (503 page)**, **Open the folder in Files**, **Create a database...**, **Deploy key...**
  (situs git: tambahkan di GitHub di *Settings > Deploy keys*, read-only).
- Sakelar mematikan situs (nginx berhenti melayaninya; file tetap ada).
- Tempat sampah menghapus situs. Centang kotaknya untuk ikut menghapus `/var/www/<name>`, user-nya, dan database-nya.

## Terkait

- [Services, Cron Jobs, dan Monitor](action:help.open:tutorial:services)
- [Persiapan VPS](action:help.open:tutorial:vps-setup)
- [SSH Keys](action:nav.keys)
