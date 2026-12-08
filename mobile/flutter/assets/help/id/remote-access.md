# Remote Access

Jangkau PC yang tidak punya IP publik (di belakang router rumah, jaringan seluler, atau firewall kantor) dan
terhubung ke PC itu dari Neximus: lewat Cloudflare Tunnel, lewat server OpenVPN Anda sendiri di VPS, atau di LAN.
Neximus menulis satu skrip setup dan tutorial bernomor untuk PC tujuan, lalu membuka SSH, VNC, RDP, dan halaman web di
PC itu.

## Yang Anda perlukan

| Untuk | Program | Cek |
|---|---|---|
| Cloudflare Tunnel (di komputer ini: `cloudflared access`, quick tunnel) | `cloudflared` | [cloudflared](action:help.open:dep:cloudflared) |
| Connect VPN dari komputer ini, pemeriksaan config OpenVPN | `openvpn` | [OpenVPN](action:help.open:dep:openvpn) |
| Connect VPN tanpa sudo (NetworkManager) | networkmanager-openvpn | [NetworkManager OpenVPN](action:help.open:dep:networkmanager-openvpn) |
| RDP (Windows, GNOME, KDE, xrdp) | FreeRDP (`xfreerdp3`, `sdl-freerdp3`, `wlfreerdp`, `xfreerdp`) | [FreeRDP](action:help.open:dep:freerdp) |
| Opsional, di PC *tujuan* Linux (skrip yang memasangnya) | x11vnc, wayvnc, TigerVNC | [x11vnc](action:help.open:dep:x11vnc), [wayvnc](action:help.open:dep:wayvnc), [TigerVNC](action:help.open:dep:tigervnc) |

Selain itu, tergantung jalur yang Anda pilih:

- **Cloudflare Tunnel:** akun Cloudflare dengan sebuah domain (zone) di dalamnya. Paket gratis sudah cukup. Dengan
  **API token**, Neximus membuat semuanya sendiri; tanpa token, Neximus menulis skrip yang Anda jalankan sendiri.
- **OpenVPN:** VPS dengan IP publik, disimpan di [menu SSH](action:help.open:tutorial:ssh), yang bisa Anda masuki
  sebagai root atau sebagai user dengan `sudo`.
- **Hanya LAN:** PC dan komputer ini di jaringan yang sama.

Penampil VNC sudah ada di dalam Neximus. RDP membuka FreeRDP di jendelanya sendiri.

[Buka Remote Access](action:nav.access)

## Menunya

Di bagian atas ada baris ringkasan: jumlah **PCs**, tunnel (sehat / total), server VPN dan klien yang terhubung,
koneksi yang disimpan, dan satu chip per alat: **cloudflared**, **openvpn**, **FreeRDP**, **NM-OpenVPN** dengan ✓
atau ✗. Klik chip ✗ untuk membuka **Help › Dependencies** berisi perintah pemasangan untuk distro Anda.

| Tab | Isinya |
|---|---|
| **PCs** | PC tujuan: wizard (**+ New PC**), paket tiap PC, **Check connection**, dan tombol untuk membuka SSH, VNC / RDP, dan halaman web |
| **Cloudflare Tunnel** | API token, akun dan zone, tunnel dengan status langsungnya, dan config manual (tanpa token) |
| **OpenVPN** | Server VPN Anda: PKI, deploy ke VPS, klien (PC tujuan dan perangkat Anda sendiri), pencabutan, status |
| **VNC / RDP** | Koneksi yang disimpan dan sesi VNC di tab |

Tombol **+ New tunnel** di bar atas membuka **+ New tunnel** di tab **Cloudflare Tunnel**.

Di jendela yang sempit (seukuran HP), tab, formulir, dan toolbar sesi turun ke beberapa baris; daftar dan layar
**VNC / RDP** ditampilkan atas-bawah.

## Jalur mana yang dipilih

| Jalur | Cocok untuk | Yang diperlukan |
|---|---|---|
| **Cloudflare Tunnel** | Tanpa server sendiri, tidak ada yang perlu dibuka di router; SSH, RDP, VNC, dan halaman web masing-masing mendapat hostname | Domain di Cloudflare |
| **OpenVPN client** | Satu jaringan privat untuk semua PC Anda (alamat VPN tetap), seluruh LAN di belakang sebuah PC | Sebuah VPS |
| **LAN** | PC di rumah atau kantor, dari jaringan yang sama | Tidak ada yang lain |
| **Cloudflare + OpenVPN** | Dua jalan masuk yang terpisah: kalau satu gagal, yang lain tetap jalan | Keduanya |

Satu PC boleh memakai beberapa jalur sekaligus.

## Cloudflare Tunnel dengan API token (disarankan)

### 1. Membuat API token

1. Di dashboard Cloudflare buka **My Profile › API Tokens › Create Token › Create Custom Token**.
2. Tambahkan izin berikut (daftar yang sama tampil di Neximus, di kartu **API token**):

   | Tempat | Izin | Untuk apa |
   |---|---|---|
   | Account | Cloudflare Tunnel: Edit | membuat, mengatur, merotasi, dan menghapus tunnel |
   | Zone | DNS: Edit | record CNAME untuk hostname (pilih zone-nya, atau All zones) |
   | Account | Access: Apps and Policies: Edit | opsional: login di depan hostname (email, domain email, one-time PIN) |
   | Account | Access: Organizations, Identity Providers, and Groups: Edit | opsional: menyalakan metode login one-time PIN sekali |
   | Account | Zero Trust: Read | rute jaringan privat WARP (seluruh LAN lewat tunnel) |

3. Di **Account Resources** pilih akun Anda, di **Zone Resources** zone Anda, lalu **Continue to summary › Create
   Token**, dan salin token-nya.
4. Di Neximus buka **Remote Access › Cloudflare Tunnel** dan klik **Set token…**. Tempel token lalu klik **OK**.
   *Yang terlihat:* kartu menyatakan token tersimpan dan valid, dan daftar **Account** serta **Zone** terisi.
5. Pilih **Account** dan **Zone** (domain Anda).

*Kalau gagal:* *Authentication error (10000)* berarti token salah atau kedaluwarsa: buat yang baru. Zone yang tidak
muncul di daftar berarti token tidak punya hak **DNS: Edit** di zone itu. Token dienkripsi di komputer ini (kunci yang
sama dengan kata sandi yang disimpan); **Remove** menghapusnya.

### 2. Nama hostname dan sertifikat gratis

Setiap layanan sebuah PC mendapat hostname sendiri. **Hostname style** menentukan namanya:

- **Nested**: `ssh.office.example.com`, `rdp.office.example.com`, `web3000.office.example.com`. Rapi, tapi ini level
  kedua di bawah domain Anda: sertifikat Universal SSL gratis dari Cloudflare **tidak** mencakupnya. Anda perlu
  Advanced Certificate atau Total TLS; kalau tidak, browser dan `cloudflared access` gagal dengan galat sertifikat.
- **Flat**: `office-ssh.example.com`, `office-rdp.example.com`. Tercakup sertifikat gratis. Pilih ini di paket gratis.

### 3. Membuat tunnel untuk sebuah PC

Cara yang biasa adalah wizard PC (lihat *Menyiapkan PC tujuan* di bawah): tunnel dibuatkan untuk Anda. Untuk membuat
tunnel saja:

1. Klik **+ New tunnel** (bar atas atau tab Cloudflare).
   *Yang terlihat:* dialog **New tunnel**.
2. Ketik **Name** tunnel (misalnya nama PC-nya).
3. Tambahkan hostname dan layanannya. Layanan adalah apa yang dijangkau hostname itu **di PC tujuan**:
   - SSH: `ssh://localhost:22`
   - RDP: `rdp://localhost:3389`
   - VNC: `tcp://localhost:5900`
   - aplikasi web: `http://localhost:3000`
   Neximus menambahkan sendiri aturan penampung `http_status:404` di akhir.
4. Opsional, **LAN routes**: jaringan di belakang PC (misalnya `192.168.1.0/24`) yang dijangkau lewat WARP (lihat
   *Seluruh LAN lewat tunnel*).
5. Opsional, **Access login**: email, domain email, dan/atau **One-time PIN**. Cloudflare lalu meminta login sebelum
   siapa pun bisa menjangkau hostname itu.
6. Klik **OK**.
   *Yang terlihat:* langkah-langkahnya satu per satu (tunnel, aturan ingress, DNS tiap hostname, Access, rute WARP,
   token), lalu kartu tunnel dengan status *inactive* sampai PC menjalankannya.

*Kalau gagal:* langkah DNS gagal kalau sudah ada record dengan nama itu: hapus record lama di dashboard Cloudflare,
lalu **Edit ingress** dan simpan untuk membuatnya lagi. Langkah setelah tunnel yang gagal ditampilkan sebagai
peringatan: tunnel-nya sendiri tetap ada.

Yang dibuat Neximus: tunnel yang dikelola dari jarak jauh (konfigurasinya disimpan di Cloudflare), aturan ingress-nya,
CNAME `<hostname> → <tunnel-id>.cfargotunnel.com` per hostname, aplikasi dan kebijakan Access per hostname kalau
diminta, dan rute WARP per LAN. PC hanya perlu **token** tunnel: `cloudflared service install <token>`.

### 4. Mengelola tunnel

Setiap kartu tunnel menampilkan status langsung dari API: **healthy**, **degraded**, **down**, atau **inactive**,
jumlah koneksi, pusat data Cloudflare (colo) tempat ia terhubung, kapan dibuat, dan versi cloudflared yang berjalan di
PC. Klik **Refresh** untuk membacanya ulang.

- **Edit ingress**: ubah hostname dan layanannya. Neximus menulis aturan baru, membuat record DNS untuk hostname baru,
  dan menghapus record hostname yang Anda hapus. PC mengambil perubahannya sendiri dalam beberapa detik.
- **Rotate token**: rahasia baru untuk tunnel. Token lama langsung tidak berlaku: buat ulang paket PC (atau jalankan
  perintah pemasangan yang baru) supaya PC memakai token baru.
- **Copy install command**: menyalin `cloudflared service install <token>` (untuk PC yang disiapkan sendiri).
- **Delete**: menghapus rute WARP, aplikasi Access, dan record DNS yang dibuat Neximus untuk tunnel itu, lalu
  tunnel-nya. Ada konfirmasi dulu.

## Cloudflare Tunnel tanpa API token (manual)

Pakai cara ini kalau Anda tidak ingin memberi Neximus sebuah token. Anda login ke Cloudflare dari PC tujuan.

1. Di **Cloudflare Tunnel**, klik **Manual config…** (atau di wizard PC, pilih **Manual (no API token)** sebagai
   domain).
2. Ketik nama tunnel, hostname beserta layanannya, dan rute LAN kalau ada.
   *Yang terlihat:* sebuah `config.yml`, skrip `cloudflare-tunnel.sh`, dan catatan tentang file kredensial.
3. Di PC tujuan (Linux atau macOS) yang sudah ada cloudflared-nya, jalankan `bash cloudflare-tunnel.sh`. Skrip ini:
   1. menjalankan `cloudflared tunnel login`: browser terbuka; pilih zone dari hostname-nya;
   2. menjalankan `cloudflared tunnel create <nama>` (sekali) dan mencari id tunnel;
   3. menjalankan `cloudflared tunnel route dns` untuk tiap hostname (dan `cloudflared tunnel route ip add` untuk LAN);
   4. menulis `~/.cloudflared/config.yml`;
   5. memasang layanannya (`/etc/cloudflared/config.yml` dan `systemctl enable --now cloudflared` di Linux,
      `cloudflared service install` di macOS).
   *Yang terlihat:* *Done. Check with: cloudflared tunnel info …*.

*Kalau gagal:* jalankan skripnya lagi; setiap langkah aman diulang.

**File kredensial.** `cloudflared tunnel create` menulis `~/.cloudflared/<TUNNEL-ID>.json`: ini rahasia tunnel
(siapa pun yang memilikinya bisa menjalankan tunnel itu). Simpan hanya di PC tujuan, hanya bisa dibaca pemiliknya
(`chmod 600`). `cloudflared tunnel login` menulis `~/.cloudflared/cert.pem`, hak untuk membuat tunnel dan record DNS di
zone itu: hapus setelah tunnel jadi kalau tidak ada orang lain yang boleh membuat tunnel dari PC itu.

Tunnel manual tidak menampilkan status langsung di Neximus (itu perlu API). **Check connection** tetap menguji DNS dan
port-nya.

## Seluruh LAN lewat tunnel (WARP)

Dengan **Whole LAN** (layanan di wizard PC) atau **LAN routes** (di tunnel), tunnel juga membawa jaringan privat
seperti `192.168.1.0/24`: setiap perangkat di LAN itu (printer, NAS, PC lain) bisa dijangkau, bukan hanya PC-nya.

1. Neximus menyalakan WARP routing untuk tunnel itu dan menambahkan rute untuk jaringannya (Zero Trust › Networks ›
   Routes).
2. Di komputer **penampil** (komputer ini, laptop, HP) pasang klien Cloudflare WARP (`warp-cli` di Linux, atau
   aplikasi Cloudflare One) dan daftarkan ke organisasi Zero Trust Anda (`warp-cli registration new <team>`).
3. Di **Zero Trust › Settings › WARP Client › Device settings › Split Tunnels**, hapus rentang LAN (seperti
   `192.168.0.0/16`) dari daftar **Exclude**, atau pindah ke mode **Include** dengan hanya rentang itu. Secara bawaan
   WARP membiarkan rentang privat di luar tunnel.
4. Nyalakan WARP, lalu jangkau alamat LAN langsung (`ssh 192.168.1.20`, koneksi VNC dengan rute **Direct / LAN**).

*Kalau gagal:* kalau tidak ada yang menjawab di LAN, rentangnya masih dikecualikan di Split Tunnels, atau WARP belum
terdaftar di organisasi yang sama dengan tunnel.

## OpenVPN di VPS Anda sendiri

Neximus membangun seluruh PKI sendiri dengan OpenSSL (tanpa easy-rsa): sebuah CA, sertifikat server, sertifikat per
klien (EC P-256 atau RSA-3072, masa berlaku sesuai pilihan Anda), dan kunci tls-crypt (static key OpenVPN 2048-bit).
Kunci CA dienkripsi di komputer ini dan **tidak pernah keluar**: server hanya mendapat sertifikat dan kuncinya sendiri.

### 1. Membuat server VPN

1. Simpan VPS di [menu SSH](action:nav.ssh) lebih dulu dan pastikan **Test** berhasil.
2. Di **Remote Access › OpenVPN** klik **+ New VPN server**.
   *Yang terlihat:* dialog **New VPN server**.
3. Isi:
   - **Name**: misalnya *VPN Rumah*;
   - **SSH server**: VPS dari menu SSH;
   - **Public address**: nama atau alamat IP yang dituju klien (host VPS sudah diisikan);
   - **Protocol**: **UDP 1194** (paling cepat) atau **TCP 443** (lolos di kebanyakan firewall dan jaringan hotel);
     **port** bisa diubah;
   - **VPN network**: `10.8.0.0/24` secara bawaan (server adalah `.1`, alamat tetap klien mulai dari `.10`);
   - **Split tunnel** (hanya jaringan VPN dan LAN yang Anda daftarkan yang lewat VPN) atau **Full tunnel** (semua lalu
     lintas: `redirect-gateway` dan **DNS servers** dikirim ke klien);
   - **Pushed LAN routes**: di mode split, jaringan lain yang perlu dijangkau klien lewat VPN;
   - **Client-to-client**: klien bisa saling menjangkau (perlu untuk menjangkau PC tujuan dari laptop Anda);
   - **Username/password as a second factor**: klien juga perlu username dan kata sandi (lihat *Users*);
   - **Key type**: **EC P-256** (kecil, cepat) atau **RSA-3072**;
   - **Validity (days)** sertifikat.
4. Klik **OK**.
   *Yang terlihat:* kartu server. PKI dibuat (beberapa detik dengan RSA).

Konfigurasinya selalu memakai `tls-crypt`, `data-ciphers AES-256-GCM:CHACHA20-POLY1305`, `tls-version-min 1.2`,
`remote-cert-tls`, CRL (`crl-verify`), dan file status (`/run/openvpn-server/status.log`).

### 2. Men-deploy ke VPS

1. Di kartu server klik **Deploy…**.
   *Yang terlihat:* dry run: setiap langkah dengan perintah persisnya, dan setiap file dengan path dan mode-nya. Belum
   ada yang dijalankan.
2. Baca, lalu klik **Run**. Langkah-langkahnya berjalan satu per satu lewat SSH, dengan log:
   1. **Check the server** (systemd, rute default);
   2. **Install OpenVPN** (apt, dnf, yum, pacman, zypper, atau apk, dicari sendiri);
   3. **Write the configuration** ke `/etc/openvpn/server/` (ca.crt, server.crt, server.key, tc.key, crl.pem,
      server.conf, ccd/…, serta checkpass.sh + users.txt untuk faktor kedua);
   4. **Turn on IP forwarding**;
   5. **NAT and the firewall**: dengan firewalld (port + masquerade), ufw (port + forwarding), atau kalau tidak ada,
      nftables / iptables, di layanan kecil `neximus-openvpn-nat` supaya aturannya kembali setelah reboot;
   6. **Start the VPN service** (`openvpn-server@server`).
   *Yang terlihat:* tiap langkah menjadi ✓ dan langkah terakhir menulis *The VPN server runs.*
3. Perintah dijalankan sebagai root: langsung kalau user SSH-nya root, dengan `sudo` (kata sandi server yang disimpan
   diberikan ke sudo), atau dengan `sudo -n` kalau sudo tidak butuh kata sandi.

*Kalau gagal:* langkahnya berhenti dengan output-nya. *sudo: a password is required*: simpan kata sandi server di menu
SSH, atau izinkan sudo tanpa kata sandi. Layanan yang tidak mau jalan menampilkan baris terakhir
`journalctl -u openvpn-server@server`. Perbaiki lalu klik **Run** lagi: langkah-langkahnya aman diulang. Kalau
penyedia VPS Anda punya firewall sendiri (security group, cloud firewall), buka juga port VPN di sana (misalnya UDP
1194).

**Export install script** menulis langkah yang sama sebagai satu `openvpn-server-install.sh` untuk dijalankan sendiri
sebagai root (`sudo sh openvpn-server-install.sh`). File ini berisi kunci server dan kunci tls-crypt: jaga
kerahasiaannya dan hapus setelah dipakai.

**Push clients** hanya menulis CRL, alamat tetap (client-config-dir) dan file users di server, tanpa restart:
pakai setelah menambah, mencabut, atau menerbitkan ulang klien. *LAN di belakang klien* yang baru butuh **Deploy…**
penuh (server mendapat route untuknya).

### 3. Klien

Klien adalah PC tujuan (**This PC**) atau salah satu perangkat Anda sendiri (**My device**: laptop, HP Anda).

1. Di kartu server klik **+ Client**.
2. Ketik **Name** (huruf, angka, `.`, `-`, `_`; menjadi nama sertifikatnya), pilih **This PC** atau **My device**.
3. Opsional: **Fixed IP** di jaringan VPN (alamat kosong berikutnya diusulkan).
4. Opsional: **LAN behind this client**, misalnya `192.168.1.0/24`. Server lalu merutekan seluruh jaringan itu ke
   klien ini (`iroute` + `route`), dan mengirim rutenya ke klien lain. Skrip setup PC Linux menyalakan forwarding dan
   NAT dari VPN ke LAN-nya.
5. Klik **OK**, lalu **Deploy…** lagi (atau **Push clients**) supaya server mengenal IP tetap dan
   LAN-nya.
   *Yang terlihat:* baris klien dengan alamat dan tanggal kedaluwarsanya.

Untuk PC tujuan Anda jarang melakukan ini sendiri: wizard PC membuatkan kliennya.

Baris klien:

- **Save .ovpn…**: satu file berisi semuanya (CA, sertifikat, kunci, kunci tls-crypt). File ini berisi kunci privat:
  jaga kerahasiaannya.
- **Re-issue**: sertifikat dan kunci baru dengan nama yang sama (misalnya setelah laptop hilang atau menjelang
  kedaluwarsa). Yang lama dicabut.
- **Revoke**: klien tidak bisa terhubung lagi. Neximus menulis CRL baru yang ditandatangani CA dan mengirimnya ke
  server (tanpa restart: OpenVPN membaca CRL di setiap koneksi).
- **Connect VPN** / **Disconnect** (perangkat sendiri, di komputer ini): lihat *Terhubung dari Neximus*.

### 4. Users (faktor kedua)

Dengan **Username/password as a second factor**, klik **Users** di kartu server untuk menambah, mengubah, atau
menghapus user. Server hanya menyimpan SHA-256 bergaram dari setiap kata sandi (`users.txt`, hanya bisa dibaca root),
diperiksa oleh skrip kecil `auth-user-pass-verify`. Deploy lagi setelah ada perubahan. Wizard PC memasukkan user dan
kata sandi ke paket PC, sehingga layanan VPN terhubung tanpa bertanya.

### 5. Status

Klik **Status** di kartu server. Neximus membaca `/run/openvpn-server/status.log` lewat SSH.
*Yang terlihat:* setiap klien yang terhubung: nama, alamat virtual (VPN), alamat asli, byte masuk dan keluar, dan
sejak kapan.

## Menyiapkan PC tujuan (wizard)

1. Buka **Remote Access › PCs** dan klik **+ New PC**.
   *Yang terlihat:* wizard dengan tiga bagian.
2. **1. The PC**
   - **Name**: misalnya *PC Kantor*. Nama ini juga dipakai untuk hostname (`pc-kantor`).
   - **Target OS**: **Linux**, **Windows**, **macOS**, atau **Docker (any host)**.
   - Windows: petunjuknya mengingatkan bahwa hanya Windows **Pro / Enterprise / Education** yang punya server RDP.
     Windows **Home** harus memakai **VNC** (TightVNC).
   - **Desktop user**: akun yang login ke desktop PC (dipakai untuk login SSH dan pemeriksaan).
   - **LAN address**: alamat IP atau nama PC di LAN-nya (untuk jalur LAN dan pemeriksaan).
3. **2. How it is reached**: centang **Cloudflare Tunnel**, **OpenVPN client**, dan/atau **LAN**.
   - Cloudflare: pilih **Domain (zone)** (diisi dari API token), atau **Manual (no API token)**; **Hostname style**
     **Nested** atau **Flat** (lihat di atas); **Access login** opsional (email, domain email, **One-time PIN**).
   - OpenVPN: pilih server VPN dari tab **OpenVPN**. IP VPN tetap yang akan didapat PC ditampilkan.
4. **3. Services**
   - **SSH**;
   - **Remote desktop**: **None**, **VNC**, atau **RDP** (macOS: hanya VNC);
   - **Remote desktop password**: kata sandi VNC (VNC hanya memakai 8 karakter pertama: buat berbeda dari kata sandi
     login), atau kata sandi RDP untuk GNOME Remote Desktop. Tidak perlu untuk RDP Windows (Anda login dengan akun
     Windows);
   - **Web ports**: misalnya `3000, 8080` (masing-masing mendapat hostname lewat Cloudflare);
   - **Whole LAN**: misalnya `192.168.1.0/24` (rute WARP lewat Cloudflare, `iroute` lewat OpenVPN).
5. Klik **Generate**.
   *Yang terlihat:* dengan API token, tunnel dibuat langkah demi langkah; dengan OpenVPN, sertifikat klien; lalu
   halaman hasil.

*Kalau gagal:* pesannya menyebut apa yang kurang (*Give the PC a name.*, *Pick how the PC is reached…*, *Type a remote
desktop password…*, *macOS has no RDP server: pick VNC*).

### Apa yang dilakukan skrip di tiap OS

**Linux** (`setup-linux.sh`, jalankan sebagai user desktop, bukan dengan sudo; skrip meminta kata sandi sendiri;
mendeteksi apt, dnf, pacman, atau zypper; log di `~/neximus-setup.log`):

- SSH: memasang dan menjalankan server OpenSSH (`ssh` atau `sshd`).
- Remote desktop, setelah melihat sesi Anda (`loginctl`, X11 atau Wayland, dan desktop-nya):
  - **GNOME**: GNOME Remote Desktop (`grdctl`): RDP dengan sertifikat TLS buatan sendiri dan user / kata sandi Anda,
    atau VNC dengan kata sandi;
  - **KDE Plasma 6 (Wayland)**: **KRDP** untuk RDP (selesaikan di System Settings › Remote Desktop: tambah user dan
    kata sandi), atau krfb untuk VNC;
  - **Hyprland, Sway, river, labwc, Wayfire (wlroots)**: **wayvnc**. wayvnc tidak punya kata sandi VNC klasik, dan
    penampil Neximus tidak mendukung VeNCrypt / TLS, jadi wayvnc hanya mendengarkan di `127.0.0.1`: jangkau lewat
    tunnel SSH atau Cloudflare Tunnel, jangan langsung di LAN. Kalau compositor Anda tidak menjalankan
    `graphical-session.target`, tambahkan `exec-once = wayvnc` (Hyprland) atau `exec wayvnc` (Sway) ke config-nya;
  - **desktop X11 lain** (XFCE, MATE, Cinnamon, KDE di X11…): **x11vnc**, atau TigerVNC **x0vncserver** kalau x11vnc
    tidak tersedia; RDP di sana memakai **xrdp** (sesi desktop baru tiap login);
  - **tanpa sesi desktop** (PC headless): desktop virtual, TigerVNC **Xvnc** + **XFCE**, yang berjalan tanpa login
    (layanan user dan `loginctl enable-linger`).
  Server VNC berjalan sebagai layanan user (`systemctl --user status neximus-x11vnc`, …). Kalau PC hanya dijangkau
  lewat tunnel, server itu hanya mendengarkan di localhost.
- Firewall: hanya kalau PC dijangkau lewat LAN atau VPN, port-nya dibuka untuk jaringan LAN dan jaringan VPN
  (firewalld atau ufw, kalau aktif).
- Cloudflare: memasang cloudflared (pacman, atau biner resmi dari GitHub) dan menjalankan
  `cloudflared service install <token>` (atau `cloudflare-tunnel.sh` di mode manual).
- OpenVPN: memasang openvpn, menaruh `.ovpn` di `/etc/openvpn/client/neximus.conf` (dengan file user / kata sandi
  kalau perlu), dan menjalankan `openvpn-client@neximus`. Dengan **Whole LAN**, IP forwarding dan NAT dari VPN ke LAN
  (layanan `neximus-lan-nat`).

**Windows** (`setup-windows.ps1`, di PowerShell **Run as administrator**:
`powershell -ExecutionPolicy Bypass -File .\setup-windows.ps1`; skrip langsung berhenti tanpa hak admin; log
`neximus-setup.log` di folder user Anda):

- SSH: capability **OpenSSH Server** (`Add-WindowsCapability`), layanan `sshd` diset otomatis.
- RDP (Pro ke atas): Remote Desktop dinyalakan (registry), Network Level Authentication, aturan firewall Remote
  Desktop. Di **Windows Home** skrip menyatakan bahwa Home tidak punya server RDP: ubah PC ke VNC lalu generate lagi.
- VNC: **TightVNC** sebagai layanan, dipasang dengan winget, dengan kata sandi Anda (hanya di localhost kalau PC
  hanya dijangkau lewat tunnel).
- Cloudflare: cloudflared dengan winget, lalu `cloudflared service install <token>` (layanan `cloudflared`).
- OpenVPN: klien OpenVPN community dengan winget, `.ovpn` di `C:\Program Files\OpenVPN\config-auto\`, dan
  **OpenVPNService** diset otomatis.
- winget adalah bagian dari *App Installer* (Microsoft Store); tanpa winget, skrip memberitahukannya.

**macOS** (`setup-macos.sh`, di Terminal: `zsh setup-macos.sh`; meminta kata sandi Anda):

- SSH: **Remote Login** dinyalakan (`systemsetup -setremotelogin on`; Terminal mungkin perlu Full Disk Access).
- VNC: **Screen Sharing** lewat alat ARD `kickstart`, dengan kata sandi VNC. Sejak macOS 12.1 skrip tidak bisa
  menyalakan semuanya, jadi klik sendiri:
  1. **System Settings › General › Sharing › Remote Management** (atau **Screen Sharing**): On; di opsinya centang
     *VNC viewers may control screen with password* dan ketik kata sandi yang sama;
  2. **System Settings › Privacy & Security › Screen Recording**: izinkan *Screen Sharing Agent* / *Remote
     Management*;
  3. **System Settings › Privacy & Security › Accessibility**: izinkan yang sama, supaya mouse dan keyboard bekerja.
- Cloudflare: cloudflared dengan **Homebrew** dan layanan launchd (`sudo cloudflared service install <token>`).
- OpenVPN: formula openvpn dari Homebrew dan layanan launchd (`com.neximus.openvpn`); atau buka `.ovpn` dengan
  **Tunnelblick** dan pilih *Connect when computer starts*.
- Homebrew diperlukan untuk cloudflared dan OpenVPN: pasang dulu dari <https://brew.sh>.

**Docker** (`docker-compose.yml`, `docker compose up -d`): container **cloudflared** (token di `.env`) dan/atau
container **klien OpenVPN** (Alpine + openvpn, `NET_ADMIN`, `/dev/net/tun`). Keduanya memakai `network_mode: host`,
sehingga menjangkau layanan host (SSH, VNC, web) dan LAN-nya. Untuk seluruh LAN lewat OpenVPN, host-nya sendiri harus
melakukan forwarding dan NAT dari VPN ke LAN (`net.ipv4.ip_forward=1` dan aturan masquerade dari `tun0`).

## Paketnya

Halaman hasil menampilkan tutorial (langkah bernomor, masing-masing dengan *You should see* dan *If it fails*) dan
skripnya.

> **Jaga kerahasiaan paket.** Paket bisa berisi token tunnel Cloudflare, kunci VPN PC itu, kata sandi VPN, dan kata
> sandi VNC. Siapa pun yang memilikinya bisa menjangkau PC itu. Halaman ini menyebutkan isinya; hapus paket setelah
> PC selesai disiapkan.

1. **Save script…** hanya menyimpan skripnya.
2. **Save package (.zip)…** menyimpan `.zip` berisi skrip, config (`.ovpn`, `config.yml`, `.env`,
   `cloudflare-tunnel.sh` sesuai kebutuhan), `README.md`, dan `README.html` (tutorial yang sama sebagai halaman web
   mandiri: terbuka di browser apa pun, offline, terang maupun gelap). Tidak ada PDF yang dibuat.
3. Opsional, **Protect with a passphrase**: ketik passphrase. Paket disimpan sebagai `.zip.enc`, dienkripsi dengan
   AES-256-CBC dan kunci dari PBKDF2-HMAC-SHA256 (200 000 putaran), dalam format `openssl enc`, sehingga bisa dibuka
   di mana saja dengan satu perintah:

   ```bash
   openssl enc -d -aes-256-cbc -pbkdf2 -iter 200000 -md sha256 -in pc-kantor.zip.enc -out pc-kantor.zip
   ```

   (Bukan AES-GCM karena `openssl enc` tidak bisa membuka file GCM.) Di Windows, `openssl` dari Git for Windows bisa
   dipakai. Kirim passphrase lewat jalur lain, bukan bersama file-nya (misalnya sebutkan lewat telepon).

### Mengirimnya ke PC

- **One-time link**: Neximus menyajikan paket sekali saja, di alamat acak, lalu berhenti.
  1. Pilih **On the LAN** (PC di jaringan yang sama: `http://<IP LAN komputer ini>:<port>/…`) atau **Public
     (Cloudflare quick tunnel)** (dari mana saja: alamat sementara `https://….trycloudflare.com`, lewat cloudflared di
     komputer ini).
  2. Pilih masa berlaku: **10 min**, **1 hour**, atau **24 hours**.
  *Yang terlihat:* tautan siap disalin, beserta QR code-nya. Setelah satu kali unduh (atau lewat masa berlakunya)
  tautan menjawab *410 Gone* dan servernya berhenti; halaman menyebutkan kapan diunduh. Pratinjau tautan di aplikasi
  chat tidak menghabiskannya.
- **QR code**: QR code dari tautan, untuk dipindai kamera PC atau HP. **Save QR as PNG…** menyimpannya sebagai gambar.
- Atau salin `.zip` lewat flashdisk.

*Kalau gagal:* di LAN, firewall di komputer ini mungkin memblokir port-nya. Tautan publik perlu cloudflared di
komputer ini.

## Memeriksa koneksi

Setelah skrip dijalankan di PC, buka kartu PC (atau halaman hasil) dan klik **Check connection**. Setiap langkah
menampilkan ✓ atau ✗, dengan petunjuk kalau gagal:

1. **Tunnel connected** (dari API Cloudflare): tunnel punya minimal satu koneksi.
2. **VPN client connected** (file status server VPN, dibaca lewat SSH): nama sertifikat PC terhubung, dengan alamat
   VPN-nya.
3. **DNS** tiap hostname (Cloudflare), atau alamat LAN.
4. **SSH / VNC / RDP reachable**: lewat `cloudflared access` untuk Cloudflare, atau langsung. Neximus memeriksa
   protokolnya, bukan hanya port-nya: banner SSH, sapaan VNC (RFB), konfirmasi koneksi RDP.
5. **SSH login** dengan user desktop.

Kalau pemeriksaan berhasil, PC ditambahkan sendiri:

- ke **servers** di [menu SSH](action:nav.ssh); untuk PC lewat Cloudflare dengan opsi
  `ProxyCommand cloudflared access ssh --hostname %h`;
- ke daftar **VNC / RDP**, dengan rute yang tepat.

Petunjuk yang sering muncul: *layanan cloudflared tidak berjalan* (Linux `systemctl status cloudflared`, Windows
`Get-Service cloudflared`, macOS `sudo launchctl list | grep cloudflared`), *token sudah lama* (setelah **Rotate
token**: buat ulang paketnya), *klien VPN tidak terhubung* (periksa layanannya dan pastikan `.ovpn`-nya yang terbaru),
*port menjawab tapi bukan VNC*.

## Terhubung dari Neximus

Di kartu PC:

- **Open SSH** membuka sesi PC itu di menu SSH (lewat `cloudflared access ssh` untuk Cloudflare).
- **Open VNC/RDP** membuka layar VNC di tab **VNC / RDP**, atau FreeRDP untuk RDP.
- **Open web** membuka hostname web PC itu di browser Anda.

### Connect VPN (komputer ini masuk ke VPN)

Untuk klien jenis **My device** yang berupa komputer ini:

1. Klik **Connect VPN** di baris klien.
2. Dengan NetworkManager dan plugin OpenVPN-nya, Neximus mengimpor `.ovpn`
   (`nmcli connection import type openvpn file …`, tanpa sudo) lalu menyalakannya. Kata sandi VPN, kalau ada, lewat
   file sementara yang hanya bisa Anda baca (`passwd-file`), tidak pernah di baris perintah.
   *Yang terlihat:* barisnya menyatakan terhubung, dan applet NetworkManager menampilkan VPN-nya.
3. **Disconnect** mematikannya (`nmcli connection down`).

*Kalau gagal:* tanpa plugin-nya ([NetworkManager OpenVPN](action:help.open:dep:networkmanager-openvpn)), Neximus
membuka terminal yang menjalankan `sudo openvpn --config …`: ketik kata sandi Anda di sana, dan tutup terminalnya
(atau tekan `Ctrl+C`) untuk memutus.

## Koneksi VNC / RDP

### Menambah koneksi

1. Di **VNC / RDP** klik **+ New connection**.
2. Pilih jenisnya: **VNC** atau **RDP**, ketik **host** dan **port** (5900 / 3389), **password** (dienkripsi di
   komputer ini), dan untuk RDP **user** serta **domain**.
3. Pilih **Route**:
   - **Direct / LAN**: host apa adanya;
   - **OpenVPN address**: IP VPN PC itu (komputer ini harus sedang di VPN);
   - **SSH tunnel** lewat server yang disimpan: port lokal yang diteruskan lewat server itu (host-nya lalu dilihat dari
     server; `127.0.0.1` adalah server itu sendiri). Percayai host key server sekali di menu SSH lebih dulu;
   - **Cloudflare (cloudflared access)**: hostname tunnel-nya. Neximus menjalankan `cloudflared access tcp` (VNC) atau
     `cloudflared access rdp` (RDP) di port lokal yang kosong, dan menghentikannya saat Anda memutus koneksi.
4. VNC: **kualitas** (**LAN** gambar terbaik, **Broadband**, **Slow link** kompresi terbesar dan warna 16-bit) dan
   **View only**. RDP: **Dynamic resolution**, **Clipboard**, **Share a folder as drive**, **Graphics** (auto, AVC444,
   RFX, off).
5. Klik **OK**. Daftar menampilkan koneksi dengan lencana **VNC** atau **RDP** dan rutenya.

### Sesi VNC

Klik koneksi VNC untuk membukanya di tab (beberapa sesi bisa terbuka sekaligus). Toolbar-nya:

| Tombol | Fungsinya |
|---|---|
| **Fit / 1:1** | Diskalakan ke tab, atau satu piksel per piksel |
| **Full screen** | Jendela maksimal berisi layar saja (tutup jendelanya untuk kembali) |
| **Pop out** | Sesi di jendelanya sendiri (monitor lain) |
| **Ctrl+Alt+Del** | Mengirim Ctrl+Alt+Del |
| **Send clipboard** | Memberikan clipboard Anda ke PC jarak jauh; clipboard dari sana kembali sendiri |
| **View only** | Keyboard dan mouse tidak dikirim |
| daftar kualitas | LAN / Broadband / Slow link, langsung berlaku |
| **Screenshot…** | Menyimpan layar jarak jauh sebagai PNG |
| **Record** | Merekam layar ke video (perlu ffmpeg) |
| **Files** | Panel SFTP di samping layar, untuk PC yang bisa dijangkau lewat SSH: jelajahi, **Download**, **Upload…** |
| latensi | Waktu bolak-balik satu pembaruan layar, dalam ms |
| **Disconnect** | Mengakhiri sesi |

Penampil ini mendukung tanpa kata sandi, kata sandi VNC, dan login macOS (Apple ARD), serta encoding Tight (JPEG),
ZRLE, CopyRect, dan Raw. VeNCrypt / TLS tidak didukung. Server dengan beberapa monitor ditampilkan sebagai satu
desktop: pemilih monitor belum tersedia.

### RDP

Klik koneksi RDP: Neximus menjalankan FreeRDP (`xfreerdp3`, `sdl-freerdp3`, `wlfreerdp`, atau `xfreerdp`, yang pertama
ditemukan) di jendelanya sendiri dengan `/v:`, `/u:`, `/d:`, `/dynamic-resolution`, `/clipboard`, `/drive:share,…`, dan
opsi grafisnya. Kata sandi ditulis ke FreeRDP lewat input standarnya (`/from-stdin`), tidak pernah di baris perintah.
Koneksi pertama mempercayai sertifikat PC itu dan mengingatnya.

Kalau FreeRDP belum ada, halaman menampilkan perintah pemasangannya:

| Distro | Perintah |
|---|---|
| Arch / Manjaro / CachyOS | `sudo pacman -S freerdp` |
| Debian 13 / Ubuntu 24.04+ | `sudo apt install freerdp3-x11` |
| Debian / Ubuntu lama | `sudo apt install freerdp2-x11` |
| Fedora | `sudo dnf install freerdp` |
| openSUSE | `sudo zypper install freerdp` |

## Pemecahan masalah

- **Tunnel tetap inactive**: layanan cloudflared tidak berjalan di PC, atau memakai token lama. Lihat log-nya (Linux
  `journalctl -u cloudflared -n 30`) dan buat ulang paketnya setelah **Rotate token**.
- **Hostname memberi galat sertifikat**: itu nama **Nested** di paket gratis. Pakai nama **Flat**, atau beli Advanced
  Certificate / nyalakan Total TLS.
- **DNS gagal saat pemeriksaan**: CNAME-nya tidak ada (record lama memakai nama yang sama) atau belum terlihat: tunggu
  semenit, atau perbaiki di dashboard Cloudflare lalu **Edit ingress** › simpan.
- **Deploy VPN berhenti di sudo**: simpan kata sandi VPS di menu SSH, atau izinkan `sudo` tanpa kata sandi untuk user
  itu.
- **Klien VPN terhubung tapi tidak menjangkau apa-apa**: firewall milik penyedia VPS memblokir forwarding, atau
  **Client-to-client** mati. Untuk LAN di belakang PC, pastikan skrip PC itu sudah menjalankan langkah *Route the
  LAN*.
- **Galat TLS di klien VPN**: `.ovpn`-nya sudah lama (klien di-re-issue atau dicabut). Simpan `.ovpn` yang baru dan
  salin lagi ke PC.
- **VNC: layar hitam atau langsung tertutup**: server VNC tidak punya sesi untuk ditampilkan (login ke desktop sekali,
  atau pakai desktop virtual headless), atau kata sandinya salah (hanya 8 karakter yang dihitung).
- **wayvnc tidak bisa dijangkau di LAN**: memang begitu rancangannya; wayvnc hanya mendengarkan di localhost. Pakai
  rute tunnel SSH atau rute Cloudflare.
- **macOS menampilkan layar hitam atau beku**: Screen Recording dan Accessibility belum diizinkan (lihat langkah
  macOS).
- **RDP Windows ditolak**: Windows Home tidak punya server RDP (pakai VNC), atau akunnya tidak punya kata sandi (RDP
  memerlukannya).
- **RDP tidak membuka apa-apa**: FreeRDP belum terpasang (pasang dulu, halaman menampilkan perintahnya), atau gateway
  (cloudflared) tidak bisa menjangkau hostname-nya.

## Lihat juga

- [SSH dan SSH Keys](action:help.open:tutorial:ssh)
- [Menyiapkan VPS](action:help.open:tutorial:vps-setup)
- [Pemecahan masalah](action:help.open:tutorial:troubleshooting)
